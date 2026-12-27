//! Finds the exact Quality release that a project pins in `.quality-version`, so that a global
//! binary of another version hands the command over instead of refusing it.
//!
//! Trust model, in the order Quality looks:
//!
//! 1. `QUALITY_PIN_BINARY`, an absolute path the person chose. It must report the pinned version,
//!    or the command stops; Quality does not fall back to anything else.
//! 2. The project's npm install: the platform binary package of `@santi020k/quality` in
//!    `node_modules`. Quality reads the versions from the package manifests, never runs the
//!    `node_modules/.bin` shim, and refuses a package that Git tracks, so a binary committed to a
//!    checkout never runs because someone cloned it and ran a command.
//! 3. The per-user cache, `$QUALITY_HOME/versions/<version>/quality`. It must be outside the
//!    project, and on Unix owned by the current user or root and not writable by every user.
//!
//! Every candidate must answer `--version` with exactly `quality <pin>` before it runs. Quality
//! never downloads anything. A handed-over process carries [`DELEGATED_VARIABLE`], and a process
//! that receives it for the same project and pin does not hand over again.

use std::convert::Infallible;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result};
use wait_timeout::ChildExt;

/// `auto` (the default), `cache` to skip the project's `node_modules`, or `off`.
pub const RESOLUTION_VARIABLE: &str = "QUALITY_PIN_RESOLUTION";
/// An absolute path to the binary that runs when the running version is not the pin.
pub const BINARY_VARIABLE: &str = "QUALITY_PIN_BINARY";
/// The per-user folder whose `versions/<version>/` folders hold pinned binaries.
pub const HOME_VARIABLE: &str = "QUALITY_HOME";
/// Marks a process that a resolver started, with the pin and the project it was started for.
pub const DELEGATED_VARIABLE: &str = "QUALITY_PIN_DELEGATED";

const PACKAGE: &str = "@santi020k/quality";
const SCOPE: &str = "@santi020k";
const BINARY_NAME: &str = if cfg!(windows) {
    "quality.exe"
} else {
    "quality"
};
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Mode {
    /// The project's `node_modules`, then the per-user cache.
    #[default]
    Auto,
    /// Only the per-user cache.
    CacheOnly,
    /// Never hand over; a mismatch is reported as before.
    Off,
}

impl Mode {
    fn parse(value: &OsStr) -> Result<Self> {
        match value.to_str() {
            Some("auto") => Ok(Self::Auto),
            Some("cache") => Ok(Self::CacheOnly),
            Some("off") => Ok(Self::Off),
            _ => anyhow::bail!(
                "{RESOLUTION_VARIABLE} is `{}`; use `auto`, `cache`, or `off`",
                value.to_string_lossy()
            ),
        }
    }
}

/// What the environment says about resolution. Tests build it directly.
#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub mode: Mode,
    pub binary: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub delegated: Option<OsString>,
    pub current_exe: Option<PathBuf>,
}

impl Settings {
    pub fn from_environment() -> Result<Self> {
        let variable = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        let mode = variable(RESOLUTION_VARIABLE)
            .map(|value| Mode::parse(&value))
            .transpose()?
            .unwrap_or_default();
        let home = match variable(HOME_VARIABLE) {
            Some(home) => Some(configured_home(home)?),
            None => default_home(&variable),
        };
        Ok(Self {
            mode,
            binary: variable(BINARY_VARIABLE).map(PathBuf::from),
            home,
            delegated: std::env::var_os(DELEGATED_VARIABLE),
            current_exe: std::env::current_exe().ok(),
        })
    }
}

fn absolute(value: OsString) -> Option<PathBuf> {
    let path = PathBuf::from(value);
    path.is_absolute().then_some(path)
}

/// An explicit home that is not absolute stops the command rather than being guessed at.
fn configured_home(home: OsString) -> Result<PathBuf> {
    let shown = home.to_string_lossy().into_owned();
    absolute(home)
        .with_context(|| format!("{HOME_VARIABLE} must be an absolute path, not `{shown}`"))
}

#[cfg(not(windows))]
fn default_home(variable: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let data = match variable("XDG_DATA_HOME").and_then(absolute) {
        Some(data) => data,
        None => variable("HOME").and_then(absolute)?.join(".local/share"),
    };
    Some(data.join("quality"))
}

