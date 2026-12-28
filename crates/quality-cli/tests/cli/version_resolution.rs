//! A binary of another version hands a pinned project to the exact release it pins, from the
//! project's npm install or the per-user cache, and never runs anything it cannot trust.
#![cfg(unix)]

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;

use crate::support::{git, initialize_git, isolated_command};

const PIN: &str = "9.9.9";

fn script(path: &Path, body: &str) {
    let folder = path.parent().unwrap();
    fs::create_dir_all(folder).unwrap();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A stand-in release that reports `version`, then records how it ran and exits with 7.
fn fake_release(path: &Path, version: &str, source: &str) {
    script(
        path,
        &format!(
            "if [ \"$1\" = --version ]; then echo 'quality {version}'; exit 0; fi\n\
             {{ printf '%s\\n' \"$@\"; echo \"delegated=$QUALITY_PIN_DELEGATED\"; echo source={source}; }} > \"$QUALITY_TEST_RECORD\"\n\
             exit 7\n"
        ),
    );
}

/// The npm package name of this platform's binary, as scripts/npm-packages.mjs writes it.
fn platform_package() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "quality-darwin-arm64",
        ("macos", "x86_64") => "quality-darwin-x64",
        ("linux", "aarch64") => "quality-linux-arm64-gnu",
        ("linux", "x86_64") => "quality-linux-x64-gnu",
        other => panic!("no published Quality binary for {other:?}"),
    }
}

struct Project {
    _temporary: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    record: PathBuf,
}

