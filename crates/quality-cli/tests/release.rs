use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

const CONFIG: &str = r#"version: 1
release:
  version:
    file: app/package.json
  sync:
    - file: package.json
    - file: Cargo.toml
      pattern: '^version = "([^"]+)"$'
  changelog: CHANGELOG.md
  require_consumed_changesets: true
"#;
const ROOT_MANIFEST: &str = "{\n    \"version\": \"1.0.0\",\n    \"name\": \"root\"\n}\n";
const CARGO_MANIFEST: &str = "[package]\nversion = \"1.0.0\"\nrust-version = \"1.85\"\n";

fn release(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quality"))
        .env("QUALITY_AGENT", "0")
        .arg("--root")
        .arg(root)
        .arg("release")
        .args(args)
        .output()
        .unwrap()
}

fn fixture() -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    for directory in ["app", ".changeset"] {
        fs::create_dir(root.join(directory)).unwrap();
    }
    for (path, contents) in [
        ("quality.yml", CONFIG),
        ("app/package.json", "{\"version\":\"1.1.0\"}\n"),
        ("package.json", ROOT_MANIFEST),
        ("Cargo.toml", CARGO_MANIFEST),
        (
            "CHANGELOG.md",
            "# Changelog\n\n## 1.1.0 - 2026-12-16\n\n- New\n\n## 1.0.0\n\n- Old\n",
        ),
        (".changeset/README.md", "# Changesets\n"),
    ] {
        fs::write(root.join(path), contents).unwrap();
    }
    directory
}

fn report(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {output:?}"))
}

fn rules(report: &Value) -> Vec<&str> {
    report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|finding| finding["rule"].as_str().unwrap())
        .collect()
}

#[test]
fn sync_prepares_a_release_that_check_accepts() {
    let directory = fixture();
    let root = directory.path();

    let before = release(root, &["check", "--format", "json"]);
    assert_eq!(before.status.code(), Some(1));
    assert_eq!(
        rules(&report(&before)),
        ["version-mismatch", "version-mismatch"]
    );

    let preview = release(root, &["sync", "--dry-run"]);
    assert!(preview.status.success());
    assert!(String::from_utf8_lossy(&preview.stdout).contains("Would update package.json"));
    assert_eq!(
        fs::read_to_string(root.join("package.json")).unwrap(),
        ROOT_MANIFEST
    );

    assert!(release(root, &["sync"]).status.success());
    assert_eq!(
        fs::read_to_string(root.join("package.json")).unwrap(),
        ROOT_MANIFEST.replace("1.0.0", "1.1.0")
    );
    assert_eq!(
        fs::read_to_string(root.join("Cargo.toml")).unwrap(),
        CARGO_MANIFEST.replace("1.0.0", "1.1.0")
    );
    let repeated = release(root, &["sync"]);
    assert!(String::from_utf8_lossy(&repeated.stdout).contains("already uses 1.1.0"));

    let after = release(root, &["check", "--tag", "v1.1.0", "--format", "json"]);
    assert!(after.status.success(), "{after:?}");
    let after = report(&after);
    assert_eq!(after["tag"], "v1.1.0");
    assert_eq!(after["passed"], true);
    assert_eq!(after["prerelease"], false);
}

#[test]
fn check_reports_every_problem_together() {
    let directory = fixture();
    let root = directory.path();
    fs::write(root.join("app/package.json"), "{\"version\":\"1.2\"}").unwrap();
    fs::write(root.join(".changeset/new-thing.md"), "---\n---\n").unwrap();

    let output = release(root, &["check", "--tag", "v1.1.0", "--format", "json"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        rules(&report(&output)),
        [
            "invalid-version",
            "tag-mismatch",
            "version-mismatch",
            "version-mismatch",
            "missing-notes",
            "pending-changeset"
        ]
    );
    assert_eq!(release(root, &["sync"]).status.code(), Some(2));
}

#[test]
fn prerelease_mode_ignores_consumed_changesets() {
    let directory = fixture();
    let root = directory.path();
    assert!(release(root, &["sync"]).status.success());
    fs::write(root.join(".changeset/used.md"), "---\n---\n").unwrap();
    fs::write(
        root.join(".changeset/pre.json"),
        r#"{"mode":"pre","tag":"beta","changesets":["used"]}"#,
    )
    .unwrap();
    assert!(release(root, &["check"]).status.success());

    fs::write(
        root.join(".changeset/pre.json"),
        r#"{"mode":"exit","tag":"beta","changesets":["used"]}"#,
    )
    .unwrap();
    assert_eq!(release(root, &["check"]).status.code(), Some(1));
}

#[test]
fn an_invalid_entry_leaves_every_file_untouched() {
    let directory = fixture();
    let root = directory.path();
    fs::write(root.join("Cargo.toml"), "[package]\n").unwrap();

    let output = release(root, &["sync"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("matched 0 times"));
    assert_eq!(
        fs::read_to_string(root.join("package.json")).unwrap(),
        ROOT_MANIFEST
    );
}

#[test]
fn notes_print_or_write_one_section() {
    let directory = fixture();
    let root = directory.path();
    assert_eq!(release(root, &["notes"]).stdout, b"- New\n");
    let written = release(root, &["notes", "--output", "notes.md"]);
    assert!(written.status.success());
    assert!(written.stdout.is_empty());
    assert_eq!(fs::read(root.join("notes.md")).unwrap(), b"- New\n");

    fs::write(root.join("CHANGELOG.md"), "# Changelog\n\n## 1.1.0\n").unwrap();
    let empty = release(root, &["notes"]);
    assert_eq!(empty.status.code(), Some(2));
    assert!(empty.stdout.is_empty());
}

#[test]
fn commands_explain_a_missing_release_section() {
    let directory = tempfile::tempdir().unwrap();
    let output = release(directory.path(), &["check"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("add a `release` section"));
}

#[cfg(unix)]
#[test]
fn links_cannot_leave_the_repository() {
    let directory = fixture();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("package.json");
    fs::write(&target, ROOT_MANIFEST).unwrap();
    fs::remove_file(directory.path().join("package.json")).unwrap();
    std::os::unix::fs::symlink(&target, directory.path().join("package.json")).unwrap();

    let output = release(directory.path(), &["sync"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("outside the repository"));
    assert_eq!(fs::read_to_string(target).unwrap(), ROOT_MANIFEST);
}