#[cfg(windows)]
fn default_home(variable: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    variable("LOCALAPPDATA")
        .and_then(absolute)
        .map(|path| path.join("quality"))
}

/// The folder where the per-user cache keeps one version.
pub fn cache_folder(home: &Path, version: &str) -> PathBuf {
    home.join("versions").join(version)
}

#[derive(Debug)]
pub struct Candidate {
    pub path: PathBuf,
}

#[derive(Debug)]
pub enum Resolution {
    /// Run this binary with the same arguments.
    Delegate(Candidate),
    /// No binary of the pinned version may run. The notes say what was found and refused.
    Unavailable(Vec<String>),
}

/// Looks for a binary of exactly `required` for the project at `root`. Only an explicit
/// configuration that cannot be honored is an error; automatic candidates that fail a check
/// become notes, and none of them runs.
pub fn resolve(root: &Path, required: &str, settings: &Settings) -> Result<Resolution> {
    if settings.delegated.as_deref() == Some(marker(root, required).as_os_str()) {
        return Ok(Resolution::Unavailable(vec![format!(
            "Quality already handed this command to a binary that reported quality {required}, but that binary runs another version, so it is not handed over again"
        )]));
    }
    if settings.mode == Mode::Off {
        if settings.binary.is_some() {
            anyhow::bail!(
                "{BINARY_VARIABLE} is set, but {RESOLUTION_VARIABLE}=off turns resolution off; unset one of them"
            );
        }
        return Ok(Resolution::Unavailable(Vec::new()));
    }
    if let Some(binary) = &settings.binary {
        let candidate = explicit(binary, root, required, settings)?;
        return Ok(Resolution::Delegate(candidate));
    }
    let mut notes = Vec::new();
    if settings.mode == Mode::Auto {
        if let Some(candidate) = local(root, required, settings, &mut notes) {
            return Ok(Resolution::Delegate(candidate));
        }
    }
    if let Some(home) = &settings.home {
        if let Some(candidate) = cached(home, root, required, settings, &mut notes) {
            return Ok(Resolution::Delegate(candidate));
        }
    }
    Ok(Resolution::Unavailable(notes))
}

/// Replaces this process with `candidate`, passing the same arguments. It returns only when the
/// binary cannot start. On Windows, which cannot replace a process, it waits and exits with the
/// binary's status.
pub fn delegate(root: &Path, required: &str, candidate: &Candidate) -> Result<Infallible> {
    let mut command = Command::new(&candidate.path);
    command
        .args(std::env::args_os().skip(1))
        .env(DELEGATED_VARIABLE, marker(root, required));
    let failure = || {
        format!(
            "could not run quality {required} from {}",
            candidate.path.display()
        )
    };
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let error = command.exec();
        Err::<Infallible, _>(error).with_context(failure)
    }
    #[cfg(not(unix))]
    {
        let status = command.status().with_context(failure)?;
        std::process::exit(status.code().unwrap_or(2));
    }
}

fn marker(root: &Path, required: &str) -> OsString {
    let mut marker = OsString::from(required);
    marker.push("@");
    marker.push(root.as_os_str());
    marker
}

fn explicit(binary: &Path, root: &Path, required: &str, settings: &Settings) -> Result<Candidate> {
    if !binary.is_absolute() {
        anyhow::bail!(
            "{BINARY_VARIABLE} must be an absolute path, not `{}`",
            binary.display()
        );
    }
    let path = binary.canonicalize().with_context(|| {
        format!(
            "{BINARY_VARIABLE} names {}, which does not exist",
            binary.display()
        )
    })?;
    let refuse = |reason: String| {
        anyhow::anyhow!(
            "{BINARY_VARIABLE} names {}, but Quality refused it: {reason}",
            binary.display()
        )
    };
    regular_file(&path).map_err(refuse)?;
    not_running(&path, settings, required).map_err(refuse)?;
    executable(&path).map_err(refuse)?;
    probe(&path, root, required).map_err(refuse)?;
    Ok(Candidate { path })
}

