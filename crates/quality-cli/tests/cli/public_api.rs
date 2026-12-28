use crate::support::quality;
use serde_json::Value;
use std::fs;

#[test]
fn explicit_pretty_preview_and_removed_formats() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("quality.yml"), "version: 1\n").unwrap();
    let default = quality(root, &["check", "--dry-run"]);
    let pretty = quality(root, &["check", "--dry-run", "--format", "pretty"]);
    assert!(pretty.status.success());
    assert_eq!(default.stdout, pretty.stdout);
    for args in [
        &["doctor", "--format", "sarif"][..],
        &["check", "--report", "old.sarif"],
        &["format", "--report", "old.sarif"],
        &["fix", "--report", "old.sarif"],
        &["ci", "local", "--report", "old.json"],
        &["migrate", "--dry-run", "--write"],
    ] {
        assert_eq!(quality(root, args).status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn json_inspection_and_import_preview_are_machine_readable() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("package.json"),
        r#"{"scripts":{"check":"tsc --noEmit && biome check ."},"packageManager":"pnpm@10.1.0"}"#,
    )
    .unwrap();
    for (args, field) in [
        (&["hooks", "status"][..], "hooks"),
        (&["preset", "list"], "profiles"),
        (&["preset", "show", "recommended"], "ecosystems"),
        (&["tasks", "import", "--dry-run"], "tasks"),
        (&["tasks", "presets"], "suggestions"),
    ] {
        let output = quality(root, &[args, &["--format", "json"]].concat());
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["schema_version"], 1);
        assert_eq!(report["ok"], true);
        assert!(!report[field].is_null(), "{report}");
    }
    assert!(!root.join("quality.yml").exists());
}

#[test]
fn migration_reports_legacy_cli_invocations_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("package.json");
    let text = r#"{"scripts":{"lint":"quality check --report lint.sarif","ci":"quality ci local --report=run.json"}}"#;
    fs::write(&file, text).unwrap();
    let output = quality(root, &["migrate", "--format", "json"]);
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["ok"], false);
    assert_eq!(report["dry_run"], true);
    for flag in ["--sarif", "--json"] {
        assert!(
            report["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["area"] == "cli" && f["fix"].as_str().unwrap().contains(flag))
        );
    }
    assert_eq!(fs::read_to_string(file).unwrap(), text);
}
