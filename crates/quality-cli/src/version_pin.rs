use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::pin_resolver::{self, Resolution};
use crate::release::Version;

const VERSION_FILE: &str = ".quality-version";

/// How a newer binary treats an older pin.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Leniency {
    /// A newer release of the same major version runs with a warning.
    SameMajor,
    /// Any newer release runs with a warning. Hooks use this, so that a merge or the
    /// commit that updates the pin is not blocked by the pin it replaces.
    AnyNewer,
}

/// Checks the running binary against `.quality-version`. When they differ, the exact pinned
/// release runs instead if [`pin_resolver`] finds a trusted one: this process is replaced and
/// this function does not return. Otherwise the pin is judged as before.
pub fn enforce(root: &Path, leniency: Leniency) -> Result<()> {
    let actual = env!("CARGO_PKG_VERSION");
    let Some((required, pinned)) = read(root)? else {
        return Ok(());
    };
    let mut notes = Vec::new();
    let mut home = None;
    if required != actual {
        let settings = pin_resolver::Settings::from_environment()?;
        match pin_resolver::resolve(root, &required, &settings)? {
            Resolution::Delegate(candidate) => {
                match pin_resolver::delegate(root, &required, &candidate)? {}
            }
            Resolution::Unavailable(found) => notes = found,
        }
        home = settings.home;
    }
    match compare(&required, pinned, actual, leniency) {
        Ok(None) => Ok(()),
        Ok(Some(warning)) => {
            eprintln!("warning: {warning}{}", listed(&notes));
            Ok(())
        }
        Err(message) => {
            let guidance = home
                .map(|home| cache_guidance(&home, &required))
                .unwrap_or_default();
            anyhow::bail!("{message}{}{guidance}", listed(&notes))
        }
    }
}

/// Commands that run whatever version is pinned, or that need no project, keep this binary's
/// parse error rather than being handed over. `instructions` needs a project only with `--write`.
fn handled_without_the_pin(command: &str, arguments: &[OsString]) -> bool {
    match command {
        "stack" | "migrate" | "completions" | "help" => true,
        "instructions" => !arguments.iter().any(|argument| argument == "--write"),
        _ => false,
    }
}

/// The global `--root` value and the first word that can name a command, read from raw
/// arguments without knowing which flags take values.
fn scan(arguments: &[OsString]) -> (Option<PathBuf>, Option<String>) {
    let mut root = None;
    let mut command = None;
    let mut words = arguments.iter().skip(1);
    while let Some(word) = words.next() {
        match word.to_str() {
            Some("--") => break,
            Some("--root") => root = words.next().map(PathBuf::from),
            Some(text) if text.starts_with("--root=") => {
                root = Some(PathBuf::from(&text["--root=".len()..]));
            }
            Some(text) if text.starts_with('-') => {}
            _ => {
                if command.is_none() {
                    command = Some(word.to_string_lossy().into_owned());
                }
            }
        }
    }
    (root, command)
}

/// Runs before arguments are parsed, when this binary cannot parse them: if the project pins
/// another version and [`pin_resolver`] finds that exact trusted release, this process is
/// replaced by it, since a newer release may know the command or flag. Otherwise it returns and
/// the parse error stands unchanged; only a release that cannot start is an error here.
pub fn delegate_unparsed(arguments: &[OsString]) -> Result<()> {
    let (root, command) = scan(arguments);
    let Some(command) = command else {
        return Ok(());
    };
    if handled_without_the_pin(&command, arguments) {
        return Ok(());
    }
    let Some(root) = root.or_else(|| std::env::current_dir().ok()) else {
        return Ok(());
    };
    let Ok(root) = root.canonicalize() else {
        return Ok(());
    };
    let Ok(Some((required, _))) = read(&root) else {
        return Ok(());
    };
    if required == env!("CARGO_PKG_VERSION") {
        return Ok(());
    }
    let Ok(settings) = pin_resolver::Settings::from_environment() else {
        return Ok(());
    };
    if let Ok(Resolution::Delegate(candidate)) = pin_resolver::resolve(&root, &required, &settings)
    {
        match pin_resolver::delegate(&root, &required, &candidate)? {}
    }
    Ok(())
}