/// The platform binary that the project's npm install of `@santi020k/quality` brought in.
fn local(
    root: &Path,
    required: &str,
    settings: &Settings,
    notes: &mut Vec<String>,
) -> Option<Candidate> {
    let main = root.join("node_modules").join(SCOPE).join("quality");
    let manifest = main.join("package.json");
    if !manifest.is_file() {
        return None;
    }
    let shown = "node_modules/@santi020k/quality";
    match read_manifest(&manifest) {
        Ok((name, _)) if name != PACKAGE => {
            notes.push(format!("{shown} is the package `{name}`, not {PACKAGE}"));
            return None;
        }
        Ok((_, version)) if version != required => {
            notes.push(format!(
                "{shown} is version {version}, not {required}; install {PACKAGE}@{required} to use it"
            ));
            return None;
        }
        Ok(_) => {}
        Err(reason) => {
            notes.push(format!("{shown}: {reason}"));
            return None;
        }
    }
    let Some(platform) = platform_package() else {
        notes.push(format!(
            "{PACKAGE} has no binary for this platform, so {shown} is not used"
        ));
        return None;
    };
    let Ok(main) = main.canonicalize() else {
        notes.push(format!("could not resolve {shown}"));
        return None;
    };
    // npm hoists the platform package beside the main one, pnpm links it beside the main package
    // in its virtual store, and an unhoisted npm install nests it.
    let mut places = Vec::new();
    if let Some(scope) = main.parent() {
        places.push(scope.join(&platform));
    }
    places.push(main.join("node_modules").join(SCOPE).join(&platform));
    places.push(root.join("node_modules").join(SCOPE).join(&platform));
    let expected = format!("{SCOPE}/{platform}");
    let before = notes.len();
    let mut seen = Vec::new();
    for place in places {
        let Ok(directory) = place.canonicalize() else {
            continue;
        };
        if seen.contains(&directory) {
            continue;
        }
        seen.push(directory.clone());
        match read_manifest(&directory.join("package.json")) {
            Ok((name, version)) if name == expected && version == required => {}
            Ok((name, version)) => {
                notes.push(format!(
                    "{} is {name} {version}, not {expected} {required}",
                    directory.display()
                ));
                continue;
            }
            Err(reason) => {
                notes.push(format!("{}: {reason}", directory.display()));
                continue;
            }
        }
        let binary = directory.join(BINARY_NAME);
        let checked = installed_by_package_manager(&[&main, &directory])
            .and_then(|()| regular_file(&binary))
            .and_then(|()| executable(&binary))
            .and_then(|()| not_running(&binary, settings, required))
            .and_then(|()| probe(&binary, root, required));
        return match checked {
            Ok(()) => Some(Candidate { path: binary }),
            Err(reason) => {
                notes.push(format!("{} was not run: {reason}", binary.display()));
                None
            }
        };
    }
    if notes.len() == before {
        notes.push(format!(
            "{shown} is {required}, but its binary package {expected} is not installed; reinstall with optional dependencies"
        ));
    }
    None
}

fn cached(
    home: &Path,
    root: &Path,
    required: &str,
    settings: &Settings,
    notes: &mut Vec<String>,
) -> Option<Candidate> {
    let path = cache_folder(home, required).join(BINARY_NAME);
    if fs::symlink_metadata(&path).is_err() {
        return None;
    }
    let checked = path
        .canonicalize()
        .map_err(|error| format!("could not resolve it: {error}"))
        .and_then(|binary| {
            let project = match root.canonicalize() {
                Ok(project) => project,
                Err(_) => root.to_path_buf(),
            };
            if binary.starts_with(&project) {
                return Err(format!(
                    "it is inside the project, and {HOME_VARIABLE} must be outside every checkout"
                ));
            }
            regular_file(&binary)?;
            private(&binary)?;
            if let Some(folder) = binary.parent() {
                private(folder)?;
            }
            executable(&binary)?;
            not_running(&binary, settings, required)?;
            probe(&binary, root, required)?;
            Ok(binary)
        });
    match checked {
        Ok(binary) => Some(Candidate { path: binary }),
        Err(reason) => {
            notes.push(format!("{} was not run: {reason}", path.display()));
            None
        }
    }
}

fn read_manifest(path: &Path) -> Result<(String, String), String> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| format!("{} is not valid JSON: {error}", path.display()))?;
    let field = |key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("{} has no `{key}`", path.display()))
    };
    Ok((field("name")?, field("version")?))
}

