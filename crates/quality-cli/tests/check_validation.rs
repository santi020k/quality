#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn project() -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    fs::write(
        directory.path().join("quality.yml"),
        serde_json::json!({
            "version": 1,
            "tasks": {
                "fixture": {"command": "sh", "args": ["-c", "exit 0"]},
                "other": {"command": "sh", "args": ["-c", "exit 0"]},
                "retired": {"command": "sh", "args": ["-c", "exit 1"], "enabled": false,
                    "reason": "replaced by fixture"}
            }
        })
        .to_string(),
    )
    .unwrap();
    directory
}

fn check(root: &Path, flags: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quality"))
        .env("QUALITY_AGENT", "0")
        .env("CI", "1")
        .arg("--root")
        .arg(root)
        .arg("check")
        .args(flags)
        .output()
        .unwrap()
}

fn json(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {output:?}"))
}

#[test]
fn a_full_check_reports_complete_validation_and_disabled_tasks() {
    let directory = project();
    let output = check(directory.path(), &["--format", "json"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let validation = &json(&output)["validation"];
    assert_eq!(validation["coverage"], "complete", "{validation}");
    assert_eq!(validation["complete"], true);
    assert!(validation.get("next_command").is_none());
    assert_eq!(
        validation["disabled"],
        serde_json::json!([{"id": "retired", "reason": "replaced by fixture"}])
    );
}

#[test]
fn a_narrowed_check_passes_but_is_not_complete() {
    let directory = project();
    let output = check(directory.path(), &["--format", "json", "--only", "fixture"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let report = json(&output);
    assert_eq!(report["ok"], true);
    assert_eq!(report["validation"]["coverage"], "narrowed");
    assert_eq!(report["validation"]["complete"], false);
    assert_eq!(report["validation"]["next_command"], "quality check");

    let agent = check(
        directory.path(),
        &["--format", "agent", "--only", "fixture"],
    );
    assert_eq!(agent.status.code(), Some(0), "{agent:?}");
    let text = String::from_utf8_lossy(&agent.stdout);
    assert!(text.contains("## Validation"), "{text}");
    assert!(text.contains("- Next: `quality check`"), "{text}");
    assert!(
        text.contains("- Disabled: `retired` (`replaced by fixture`)"),
        "{text}"
    );

    let pretty = check(
        directory.path(),
        &["--format", "pretty", "--exclude", "other"],
    );
    assert_eq!(pretty.status.code(), Some(0), "{pretty:?}");
    assert!(
        String::from_utf8_lossy(&pretty.stdout).contains("Coverage: partial (narrowed selection)"),
        "{pretty:?}"
    );
}

#[test]
fn format_and_fix_reports_carry_no_validation() {
    let directory = project();
    let output = Command::new(env!("CARGO_BIN_EXE_quality"))
        .env("QUALITY_AGENT", "0")
        .env("CI", "1")
        .arg("--root")
        .arg(directory.path())
        .args(["format", "--check", "--format", "json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(json(&output).get("validation").is_none(), "{output:?}");
}