impl Project {
    fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path().canonicalize().unwrap();
        let root = base.join("project");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(".quality-version"), format!("{PIN}\n")).unwrap();
        Self {
            _temporary: temporary,
            root,
            home: base.join("home"),
            record: base.join("record"),
        }
    }

    fn cached(&self) -> PathBuf {
        self.home.join("versions").join(PIN).join("quality")
    }

    fn run(&self, args: &[&str], variables: &[(&str, &OsStr)]) -> Output {
        let mut command = isolated_command(env!("CARGO_BIN_EXE_quality"));
        command
            .arg("--root")
            .arg(&self.root)
            .args(args)
            .env("QUALITY_HOME", &self.home)
            .env("QUALITY_TEST_RECORD", &self.record);
        for (name, value) in variables {
            command.env(name, value);
        }
        command.output().unwrap()
    }

    /// The arguments and marks that the handed-over release recorded.
    fn recorded(&self) -> Vec<String> {
        fs::read_to_string(&self.record)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn marker(&self) -> String {
        format!("delegated={PIN}@{}", self.root.display())
    }

    /// Writes an npm install of `@santi020k/quality` at the pin, with a stand-in binary.
    fn install_npm_package(&self) -> PathBuf {
        let scope = self.root.join("node_modules/@santi020k");
        let manifest = |folder: &Path, name: &str| {
            fs::create_dir_all(folder).unwrap();
            let text = format!(r#"{{"name":"{name}","version":"{PIN}"}}"#);
            fs::write(folder.join("package.json"), text).unwrap();
        };
        manifest(&scope.join("quality"), "@santi020k/quality");
        let platform = platform_package();
        let folder = scope.join(platform);
        manifest(&folder, &format!("@santi020k/{platform}"));
        fake_release(&folder.join("quality"), PIN, "npm");
        folder
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_direct_command_runs_the_cached_pinned_release_with_the_same_arguments() {
    let project = Project::new();
    fake_release(&project.cached(), PIN, "cache");

    let output = project.run(&["ci", "history"], &[]);
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    let root = project.root.to_str().unwrap();
    let recorded = project.recorded();
    assert_eq!(recorded[..4], ["--root", root, "ci", "history"]);
    assert_eq!(recorded[4..], [project.marker(), "source=cache".to_owned()]);
}

#[test]
fn arguments_only_the_pinned_release_knows_are_handed_over_before_parsing() {
    let project = Project::new();
    fake_release(&project.cached(), PIN, "cache");
    let root = project.root.to_str().unwrap();
    for args in [
        &["brand-new-command", "--its-flag"][..],
        &["ci", "history", "--flag-from-the-future"],
        &["--global-from-the-future", "check"],
    ] {
        let _ = fs::remove_file(&project.record);
        let output = project.run(args, &[]);
        assert_eq!(output.status.code(), Some(7), "{args:?}: {output:?}");
        let recorded = project.recorded();
        assert_eq!(recorded[..2], ["--root", root], "{recorded:?}");
        assert_eq!(recorded[2..2 + args.len()], *args, "{recorded:?}");
        assert!(recorded.contains(&project.marker()), "{recorded:?}");
    }

    // `--root` after the command, in either spelling, still locates the pin.
    for root_args in [
        vec!["--root".to_owned(), root.to_owned()],
        vec![format!("--root={root}")],
    ] {
        let _ = fs::remove_file(&project.record);
        let output = isolated_command(env!("CARGO_BIN_EXE_quality"))
            .args(["brand-new-command"])
            .args(&root_args)
            .env("QUALITY_HOME", &project.home)
            .env("QUALITY_TEST_RECORD", &project.record)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(7), "{output:?}");
        assert!(project.recorded().contains(&project.marker()));
    }
}

#[test]
fn unparsed_arguments_keep_their_errors_where_the_pin_does_not_apply() {
    let project = Project::new();
    fake_release(&project.cached(), PIN, "cache");
    // Commands that run under any pin, or need no project, keep this binary's parse error.
    for args in [
        &["stack", "--flag-from-the-future"][..],
        &["migrate", "--flag-from-the-future"],
        &["completions", "not-a-shell"],
        &["instructions", "--flag-from-the-future"],
    ] {
        let output = project.run(args, &[]);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(stderr(&output).contains("error:"), "{args:?}: {output:?}");
        assert!(!project.record.exists(), "{args:?}");
    }
    // Help and version are this binary's own.
    let help = project.run(&["--help"], &[]);
    assert!(help.status.success(), "{help:?}");
    assert!(String::from_utf8_lossy(&help.stdout).contains("Usage"));
    let version = project.run(&["--version"], &[]);
    assert!(version.status.success(), "{version:?}");
    let printed = String::from_utf8_lossy(&version.stdout);
    assert!(printed.contains(env!("CARGO_PKG_VERSION")), "{printed}");
    assert!(!project.record.exists());

    // Without a pinned release to run, the parse error is unchanged.
    fs::remove_file(project.cached()).unwrap();
    let output = project.run(&["brand-new-command"], &[]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        stderr(&output).contains("unrecognized subcommand"),
        "{output:?}"
    );
    let off = [("QUALITY_PIN_RESOLUTION", OsStr::new("off"))];
    fake_release(&project.cached(), PIN, "cache");
    let output = project.run(&["brand-new-command"], &off);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        stderr(&output).contains("unrecognized subcommand"),
        "{output:?}"
    );
    assert!(!project.record.exists());

    // A project without a pin is never handed over.
    fs::remove_file(project.root.join(".quality-version")).unwrap();
    let output = project.run(&["brand-new-command"], &[]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(!project.record.exists());
}

#[test]
fn a_hook_runs_the_cached_pinned_release() {
    let project = Project::new();
    initialize_git(&project.root);
    fs::write(
        project.root.join("quality.yml"),
        "version: 1\nhooks:\n  pre-commit:\n    steps:\n      - command: git\n        args: [--version]\n",
    )
    .unwrap();
    fake_release(&project.cached(), PIN, "cache");

    let output = project.run(&["hooks", "run", "pre-commit"], &[]);
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    let recorded = project.recorded();
    assert_eq!(recorded[2..5], ["hooks", "run", "pre-commit"]);
    assert!(recorded.contains(&project.marker()), "{recorded:?}");
}

#[test]
fn an_untracked_npm_install_wins_and_a_committed_one_never_runs() {
    let project = Project::new();
    initialize_git(&project.root);
    let package = project.install_npm_package();
    fake_release(&project.cached(), PIN, "cache");

    let output = project.run(&["ci", "history"], &[]);
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    assert!(project.recorded().contains(&"source=npm".to_owned()));

    // A checkout that ships the binary does not get to run it.
    let relative = package.strip_prefix(&project.root).unwrap();
    let path = relative.to_str().unwrap();
    git(&project.root, &["add", "--force", "--", path]);
    let output = project.run(&["ci", "history"], &[]);
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    assert!(project.recorded().contains(&"source=cache".to_owned()));

    // With only the committed one, the command is refused and says why.
    fs::remove_file(project.cached()).unwrap();
    fs::remove_file(&project.record).unwrap();
    let output = project.run(&["ci", "history"], &[]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = stderr(&output);
    assert!(stderr.contains("requires quality 9.9.9"), "{stderr}");
    assert!(stderr.contains("committed to the repository"), "{stderr}");
    assert!(!project.record.exists());
}

#[test]
fn without_a_release_the_refusal_says_where_to_keep_one() {
    let project = Project::new();
    let output = project.run(&["ci", "history"], &[]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = stderr(&output);
    assert!(stderr.contains("requires quality 9.9.9"), "{stderr}");
    let folder = project.home.join("versions").join(PIN);
    let install = format!("QUALITY_INSTALL_DIR='{}'", folder.display());
    assert!(stderr.contains(&install), "{stderr}");
    // Nothing was downloaded.
    assert!(!project.home.exists());
}

#[test]
fn turning_resolution_off_keeps_the_previous_refusal() {
    let project = Project::new();
    fake_release(&project.cached(), PIN, "cache");
    let off = [("QUALITY_PIN_RESOLUTION", OsStr::new("off"))];
    let output = project.run(&["ci", "history"], &off);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(stderr(&output).contains("requires quality 9.9.9"));
    assert!(!project.record.exists());
}

#[test]
fn an_unknown_resolution_setting_stops_the_command() {
    let project = Project::new();
    fake_release(&project.cached(), PIN, "cache");
    let unknown = [("QUALITY_PIN_RESOLUTION", OsStr::new("download"))];
    let output = project.run(&["ci", "history"], &unknown);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(stderr(&output).contains("QUALITY_PIN_RESOLUTION"));
    assert!(!project.record.exists());
}

#[test]
fn a_release_that_reports_another_version_is_not_run() {
    let project = Project::new();
    fake_release(&project.cached(), "9.9.8", "cache");
    let output = project.run(&["ci", "history"], &[]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = stderr(&output);
    assert!(stderr.contains("reports `quality 9.9.8`"), "{stderr}");
    assert!(!project.record.exists());
}

#[test]
fn a_wrong_explicit_binary_stops_the_command_without_falling_back() {
    let project = Project::new();
    fake_release(&project.cached(), PIN, "cache");
    let chosen = project.home.join("chosen/quality");
    fake_release(&chosen, "9.9.8", "explicit");
    let explicit = [("QUALITY_PIN_BINARY", chosen.as_os_str())];
    let output = project.run(&["ci", "history"], &explicit);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = stderr(&output);
    assert!(stderr.contains("QUALITY_PIN_BINARY"), "{stderr}");
    assert!(!project.record.exists());

    fake_release(&chosen, PIN, "explicit");
    let output = project.run(&["ci", "history"], &explicit);
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    assert!(project.recorded().contains(&"source=explicit".to_owned()));
}

#[test]
fn a_wrapper_that_runs_another_version_is_not_handed_over_again() {
    let project = Project::new();
    // It claims the pin, then runs this binary, which must refuse instead of looping.
    script(
        &project.cached(),
        &format!(
            "if [ \"$1\" = --version ]; then echo 'quality {PIN}'; exit 0; fi\nexec \"$QUALITY_TEST_REAL\" \"$@\"\n"
        ),
    );
    let real = [(
        "QUALITY_TEST_REAL",
        OsStr::new(env!("CARGO_BIN_EXE_quality")),
    )];
    let output = project.run(&["ci", "history"], &real);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = stderr(&output);
    assert!(stderr.contains("not handed over again"), "{stderr}");
    assert!(stderr.contains("requires quality 9.9.9"), "{stderr}");
}

#[test]
fn a_matching_pin_never_hands_over() {
    let project = Project::new();
    let version = env!("CARGO_PKG_VERSION");
    fs::write(
        project.root.join(".quality-version"),
        format!("{version}\n"),
    )
    .unwrap();
    let cached = project.home.join("versions").join(version).join("quality");
    fake_release(&cached, version, "cache");
    let output = project.run(&["ci", "history"], &[]);
    assert!(output.status.success(), "{output:?}");
    assert!(!project.record.exists());
}