/// The npm package that holds this platform's binary, named like scripts/npm-packages.mjs.
fn platform_package() -> Option<String> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        "windows" => "win32",
        _ => return None,
    };
    let cpu = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        _ => return None,
    };
    let libc = match os {
        "linux" if cfg!(target_env = "gnu") => "-gnu",
        "linux" => return None,
        _ => "",
    };
    Some(format!("quality-{os}-{cpu}{libc}"))
}

/// A package manager writes `node_modules`; a checkout must not supply it. Git confirms that no
/// file in each folder is tracked. When Git cannot answer, the binary does not run.
fn installed_by_package_manager(folders: &[&Path]) -> Result<(), String> {
    for folder in folders {
        if !folder
            .components()
            .any(|component| component.as_os_str() == "node_modules")
        {
            return Err(format!("{} is not inside node_modules", folder.display()));
        }
        let output = crate::git::command(folder)
            .args(["ls-files", "-z", "--", "."])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|error| format!("could not run Git to inspect it: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "Git could not confirm that {} is not committed",
                folder.display()
            ));
        }
        if !output.stdout.is_empty() {
            return Err(format!(
                "{} is committed to the repository, and Quality only runs binaries that a package manager installed",
                folder.display()
            ));
        }
    }
    Ok(())
}

fn regular_file(path: &Path) -> Result<(), String> {
    if path.is_file() {
        Ok(())
    } else {
        Err("it is not a file".to_owned())
    }
}

#[cfg(unix)]
fn executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(path)
        .map_err(|error| format!("could not inspect it: {error}"))?
        .permissions()
        .mode();
    if mode & 0o111 == 0 {
        return Err("it is not executable".to_owned());
    }
    Ok(())
}

#[cfg(not(unix))]
fn executable(_path: &Path) -> Result<(), String> {
    Ok(())
}

/// Someone else must not be able to swap a cached binary.
#[cfg(unix)]
fn private(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(path)
        .map_err(|error| format!("could not inspect {}: {error}", path.display()))?;
    if metadata.mode() & 0o002 != 0 {
        return Err(format!("{} is writable by every user", path.display()));
    }
    // SAFETY: geteuid has no preconditions, cannot fail, and touches no memory of ours.
    let user = unsafe { libc::geteuid() };
    if metadata.uid() != user && metadata.uid() != 0 {
        return Err(format!("{} belongs to another user", path.display()));
    }
    Ok(())
}

#[cfg(not(unix))]
fn private(_path: &Path) -> Result<(), String> {
    Ok(())
}

fn not_running(path: &Path, settings: &Settings, required: &str) -> Result<(), String> {
    let running = settings
        .current_exe
        .as_ref()
        .and_then(|exe| exe.canonicalize().ok())
        .is_some_and(|exe| exe == path);
    if running {
        return Err(format!(
            "it is the running binary, which is not quality {required}"
        ));
    }
    Ok(())
}

