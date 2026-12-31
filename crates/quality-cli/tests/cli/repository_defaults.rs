//! Quality 6 defaults exercised against local repositories only.
use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use crate::support::{git, initialize_git, isolated_command, quality};

fn check(root: &Path, flags: &[&str], code: i32) -> Value {
    let output = isolated_command(env!("CARGO_BIN_EXE_quality"))
        .current_dir(root)
        .env_remove("CI")
        .args(["check", "--format", "json"])
        .args(flags)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    crate::support::assert_matches_published_schema(
        &report,
        include_str!("../../../../apps/site/public/quality-report.schema.json"),
    );
    report
}

#[test]
fn daily_check_validates_versions_and_never_runs_release_steps() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    initialize_git(root);
    fs::write(root.join("package.json"), r#"{"version":"1.0.0"}"#).unwrap();
    let other = root.join("other.json");
    fs::write(&other, r#"{"version":"0.9.0"}"#).unwrap();
    fs::write(
        root.join("quality.yml"),
        r#"version: 1
release:
  packages:
    app: {version: package.json, sync: [other.json], tag: 'v{version}', changelog: CHANGELOG.md}
  before_publish: [[never-publish]]
  after_version: [[never-run]]
"#,
    )
    .unwrap();
    let result = check(root, &[], 1);
    assert_eq!(result["results"][0]["tool"], "auto-release");
    assert_eq!(result["validation"]["complete"], false);
    assert_eq!(
        fs::read_to_string(&other).unwrap(),
        r#"{"version":"0.9.0"}"#
    );
    fs::write(&other, r#"{"version":"1.0.0"}"#).unwrap();
    assert_eq!(check(root, &[], 0)["validation"]["complete"], true);
    git(root, &["checkout", "-b", "release/v1.0.0"]);
    assert_eq!(check(root, &[], 1)["results"][0]["tool"], "auto-release");
    fs::write(root.join("CHANGELOG.md"), "## 1.0.0\n\nFirst release.\n").unwrap();
    assert_eq!(check(root, &[], 0)["validation"]["complete"], true);
}

#[test]
fn declared_stack_is_enforced_unless_explicitly_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let policy = "version: 1\nstack: {required: [pawl]}\n";
    fs::write(root.join("quality.yml"), policy).unwrap();
    let result = check(root, &[], 1);
    assert_eq!(result["results"][0]["tool"], "auto-stack");
    assert_eq!(check(root, &["--quick"], 0)["results"], json!([]));
    fs::write(
        root.join("quality.yml"),
        format!("{policy}tasks:\n  auto-stack: {{enabled: false, reason: Verified in CI.}}\n"),
    )
    .unwrap();
    let result = check(root, &[], 0);
    assert_eq!(result["validation"]["coverage"], "empty");
    assert_eq!(result["validation"]["disabled"][0]["id"], "auto-stack");
}

#[test]
fn daily_selection_forecasts_edits_without_running_ci_or_reporting_conditional_skips() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    initialize_git(root);
    fs::write(
        root.join("package.json"),
        r#"{"scripts":{"test:site":"node never-start.js"}}"#,
    )
    .unwrap();
    fs::write(
        root.join("quality.yml"),
        "version: 1\ntasks:\n  lint: [git, --version]\n  old: off\n",
    )
    .unwrap();
    fs::write(
        root.join("quality-impact.json"),
        json!({
            "schema_version": 1,
            "ignored_inputs": ["quality.yml"],
            "nodes": {
                "lint": {"command": "not-a-command", "inputs": ["code/"]},
                "test": {"command": "never-run", "depends_on": ["lint"]},
                "other": {"command": "never-run", "inputs": ["other/"]}
            }
        })
        .to_string(),
    )
    .unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "Initial policy"]);
    git(root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(
        root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    git(root, &["checkout", "-b", "feature"]);
    fs::create_dir(root.join("code")).unwrap();
    fs::write(root.join("code/edit.txt"), "").unwrap();
    fs::write(root.join("quality.yml"), "version: 1\ntasks:\n  lint: [git, --version]\n  old: {enabled: false, reason: Already retired.}\ntools:\n  eslint: {enabled: false, reason: Covered by Pawl.}\n").unwrap();
    let daily = check(root, &[], 0);
    let validation = &daily["validation"];
    assert_eq!(validation["coverage"], "complete", "{daily}");
    assert_eq!(
        validation["impact"],
        json!({"full":false,"selected":["lint","test"]})
    );
    assert_eq!(
        validation["disabled"],
        json!([
            {"id":"old","reason":"Already retired.","newly_disabled":false},
            {"id":"tools.eslint","reason":"Covered by Pawl.","newly_disabled":true}
        ])
    );
    assert_eq!(
        check(root, &["--changed"], 0)["validation"]["coverage"],
        "narrowed"
    );
    let quick = check(root, &["--quick"], 0);
    assert!(quick["validation"].get("impact").is_none());
    assert_eq!(quick["validation"]["next_command"], "quality check");
    fs::write(root.join("unclassified"), "").unwrap();
    assert_eq!(check(root, &[], 0)["validation"]["impact"]["full"], true);
}

#[test]
fn migration_previews_commands_without_running_them() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("package.json"),
        r#"{"scripts":{"test":"node never-run.js"}}"#,
    )
    .unwrap();
    fs::write(root.join("quality.yml"), "version: 1\n").unwrap();
    let output = quality(root, &["migrate", "--format", "json"]);
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("npm run test"));
    assert_eq!(
        fs::read_to_string(root.join("quality.yml")).unwrap(),
        "version: 1\n"
    );
}

#[test]
fn newly_disabled_uses_the_checked_in_preset_at_the_base() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    initialize_git(root);
    fs::write(
        root.join("quality.yml"),
        "version: 1\nextends: team.yml\ntasks:\n  lint: [git, --version]\n",
    )
    .unwrap();
    fs::write(root.join("team.yml"), "tasks:\n  old: off\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "Initial preset"]);
    fs::write(root.join("team.yml"), "tasks:\n  old: {enabled: false, reason: Already retired.}\n  new: {enabled: false, reason: Replaced by lint.}\n").unwrap();
    let result = check(root, &[], 0);
    assert_eq!(
        result["validation"]["disabled"],
        json!([
            {"id":"new","reason":"Replaced by lint.","newly_disabled":true},
            {"id":"old","reason":"Already retired.","newly_disabled":false}
        ])
    );
}