/// What resolution found and refused, one line each.
fn listed(notes: &[String]) -> String {
    let mut list = String::new();
    for note in notes {
        list.push_str("\n  - ");
        list.push_str(note);
    }
    list
}

/// Returns a warning when an older pin is accepted.
#[cfg(test)]
fn check(root: &Path, actual: &str, leniency: Leniency) -> Result<Option<String>> {
    match read(root)? {
        Some((required, pinned)) => {
            compare(&required, pinned, actual, leniency).map_err(anyhow::Error::msg)
        }
        None => Ok(None),
    }
}

/// The validated pin, or `None` when the project has no `.quality-version`.
pub(crate) fn read(root: &Path) -> Result<Option<(String, Version)>> {
    let path = root.join(VERSION_FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let required =
        fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))?;
    let required = required
        .strip_prefix('\u{feff}')
        .unwrap_or(&required)
        .trim();
    if required.is_empty() {
        anyhow::bail!("{VERSION_FILE} is empty; write a version such as `2.0.0`");
    }
    let pinned = Version::parse(required).map_err(|error| {
        let correction = corrected_pin(required)
            .map(|fixed| format!("\nWrite `{fixed}` instead: {}", pin_command(&fixed)))
            .unwrap_or_default();
        anyhow::anyhow!(
            "invalid version `{required}` in {VERSION_FILE}: {error}\n\
             Use MAJOR.MINOR.PATCH without a v prefix or leading zeros (for example, 5.0.0 or 5.0.0-rc.1).{correction}"
        )
    })?;
    Ok(Some((required.to_owned(), pinned)))
}

/// Suggest a valid pin only when removing a version prefix or leading zeros is enough.
/// Preserve alphanumeric identifiers and build metadata exactly.
fn corrected_pin(text: &str) -> Option<String> {
    fn trimmed(identifier: &str) -> &str {
        if identifier.is_empty() || !identifier.bytes().all(|byte| byte.is_ascii_digit()) {
            return identifier;
        }
        match identifier.trim_start_matches('0') {
            "" => "0",
            number => number,
        }
    }
    fn joined(part: &str) -> String {
        part.split('.').map(trimmed).collect::<Vec<_>>().join(".")
    }
    let unprefixed = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let (rest, build) = match unprefixed.split_once('+') {
        Some((rest, build)) => (rest, Some(build)),
        None => (unprefixed, None),
    };
    let (core, pre) = match rest.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (rest, None),
    };
    let mut candidate = joined(core);
    if let Some(pre) = pre {
        candidate.push('-');
        candidate.push_str(&joined(pre));
    }
    if let Some(build) = build {
        // Build metadata may keep leading zeros, so it is copied unchanged.
        candidate.push('+');
        candidate.push_str(build);
    }
    (candidate != text && Version::parse(&candidate).is_ok()).then_some(candidate)
}

/// Judges a pin against the running version: `Ok(None)` when they match, a warning when an older
/// pin is accepted, and the refusal with recovery guidance otherwise.
fn compare(
    required: &str,
    mut pinned: Version,
    actual: &str,
    leniency: Leniency,
) -> Result<Option<String>, String> {
    if required == actual {
        return Ok(None);
    }
    let mut running = Version::parse(actual)
        .map_err(|error| format!("the running quality version `{actual}` is invalid: {error}"))?;
    // Build metadata matters for an exact pin but cannot make a release newer.
    running.build = None;
    pinned.build = None;
    let newer = !running.is_prerelease() && running > pinned;
    let same_major = running.major == pinned.major;
    if newer && (same_major || leniency == Leniency::AnyNewer) {
        return Ok(Some(format!(
            "this project pins quality {required} in {VERSION_FILE}, and quality {actual} is running; update the pin when the project is ready: {}",
            pin_command(actual)
        )));
    }
    let mut message = format!(
        "this project requires quality {required} from {VERSION_FILE}, but quality {actual} is running\n{}",
        install_guidance(required)
    );
    if newer {
        message.push_str(&format!(
            "\nOr move the project to quality {actual}: {}",
            pin_command(actual)
        ));
    }
    Err(message)
}