/// Runs `binary --version` and requires exactly `quality <required>`.
fn probe(binary: &Path, root: &Path, required: &str) -> Result<(), String> {
    let mut child = Command::new(binary)
        .arg("--version")
        .env(DELEGATED_VARIABLE, marker(root, required))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("it could not start: {error}"))?;
    let status = match child.wait_timeout(PROBE_TIMEOUT) {
        Ok(Some(status)) => status,
        Ok(None) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "`--version` did not finish within {} seconds",
                PROBE_TIMEOUT.as_secs()
            ));
        }
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("could not wait for `--version`: {error}"));
        }
    };
    let mut output = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        let _ = stdout.take(4096).read_to_end(&mut output);
    }
    if !status.success() {
        return Err(format!("`--version` failed ({status})"));
    }
    let output = String::from_utf8_lossy(&output);
    let reported = output.trim();
    if reported == format!("quality {required}") {
        return Ok(());
    }
    let shown: String = reported
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|character| !character.is_control())
        .take(80)
        .collect();
    Err(format!(
        "it reports `{shown}` instead of `quality {required}`"
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    const PIN: &str = "9.9.9";

    fn fake(path: &Path, version: &str) {
        let folder = path.parent().unwrap();
        fs::create_dir_all(folder).unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'quality {version}'; exit 0; fi\nexit 7\n"
        );
        fs::write(path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn git(root: &Path, args: &[&str]) {
        let output = crate::git::command(root).args(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    fn manifest(directory: &Path, name: &str, version: &str) {
        fs::create_dir_all(directory).unwrap();
        let text = format!(r#"{{"name":"{name}","version":"{version}"}}"#);
        fs::write(directory.join("package.json"), text).unwrap();
    }

    struct Fixture {
        _temporary: tempfile::TempDir,
        root: PathBuf,
        home: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let temporary = tempfile::tempdir().unwrap();
            let base = temporary.path().canonicalize().unwrap();
            let root = base.join("project");
            let home = base.join("home");
            fs::create_dir_all(&root).unwrap();
            fs::create_dir_all(&home).unwrap();
            Self {
                _temporary: temporary,
                root,
                home,
            }
        }

        fn in_git() -> Self {
            let fixture = Self::new();
            git(&fixture.root, &["init", "--quiet"]);
            fixture
        }

        fn settings(&self) -> Settings {
            Settings {
                home: Some(self.home.clone()),
                ..Settings::default()
            }
        }

        fn cache(&self) -> PathBuf {
            cache_folder(&self.home, PIN).join(BINARY_NAME)
        }

        fn resolve(&self, settings: &Settings) -> Resolution {
            resolve(&self.root, PIN, settings).unwrap()
        }

        fn refuse(&self, settings: &Settings) -> String {
            resolve(&self.root, PIN, settings).unwrap_err().to_string()
        }

        /// Writes an npm install of `@santi020k/quality` whose manifests say `version` and whose
        /// binary reports `reported`, and returns the binary.
        fn install(&self, version: &str, reported: &str) -> PathBuf {
            let scope = self.root.join("node_modules").join(SCOPE);
            let platform = platform_package().expect("tests run on a published platform");
            manifest(&scope.join("quality"), PACKAGE, version);
            let directory = scope.join(&platform);
            manifest(&directory, &format!("{SCOPE}/{platform}"), version);
            let binary = directory.join(BINARY_NAME);
            fake(&binary, reported);
            binary
        }
    }

    fn delegated(resolution: Resolution) -> PathBuf {
        match resolution {
            Resolution::Delegate(candidate) => candidate.path,
            Resolution::Unavailable(notes) => panic!("expected a candidate, got {notes:?}"),
        }
    }

    fn notes(resolution: Resolution) -> Vec<String> {
        match resolution {
            Resolution::Delegate(candidate) => panic!("expected no candidate, got {candidate:?}"),
            Resolution::Unavailable(notes) => notes,
        }
    }

    fn first_note(resolution: Resolution) -> String {
        notes(resolution).into_iter().next().unwrap_or_default()
    }

    #[test]
    fn modes_parse_and_reject_unknown_values() {
        assert_eq!(Mode::parse(OsStr::new("auto")).unwrap(), Mode::Auto);
        assert_eq!(Mode::parse(OsStr::new("cache")).unwrap(), Mode::CacheOnly);
        assert_eq!(Mode::parse(OsStr::new("off")).unwrap(), Mode::Off);
        let error = Mode::parse(OsStr::new("download")).unwrap_err().to_string();
        assert!(error.contains(RESOLUTION_VARIABLE), "{error}");
        assert!(error.contains("download"), "{error}");
    }

    #[test]
    fn the_default_home_follows_xdg_and_ignores_relative_paths() {
        fn lookup(
            values: &'static [(&'static str, &'static str)],
        ) -> impl Fn(&str) -> Option<OsString> {
            move |name: &str| {
                values
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| OsString::from(value))
            }
        }
        assert_eq!(
            default_home(&lookup(&[("XDG_DATA_HOME", "/d"), ("HOME", "/h")])),
            Some(PathBuf::from("/d/quality"))
        );
        assert_eq!(
            default_home(&lookup(&[("XDG_DATA_HOME", "d"), ("HOME", "/h")])),
            Some(PathBuf::from("/h/.local/share/quality"))
        );
        assert_eq!(default_home(&lookup(&[("HOME", "relative")])), None);
    }

    #[test]
    fn a_cached_binary_of_the_pinned_version_is_selected() {
        let fixture = Fixture::new();
        fake(&fixture.cache(), PIN);
        let found = delegated(fixture.resolve(&fixture.settings()));
        assert_eq!(found, fixture.cache());
    }

    #[test]
    fn nothing_is_found_without_candidates_and_nothing_is_downloaded() {
        let fixture = Fixture::new();
        assert!(notes(fixture.resolve(&fixture.settings())).is_empty());
        assert!(!cache_folder(&fixture.home, PIN).exists());
        assert!(notes(fixture.resolve(&Settings::default())).is_empty());
    }

    #[test]
    fn cached_binaries_that_fail_a_check_never_run() {
        let fixture = Fixture::new();
        let binary = fixture.cache();
        let folder = binary.parent().unwrap().to_path_buf();
        let chmod = |path: &Path, mode| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };

        fake(&binary, "9.9.8");
        let note = first_note(fixture.resolve(&fixture.settings()));
        assert!(note.contains("reports `quality 9.9.8`"), "{note}");

        fake(&binary, PIN);
        chmod(&binary, 0o644);
        let note = first_note(fixture.resolve(&fixture.settings()));
        assert!(note.contains("not executable"), "{note}");

        chmod(&binary, 0o757);
        let note = first_note(fixture.resolve(&fixture.settings()));
        assert!(note.contains("writable by every user"), "{note}");

        chmod(&binary, 0o755);
        chmod(&folder, 0o777);
        let note = first_note(fixture.resolve(&fixture.settings()));
        assert!(note.contains("writable by every user"), "{note}");
        chmod(&folder, 0o755);

        let running = Settings {
            current_exe: Some(binary.clone()),
            ..fixture.settings()
        };
        let note = first_note(fixture.resolve(&running));
        assert!(note.contains("running binary"), "{note}");
    }

    #[test]
    fn a_cache_inside_the_checkout_is_refused() {
        let fixture = Fixture::new();
        let home = fixture.root.join(".quality-home");
        fake(&cache_folder(&home, PIN).join(BINARY_NAME), PIN);
        let settings = Settings {
            home: Some(home),
            ..Settings::default()
        };
        let note = first_note(fixture.resolve(&settings));
        assert!(note.contains("inside the project"), "{note}");
    }

    #[test]
    fn a_symlinked_cache_entry_into_the_checkout_is_refused() {
        let fixture = Fixture::new();
        let planted = fixture.root.join("tools").join(BINARY_NAME);
        fake(&planted, PIN);
        fs::create_dir_all(cache_folder(&fixture.home, PIN)).unwrap();
        std::os::unix::fs::symlink(&planted, fixture.cache()).unwrap();
        let note = first_note(fixture.resolve(&fixture.settings()));
        assert!(note.contains("inside the project"), "{note}");
    }

    #[test]
    fn an_untracked_npm_install_wins_over_the_cache() {
        let fixture = Fixture::in_git();
        let local = fixture.install(PIN, PIN).canonicalize().unwrap();
        fake(&fixture.cache(), PIN);
        assert_eq!(delegated(fixture.resolve(&fixture.settings())), local);

        let cache_only = Settings {
            mode: Mode::CacheOnly,
            ..fixture.settings()
        };
        assert_eq!(delegated(fixture.resolve(&cache_only)), fixture.cache());
    }

    #[test]
    fn a_pnpm_layout_is_followed_through_its_virtual_store() {
        let fixture = Fixture::in_git();
        let platform = platform_package().unwrap();
        let store = fixture
            .root
            .join("node_modules/.pnpm/@santi020k+quality@9.9.9/node_modules")
            .join(SCOPE);
        manifest(&store.join("quality"), PACKAGE, PIN);
        manifest(&store.join(&platform), &format!("{SCOPE}/{platform}"), PIN);
        let binary = store.join(&platform).join(BINARY_NAME);
        fake(&binary, PIN);
        let scope = fixture.root.join("node_modules").join(SCOPE);
        fs::create_dir_all(&scope).unwrap();
        std::os::unix::fs::symlink(store.join("quality"), scope.join("quality")).unwrap();

        let found = delegated(fixture.resolve(&Settings::default()));
        assert_eq!(found, binary.canonicalize().unwrap());
    }

    #[test]
    fn an_npm_install_of_another_version_falls_back_to_the_cache() {
        let fixture = Fixture::in_git();
        fixture.install("9.9.8", "9.9.8");
        fake(&fixture.cache(), PIN);
        let found = delegated(fixture.resolve(&fixture.settings()));
        assert_eq!(found, fixture.cache());

        fs::remove_file(fixture.cache()).unwrap();
        let note = first_note(fixture.resolve(&fixture.settings()));
        assert!(note.contains("is version 9.9.8, not 9.9.9"), "{note}");
    }

    #[test]
    fn a_manifest_that_lies_about_the_binary_is_caught_by_the_probe() {
        let fixture = Fixture::in_git();
        fixture.install(PIN, "1.0.0");
        let note = first_note(fixture.resolve(&Settings::default()));
        assert!(note.contains("reports `quality 1.0.0`"), "{note}");
    }

    #[test]
    fn a_committed_node_modules_binary_never_runs() {
        let fixture = Fixture::in_git();
        let binary = fixture.install(PIN, PIN);
        let relative = binary.strip_prefix(&fixture.root).unwrap();
        let path = relative.to_str().unwrap();
        git(&fixture.root, &["add", "--force", "--", path]);
        let note = first_note(fixture.resolve(&Settings::default()));
        assert!(note.contains("committed to the repository"), "{note}");
    }

    #[test]
    fn a_node_modules_binary_outside_git_is_not_trusted() {
        let fixture = Fixture::new();
        fixture.install(PIN, PIN);
        let note = first_note(fixture.resolve(&Settings::default()));
        assert!(note.contains("Git could not confirm"), "{note}");
    }

    #[test]
    fn a_missing_platform_package_is_explained() {
        let fixture = Fixture::in_git();
        let binary = fixture.install(PIN, PIN);
        fs::remove_dir_all(binary.parent().unwrap()).unwrap();
        let note = first_note(fixture.resolve(&Settings::default()));
        assert!(note.contains("is not installed"), "{note}");
    }

    #[test]
    fn an_explicit_binary_is_honored_or_the_command_stops() {
        let fixture = Fixture::new();
        let chosen = fixture.home.join("chosen").join(BINARY_NAME);
        fake(&chosen, PIN);
        // The cache would also match, but the explicit choice comes first.
        fake(&fixture.cache(), PIN);
        let explicit = |binary: PathBuf| Settings {
            binary: Some(binary),
            ..fixture.settings()
        };
        let found = delegated(fixture.resolve(&explicit(chosen.clone())));
        assert_eq!(found, chosen);

        // A wrong explicit binary stops the command instead of falling back to the cache.
        fake(&chosen, "9.9.8");
        let error = fixture.refuse(&explicit(chosen.clone()));
        assert!(error.contains(BINARY_VARIABLE), "{error}");
        assert!(error.contains("reports `quality 9.9.8`"), "{error}");

        let error = fixture.refuse(&explicit(PathBuf::from("bin/quality")));
        assert!(error.contains("absolute path"), "{error}");

        let error = fixture.refuse(&explicit(fixture.home.join("missing")));
        assert!(error.contains("does not exist"), "{error}");
    }

    #[test]
    fn off_disables_resolution_and_conflicts_with_an_explicit_binary() {
        let fixture = Fixture::new();
        fake(&fixture.cache(), PIN);
        let off = Settings {
            mode: Mode::Off,
            ..fixture.settings()
        };
        assert!(notes(fixture.resolve(&off)).is_empty());
        let conflict = Settings {
            binary: Some(fixture.cache()),
            ..off
        };
        let error = fixture.refuse(&conflict);
        assert!(error.contains("=off"), "{error}");
    }

    #[test]
    fn a_delegated_process_does_not_hand_over_again() {
        let fixture = Fixture::new();
        fake(&fixture.cache(), PIN);
        let child = Settings {
            delegated: Some(marker(&fixture.root, PIN)),
            ..fixture.settings()
        };
        let note = first_note(fixture.resolve(&child));
        assert!(note.contains("not handed over again"), "{note}");

        // A nested invocation for another project still resolves.
        let nested = Settings {
            delegated: Some(marker(&fixture.home, PIN)),
            ..fixture.settings()
        };
        assert_eq!(delegated(fixture.resolve(&nested)), fixture.cache());
    }
}
