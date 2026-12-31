use std::fs;

use crate::support::quality;

#[cfg(unix)]
#[test]
fn baseline_hides_existing_findings_but_not_new_ones() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("App.swift"), "struct App {}\n").unwrap();
    let fake = temp.path().join("fake-swiftlint");
    fs::write(
        &fake,
        "#!/bin/sh\necho 'App.swift:4:2: warning: Existing problem (example_rule)'\nexit 1\n",
    )
    .unwrap();
    let mut permissions = fs::metadata(&fake).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&fake, permissions).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        format!(
            "version: 1\noutput: pretty\ntools:\n  swiftlint:\n    enabled: true\n    command: {}\n  swiftformat:\n    enabled: false\n    reason: The fixture checks SwiftLint only.\n",
            fake.display()
        ),
    )
    .unwrap();

    let created = quality(temp.path(), &["baseline", "create"]);
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let written = fs::read_to_string(temp.path().join(".quality-baseline.json")).unwrap();
    assert!(written.ends_with("}\n"), "{written:?}");

    let existing = quality(temp.path(), &["check"]);
    assert!(existing.status.success());
    assert!(String::from_utf8_lossy(&existing.stdout).contains("1 existing finding hidden"));

    fs::write(
        &fake,
        "#!/bin/sh\necho 'App.swift:40:2: warning: New problem (example_rule)'\nexit 1\n",
    )
    .unwrap();
    let new_finding = quality(temp.path(), &["check"]);
    assert_eq!(new_finding.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&new_finding.stdout).contains("New problem"));
}

#[test]
fn baseline_refuses_to_hide_a_missing_required_tool() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("App.swift"), "struct App {}\n").unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\noutput: pretty\ntools:\n  swiftlint:\n    enabled: true\n    command: definitely-not-a-real-tool\n  swiftformat:\n    enabled: false\n    reason: The fixture checks SwiftLint only.\n",
    )
    .unwrap();

    let output = quality(temp.path(), &["baseline", "create"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot create a safe baseline"));
    assert!(!temp.path().join(".quality-baseline.json").exists());
}

#[cfg(unix)]
#[test]
fn existing_baseline_does_not_hide_a_later_analyzer_crash() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let analyzer = temp.path().join("analyzer");
    fs::write(
        &analyzer,
        "#!/bin/sh\nprintf 'App.swift:1:1: warning: Existing problem (example_rule)\\n'\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&analyzer, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\ntasks:\n  analyzer:\n    command: ./analyzer\n    enabled: true\n    args: []\n    file_mode: append\n    parser: generic\n",
    )
    .unwrap();

    let created = quality(temp.path(), &["baseline", "create"]);
    assert!(created.status.success());
    assert!(quality(temp.path(), &["check"]).status.success());

    fs::write(
        &analyzer,
        "#!/bin/sh\nprintf 'App.swift:1:1: warning: Existing problem (example_rule)\\n'\nprintf 'fatal: analyzer crashed\\n'\nexit 2\n",
    )
    .unwrap();
    let output = quality(temp.path(), &["check", "--format", "json"]);
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["suppressed"], 0);
    assert_eq!(report["results"][0]["status"], "failed");
    assert_eq!(
        report["results"][0]["diagnostics"][0]["message"],
        "Existing problem"
    );
    assert!(
        report["results"][0]["output"]
            .as_str()
            .unwrap()
            .contains("fatal: analyzer crashed")
    );

    let errors_only = quality(
        temp.path(),
        &["check", "--format", "json", "--fail-level", "error"],
    );
    assert_eq!(errors_only.status.code(), Some(1));
}
