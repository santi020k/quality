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
        self.cached_version(PIN)
    }

    fn cached_version(&self, version: &str) -> PathBuf {
        self.home.join("versions").join(version).join("quality")
    }

    fn pin(&self, text: &str) {
        fs::write(self.root.join(".quality-version"), text).unwrap();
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

    /// Runs from `directory` with only the given arguments, after clearing the record.
    fn run_in(&self, directory: &Path, args: &[&str], variables: &[(&str, &OsStr)]) -> Output {
        let _ = fs::remove_file(&self.record);
        let mut command = isolated_command(env!("CARGO_BIN_EXE_quality"));
        command
            .current_dir(directory)
            .args(args)
            .env("QUALITY_HOME", &self.home)
            .env("QUALITY_TEST_RECORD", &self.record);
        for (name, value) in variables {
            command.env(name, value);
        }
        command.output().unwrap()
    }

    /// Caches a wrapper that claims the pin but runs this binary, and returns the variable it
    /// needs. Resolution must refuse it instead of looping.
    fn cache_a_looping_wrapper(&self) -> [(&'static str, &'static OsStr); 1] {
        script(
            &self.cached(),
            &format!(
                "if [ \"$1\" = --version ]; then echo 'quality {PIN}'; exit 0; fi\nexec \"$QUALITY_TEST_REAL\" \"$@\"\n"
            ),
        );
        [(
            "QUALITY_TEST_REAL",
            OsStr::new(env!("CARGO_BIN_EXE_quality")),
        )]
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

/// Invocations that this binary cannot parse, whose commands never consult the pin when parsed:
/// `stack`, `migrate`, `deploy audit`, `deploy migrate`, `completions`, `help`, and `instructions`
/// without `--write`. A word after an unknown flag may be that flag's value. Quality accepts
/// `--write` only as a bare flag.
const PIN_EXEMPT: &[&[&str]] = &[
    &["stack", "--flag-from-the-future"],
    &["migrate", "--flag-from-the-future"],
    &["deploy", "audit", "--flag-from-the-future"],
    &["deploy", "migrate", "--write", "--flag-from-the-future"],
    &["deploy", "migrate", "--write", "quality.yml"],
    &["deploy", "--flag-from-the-future", "value", "audit"],
    &[
        "deploy",
        "--flag-from-the-future",
        "value",
        "migrate",
        "--write",
    ],
    &["completions", "not-a-shell"],
    &["instructions", "--flag-from-the-future"],
    &["instructions", "--write=true"],
    &["help", "brand-new-command"],
    &["--global-from-the-future", "value", "stack", "check"],
    &["--global-from-the-future", "value", "migrate", "--write"],
    &[
        "--global-from-the-future",
        "value",
        "deploy",
        "migrate",
        "--write",
    ],
    &["--global-from-the-future=value", "deploy", "audit"],
];

/// Invocations that this binary cannot parse and whose commands are judged against the pin, so
/// the exact pinned release, which may know them, runs instead. Words after `--` are never
/// Quality's command.
const HANDED_OVER: &[&[&str]] = &[
    &["brand-new-command", "--its-flag"],
    &["ci", "history", "--flag-from-the-future"],
    &["--global-from-the-future", "check"],
    &["--global-from-the-future", "value", "check"],
    &["--global-from-the-future", "brand-new-command"],
    &[
        "--global-from-the-future",
        "value",
        "brand-new-command",
        "stack",
    ],
    &["instructions", "--write", "--flag-from-the-future"],
    &["deploy", "brand-new-subcommand"],
    &[
        "deploy",
        "--flag-from-the-future",
        "value",
        "brand-new-subcommand",
    ],
    &["deploy", "plan", "--flag-from-the-future"],
    &["hooks", "brand-new-subcommand"],
    &["brand-new-command", "--", "deploy", "migrate", "--write"],
];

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
    for &args in HANDED_OVER {
        let _ = fs::remove_file(&project.record);
        let output = project.run(args, &[]);
        assert_eq!(output.status.code(), Some(7), "{args:?}: {output:?}");
        let recorded = project.recorded();
        assert_eq!(recorded[..2], ["--root", root], "{recorded:?}");
        assert_eq!(recorded[2..2 + args.len()], *args, "{recorded:?}");
        assert!(recorded.contains(&project.marker()), "{recorded:?}");
    }

    // `--root` after the command, in either spelling, still locates the pin, and `--root` after
    // `--` belongs to the unknown command, not to Quality.
    let elsewhere = project.root.parent().unwrap();
    let other = elsewhere.to_str().unwrap();
    let spelled = format!("--root={root}");
    for args in [
        &["brand-new-command", "--root", root][..],
        &["brand-new-command", spelled.as_str()],
        &["brand-new-command", "--root", root, "--", "--root", other],
    ] {
        let output = project.run_in(elsewhere, args, &[]);
        assert_eq!(output.status.code(), Some(7), "{args:?}: {output:?}");
        assert!(project.recorded().contains(&project.marker()), "{args:?}");
    }
    let output = project.run_in(elsewhere, &["brand-new-command", "--", "--root", root], &[]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(!project.record.exists(), "{output:?}");
}

#[test]
fn a_removed_deploy_migration_is_never_handed_to_an_older_pinned_release() {
    // Quality 5 still writes deploy markers from `deploy migrate --write`. Quality 6 removed the
    // command, so no spelling of it, parsed or not, may reach a pinned Quality 5 release.
    let project = Project::new();
    let old = "5.9.0";
    project.pin(&format!("{old}\n"));
    fake_release(&project.cached_version(old), old, "cache");
    let root = project.root.to_str().unwrap();
    for args in [
        &["deploy", "migrate"][..],
        &["deploy", "migrate", "--write"],
    ] {
        let output = project.run(args, &[]);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        let stderr = stderr(&output);
        assert!(
            stderr.contains("was removed in Quality 6"),
            "{args:?}: {stderr}"
        );
        assert!(!project.record.exists(), "{args:?}: {stderr}");
    }
    for args in [
        &["deploy", "migrate", "--write", "--format", "json"][..],
        &["deploy", "migrate", "--write", "--flag-from-the-future"],
        &["deploy", "migrate", "--write", "--", "quality.yml"],
        &[
            "--global-from-the-future",
            "value",
            "deploy",
            "migrate",
            "--write",
        ],
        &[
            "--global-from-the-future=value",
            "deploy",
            "migrate",
            "--write",
        ],
        &[
            "deploy",
            "--global-from-the-future",
            "value",
            "migrate",
            "--write",
        ],
        &["deploy", "--root", root, "migrate", "--write", "--future"],
        &["deploy", "migrate", "--write=true"],
    ] {
        let output = project.run(args, &[]);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(stderr(&output).contains("error:"), "{args:?}: {output:?}");
        assert!(!project.record.exists(), "{args:?}: {output:?}");
    }
}

#[test]
fn unparsed_arguments_keep_their_errors_where_the_pin_does_not_apply() {
    let project = Project::new();
    fake_release(&project.cached(), PIN, "cache");
    // Commands that run under any pin, or need no project, keep this binary's parse error. They
    // are neither handed over nor judged against the pin, which may even be invalid.
    for pin in [format!("{PIN}\n"), "v9.9.9\n".to_owned()] {
        project.pin(&pin);
        for &args in PIN_EXEMPT {
            let output = project.run(args, &[]);
            let stderr = stderr(&output);
            assert_eq!(
                output.status.code(),
                Some(2),
                "{pin:?} {args:?}: {output:?}"
            );
            assert!(stderr.contains("error:"), "{pin:?} {args:?}: {stderr}");
            assert!(
                !stderr.contains(".quality-version"),
                "{pin:?} {args:?}: {stderr}"
            );
            assert!(!project.record.exists(), "{pin:?} {args:?}: {stderr}");
        }
    }
    project.pin(&format!("{PIN}\n"));
    // Without a word that could name a command, the parse error stands alone, even in the
    // pinned project's folder and with a resolution setting that would stop any command.
    let invalid = [("QUALITY_PIN_BINARY", OsStr::new("bin/quality"))];
    for args in [
        &["--root"][..],
        &["--flag-from-the-future"],
        &["--", "--"],
        &["--", "check"],
    ] {
        for variables in [&invalid[..], &[]] {
            let output = project.run_in(&project.root, args, variables);
            let stderr = stderr(&output);
            assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
            assert!(!stderr.contains(".quality-version"), "{args:?}: {stderr}");
            assert!(!stderr.contains("QUALITY_PIN_BINARY"), "{args:?}: {stderr}");
            assert!(!project.record.exists(), "{args:?}: {stderr}");
        }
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

    // With resolution off, the parse error stands and nothing is handed over.
    let off = [("QUALITY_PIN_RESOLUTION", OsStr::new("off"))];
    let output = project.run(&["brand-new-command"], &off);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        stderr(&output).contains("unrecognized subcommand"),
        "{output:?}"
    );
    assert!(!project.record.exists());

    // A project without a pin is never handed over, and its parse error mentions no pin.
    fs::remove_file(project.root.join(".quality-version")).unwrap();
    let output = project.run(&["brand-new-command"], &[]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(!stderr(&output).contains(".quality-version"), "{output:?}");
    assert!(!project.record.exists());
}

#[test]
fn unparsed_commands_stop_with_the_same_pin_errors_as_parsed_ones() {
    let project = Project::new();
    // A trusted cached release exists, so any fallback to it would show in the record.
    fake_release(&project.cached(), PIN, "cache");
    let chosen = project.home.join("chosen/quality");
    fake_release(&chosen, "9.9.8", "explicit");
    let missing = project.home.join("missing/quality");
    let cached = project.cached();
    // A parsed command, an unknown one, and a known one with an unknown flag.
    let invocations = [
        (&["ci", "history"][..], None),
        (&["brand-new-command"][..], Some("unrecognized subcommand")),
        (
            &["ci", "history", "--flag-from-the-future"][..],
            Some("unexpected argument"),
        ),
    ];
    let refused = |pin: &str, variables: &[(&str, &OsStr)], expected: &[&str]| {
        project.pin(pin);
        for (args, parse_error) in invocations {
            let output = project.run(args, variables);
            let stderr = stderr(&output);
            let context = format!("{pin:?} {variables:?} {args:?}: {stderr}");
            assert_eq!(output.status.code(), Some(2), "{context}");
            for fragment in expected.iter().chain(&parse_error) {
                assert!(
                    stderr.contains(fragment),
                    "missing `{fragment}` in {context}"
                );
            }
            // Diagnostics never reach stdout, where a JSON consumer reads its report.
            assert!(output.stdout.is_empty(), "{context}");
            assert!(!project.record.exists(), "{context}");
        }
    };
    let pinned = format!("{PIN}\n");
    let pinned = pinned.as_str();
    refused(
        "v9.9.9\n",
        &[],
        &[
            "invalid version `v9.9.9` in .quality-version",
            "Write `9.9.9` instead",
        ],
    );
    refused(
        pinned,
        &[("QUALITY_PIN_RESOLUTION", OsStr::new("download"))],
        &["QUALITY_PIN_RESOLUTION is `download`"],
    );
    refused(
        pinned,
        &[("QUALITY_HOME", OsStr::new("relative/home"))],
        &["QUALITY_HOME must be an absolute path"],
    );
    refused(
        pinned,
        &[("QUALITY_PIN_BINARY", OsStr::new("bin/quality"))],
        &["QUALITY_PIN_BINARY must be an absolute path"],
    );
    refused(
        pinned,
        &[("QUALITY_PIN_BINARY", missing.as_os_str())],
        &["QUALITY_PIN_BINARY names", "does not exist"],
    );
    refused(
        pinned,
        &[("QUALITY_PIN_BINARY", chosen.as_os_str())],
        &["Quality refused it", "reports `quality 9.9.8`"],
    );
    refused(
        pinned,
        &[
            ("QUALITY_PIN_BINARY", cached.as_os_str()),
            ("QUALITY_PIN_RESOLUTION", OsStr::new("off")),
        ],
        &["QUALITY_PIN_RESOLUTION=off turns resolution off"],
    );
}

#[test]
fn an_unparsed_command_explains_why_the_pinned_release_did_not_run() {
    let project = Project::new();
    let folder = project.home.join("versions").join(PIN);
    let cache = format!("QUALITY_INSTALL_DIR='{}'", folder.display());
    let check = |args: &[&str], parse_error: &str, variables: &[(&str, &OsStr)], notes: &[&str]| {
        let output = project.run(args, variables);
        let stderr = stderr(&output);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {stderr}");
        // This binary's parse error stays, followed by what the pin needed.
        assert!(stderr.contains(parse_error), "{args:?}: {stderr}");
        assert!(stderr.contains(".quality-version"), "{args:?}: {stderr}");
        assert!(stderr.contains("quality 9.9.9"), "{args:?}: {stderr}");
        // How to install the pinned release, and where to keep it for automatic hand-over.
        assert!(
            stderr.contains("santi020k/quality v9.9.9"),
            "{args:?}: {stderr}"
        );
        assert!(stderr.contains(&cache), "{args:?}: {stderr}");
        for note in notes {
            assert!(
                stderr.contains(note),
                "missing `{note}` in {args:?}: {stderr}"
            );
        }
        assert!(output.stdout.is_empty(), "{args:?}: {stderr}");
        assert!(!project.record.exists(), "{args:?}: {stderr}");
    };

    // Nothing is installed, and nothing is downloaded.
    check(&["brand-new-command"], "unrecognized subcommand", &[], &[]);
    check(
        &["ci", "history", "--flag-from-the-future"],
        "unexpected argument",
        &[],
        &[],
    );
    assert!(!project.home.exists());

    // Each refused candidate is listed, as a parsed command lists it.
    fake_release(&project.cached(), "9.9.8", "cache");
    check(
        &["brand-new-command"],
        "unrecognized subcommand",
        &[],
        &["reports `quality 9.9.8`"],
    );

    // A wrapper that claims the pin but runs this binary is refused instead of looping.
    let real = project.cache_a_looping_wrapper();
    check(
        &["brand-new-command"],
        "unrecognized subcommand",
        &real,
        &["not handed over again"],
    );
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
    let real = project.cache_a_looping_wrapper();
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

    // Resolution settings are read only on a mismatch, parsed or not, and an unknown command
    // keeps the plain parse error without pin guidance.
    let unknown = [("QUALITY_PIN_RESOLUTION", OsStr::new("download"))];
    let output = project.run(&["ci", "history"], &unknown);
    assert!(output.status.success(), "{output:?}");
    let output = project.run(&["brand-new-command"], &unknown);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = stderr(&output);
    assert!(stderr.contains("unrecognized subcommand"), "{stderr}");
    assert!(!stderr.contains(".quality-version"), "{stderr}");
    assert!(!stderr.contains("QUALITY_PIN_RESOLUTION"), "{stderr}");
    assert!(!project.record.exists());
}