/// How to keep the pinned release beside others, where Quality selects it without a download.
#[cfg(not(windows))]
fn cache_guidance(home: &Path, required: &str) -> String {
    let folder = pin_resolver::cache_folder(home, required);
    let quoted = folder.to_string_lossy().replace('\'', r"'\''");
    format!(
        "\nOr keep quality {required} for pinned projects only, which Quality then runs automatically:\n\
         curl --proto '=https' --tlsv1.2 -fsSL https://raw.githubusercontent.com/santi020k/quality/v{required}/install.sh | QUALITY_INSTALL_DIR='{quoted}' sh -s -- santi020k/quality v{required}"
    )
}

#[cfg(windows)]
fn cache_guidance(home: &Path, required: &str) -> String {
    format!(
        "\nOr keep quality {required} for pinned projects only, which Quality then runs automatically: verify the archive the same way and extract quality.exe into {}",
        pin_resolver::cache_folder(home, required).display()
    )
}

pub(crate) fn pin_command(version: &str) -> String {
    format!("printf '%s\\n' {version} > {VERSION_FILE}")
}

#[cfg(not(windows))]
fn install_guidance(required: &str) -> String {
    format!(
        "Install the required checksum-verified release:\n\
         curl --proto '=https' --tlsv1.2 -fsSL https://raw.githubusercontent.com/santi020k/quality/v{required}/install.sh | sh -s -- santi020k/quality v{required}"
    )
}

#[cfg(windows)]
fn install_guidance(required: &str) -> String {
    format!(
        "Download the Windows archive and its SHA-256 file from the quality v{required} release, verify the checksum, and replace the active quality.exe:\n\
         https://github.com/santi020k/quality/releases/tag/v{required}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_a_matching_version_and_an_absent_pin() {
        let temporary = tempfile::tempdir().unwrap();
        let strict = Leniency::SameMajor;
        assert!(check(temporary.path(), "1.2.0", strict).unwrap().is_none());
        fs::write(temporary.path().join(VERSION_FILE), "\u{feff}2.0.0\r\n").unwrap();
        assert!(check(temporary.path(), "2.0.0", strict).unwrap().is_none());
        fs::write(temporary.path().join(VERSION_FILE), "1.2.0\n").unwrap();
        assert!(check(temporary.path(), "1.2.0", strict).unwrap().is_none());
    }

    #[test]
    fn rejects_mismatched_and_invalid_versions_with_recovery_guidance() {
        let temporary = tempfile::tempdir().unwrap();
        fs::write(temporary.path().join(VERSION_FILE), "1.3.0\n").unwrap();
        let mismatch = check(temporary.path(), "1.2.0", Leniency::AnyNewer)
            .unwrap_err()
            .to_string();
        assert!(mismatch.contains("requires quality 1.3.0"));
        assert!(mismatch.contains("v1.3.0"));
        assert!(!mismatch.contains("Or move"));

        fs::write(temporary.path().join(VERSION_FILE), "v1.3.0\n").unwrap();
        assert!(check(temporary.path(), "1.2.0", Leniency::SameMajor).is_err());

        fs::write(
            temporary.path().join(VERSION_FILE),
            "1.3.0-beta.1+build.4\n",
        )
        .unwrap();
        assert!(
            check(
                temporary.path(),
                "1.3.0-beta.1+build.4",
                Leniency::SameMajor
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn a_newer_release_warns_within_its_major_and_hooks_accept_any_newer_one() {
        let temporary = tempfile::tempdir().unwrap();
        fs::write(temporary.path().join(VERSION_FILE), "4.0.1\n").unwrap();
        let warning = check(temporary.path(), "4.1.0", Leniency::SameMajor)
            .unwrap()
            .unwrap();
        assert!(warning.contains("pins quality 4.0.1"));
        assert!(warning.contains("printf '%s\\n' 4.1.0 > .quality-version"));

        fs::write(temporary.path().join(VERSION_FILE), "3.5.0\n").unwrap();
        let refused = check(temporary.path(), "4.1.0", Leniency::SameMajor)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("requires quality 3.5.0"));
        assert!(refused.contains("Or move the project to quality 4.1.0"));
        assert!(
            check(temporary.path(), "4.1.0", Leniency::AnyNewer)
                .unwrap()
                .is_some()
        );

        // A prerelease of the next version is not a release of it.
        fs::write(temporary.path().join(VERSION_FILE), "4.1.0\n").unwrap();
        assert!(check(temporary.path(), "4.1.0-rc.1", Leniency::AnyNewer).is_err());
        fs::write(temporary.path().join(VERSION_FILE), "4.1.0-rc.1\n").unwrap();
        assert!(
            check(temporary.path(), "4.1.0", Leniency::SameMajor)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn an_invalid_pin_is_refused_before_any_resolution() {
        let temporary = tempfile::tempdir().unwrap();
        fs::write(temporary.path().join(VERSION_FILE), "../4.0.0\n").unwrap();
        let error = read(temporary.path()).unwrap_err().to_string();
        assert!(error.contains("invalid version"), "{error}");
        fs::write(temporary.path().join(VERSION_FILE), " \n").unwrap();
        assert!(read(temporary.path()).is_err());
        fs::remove_file(temporary.path().join(VERSION_FILE)).unwrap();
        assert_eq!(read(temporary.path()).unwrap(), None);
    }

    fn words(text: &[&str]) -> Vec<OsString> {
        text.iter().map(OsString::from).collect()
    }

    #[test]
    fn scans_the_root_and_command_from_raw_arguments() {
        let scanned = |text: &[&str]| scan(&words(text));
        assert_eq!(
            scanned(&["quality", "--root", "/p", "new-command", "--new-flag"]),
            (Some(PathBuf::from("/p")), Some("new-command".to_owned()))
        );
        assert_eq!(
            scanned(&["quality", "--verbose", "ci", "history", "--root=/q"]),
            (Some(PathBuf::from("/q")), Some("ci".to_owned()))
        );
        assert_eq!(scanned(&["quality", "--new-flag"]), (None, None));
        assert_eq!(scanned(&["quality", "--", "--root", "/p"]), (None, None));
    }

    #[test]
    fn commands_that_ignore_the_pin_are_never_handed_over() {
        for command in ["stack", "migrate", "completions", "help", "instructions"] {
            assert!(handled_without_the_pin(
                command,
                &words(&["quality", command])
            ));
        }
        let write = words(&["quality", "instructions", "--write", "--new"]);
        assert!(!handled_without_the_pin("instructions", &write));
        assert!(!handled_without_the_pin("ci", &words(&["quality", "ci"])));
        assert!(!handled_without_the_pin("new-command", &[]));
    }

    #[test]
    fn refusals_list_what_resolution_rejected() {
        assert_eq!(listed(&[]), "");
        let notes = ["first".to_owned(), "second".to_owned()];
        assert_eq!(listed(&notes), "\n  - first\n  - second");
    }

    #[cfg(not(windows))]
    #[test]
    fn cache_guidance_installs_into_the_quoted_version_folder() {
        let guidance = cache_guidance(Path::new("/home/o'neil/quality"), "4.2.0");
        assert!(
            guidance.contains("QUALITY_INSTALL_DIR='/home/o'\\''neil/quality/versions/4.2.0'"),
            "{guidance}"
        );
        assert!(guidance.contains("santi020k/quality v4.2.0"), "{guidance}");
    }

    #[test]
    fn rejects_invalid_pins_even_for_hooks() {
        let temporary = tempfile::tempdir().unwrap();
        for pin in [
            "04.0.0",
            "5.0.0-rc.01",
            "4.18446744073709551616.0",
            "v5.0.0",
        ] {
            fs::write(temporary.path().join(VERSION_FILE), pin).unwrap();
            let error = check(temporary.path(), "5.0.0", Leniency::AnyNewer)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(&format!("invalid version `{pin}` in {VERSION_FILE}")),
                "{error}"
            );
            assert!(error.contains("MAJOR.MINOR.PATCH"));
        }

        fs::write(temporary.path().join(VERSION_FILE), "05.0.0-rc.01\n").unwrap();
        let error = check(temporary.path(), "5.0.0", Leniency::AnyNewer)
            .unwrap_err()
            .to_string();
        assert!(error.contains("Write `5.0.0-rc.1` instead"), "{error}");
        assert!(error.contains("printf '%s\\n' 5.0.0-rc.1 > .quality-version"));
        fs::write(temporary.path().join(VERSION_FILE), "../4.0.0\n").unwrap();
        let error = read(temporary.path()).unwrap_err().to_string();
        assert!(!error.contains("instead"), "{error}");
    }

    #[test]
    fn corrects_only_prefixes_and_leading_zeros() {
        let fixed = corrected_pin;
        assert_eq!(fixed("05.0.0-rc.01").as_deref(), Some("5.0.0-rc.1"));
        assert_eq!(fixed("v5.0.0").as_deref(), Some("5.0.0"));
        assert_eq!(fixed("V5.00.010").as_deref(), Some("5.0.10"));
        assert_eq!(fixed("00.0.0").as_deref(), Some("0.0.0"));
        // Alphanumeric identifiers and build metadata keep their zeros.
        assert_eq!(
            fixed("5.0.0-rc-01.02+007").as_deref(),
            Some("5.0.0-rc-01.2+007")
        );
        assert_eq!(fixed("5.0.0"), None);
        assert_eq!(fixed("4.18446744073709551616.0"), None);
        assert_eq!(fixed("../4.0.0"), None);
        assert_eq!(fixed("5.0"), None);
        assert_eq!(fixed("5.0.0-"), None);
    }

    #[test]
    fn orders_pins_by_semantic_precedence() {
        let temporary = tempfile::tempdir().unwrap();
        let pin = |text: &str, actual: &str, leniency: Leniency| {
            fs::write(temporary.path().join(VERSION_FILE), text).unwrap();
            check(temporary.path(), actual, leniency)
        };

        // Numbers compare numerically, not as text.
        assert!(
            pin("5.9.0\n", "5.10.0", Leniency::SameMajor)
                .unwrap()
                .is_some()
        );
        assert!(pin("5.10.0\n", "5.9.0", Leniency::AnyNewer).is_err());

        // Build metadata never makes a release newer, even for hooks.
        assert!(pin("5.0.0+a\n", "5.0.0+b", Leniency::AnyNewer).is_err());
        assert!(pin("5.0.0+a\n", "5.0.0", Leniency::AnyNewer).is_err());
        assert!(
            pin("5.0.0+a\n", "5.0.1", Leniency::SameMajor)
                .unwrap()
                .is_some()
        );

        // Only a stable binary is newer, and a prerelease never replaces another.
        assert!(pin("5.0.0-rc.1\n", "5.0.0-rc.2", Leniency::AnyNewer).is_err());
        assert!(pin("5.0.0-rc.1\n", "5.1.0-rc.0", Leniency::AnyNewer).is_err());
        assert!(
            pin("5.0.0-rc.1\n", "6.0.0", Leniency::AnyNewer)
                .unwrap()
                .is_some()
        );
        let refused = pin("5.0.0-rc.1\n", "6.0.0", Leniency::SameMajor)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("Or move the project to quality 6.0.0"));
    }
}
