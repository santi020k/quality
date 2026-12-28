use std::fs;

#[cfg(unix)]
use crate::support::{git, initialize_git};
use crate::support::{isolated_command, quality};

#[test]
fn configuration_typos_are_rejected_with_a_suggestion() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\noutput: pretty\ntools:\n  swfitlint:\n    enabled: true\n",
    )
    .unwrap();

    let output = quality(temp.path(), &["doctor"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unknown tool `swfitlint`"));
    assert!(stderr.contains("Did you mean `swiftlint`?"));
}

#[test]
fn adapter_selection_typos_are_rejected_with_a_suggestion() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("App.swift"), "struct App {}\n").unwrap();

    let output = quality(temp.path(), &["check", "--only", "swfitlint"]);

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unknown adapter `swfitlint`"));
    assert!(stderr.contains("Did you mean `swiftlint`?"));
}

#[test]
fn custom_tools_cannot_shadow_builtins() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\noutput: pretty\ntools: {}\ncustom:\n  swiftlint:\n    command: custom-lint\n",
    )
    .unwrap();

    let output = quality(temp.path(), &["doctor"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("conflicts with a built-in"));
}

#[test]
fn task_presets_report_then_rewrite_exact_matches() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("quality.yml");
    let original = "# Policy\nversion: 1\ntasks:\n  pawl:\n    name: Shared policy\n    command: pnpm\n    args: [--silent, exec, pawl, check, --ci, --format, json]\n    parser: pawl-json\n  og:\n    uses: og-audit\n";
    fs::write(&path, original).unwrap();

    let report = quality(temp.path(), &["tasks", "presets", "--format", "json"]);
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&report.stdout).unwrap();
    assert_eq!(json["adopted"][0]["location"], "tasks.og");
    assert_eq!(json["adopted"][0]["preset"], "og-audit");
    assert_eq!(json["suggestions"][0]["location"], "tasks.pawl");
    assert_eq!(json["suggestions"][0]["preset"], "pawl");
    assert_eq!(json["suggestions"][0]["overrides"][0], "name");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        original,
        "a report writes nothing"
    );

    let write = quality(temp.path(), &["tasks", "presets", "--write"]);
    assert!(
        write.status.success(),
        "{}",
        String::from_utf8_lossy(&write.stderr)
    );
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("# Policy\n"), "{text}");
    assert!(text.contains("    uses: pawl\n"), "{text}");
    assert!(text.contains("    name: Shared policy\n"), "{text}");
    assert!(!text.contains("pawl-json"), "{text}");

    let again = quality(temp.path(), &["tasks", "presets", "--format", "json"]);
    let json: serde_json::Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(json["adopted"].as_array().map(Vec::len), Some(2));
    assert_eq!(json["suggestions"].as_array().map(Vec::len), Some(0));
}

#[cfg(unix)]
#[test]
fn task_presets_write_refuses_a_linked_configuration() {
    let temp = tempfile::tempdir().unwrap();
    let shared = tempfile::tempdir().unwrap();
    let target = shared.path().join("quality.yml");
    let original = "version: 1\ntasks:\n  pawl:\n    command: pnpm\n    args: [--silent, exec, pawl, check, --ci, --format, json]\n    parser: pawl-json\n";
    fs::write(&target, original).unwrap();
    let link = temp.path().join("quality.yml");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let report = quality(temp.path(), &["tasks", "presets", "--format", "json"]);
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stderr)
    );

    let write = quality(temp.path(), &["tasks", "presets", "--write"]);
    assert!(!write.status.success());
    assert!(
        String::from_utf8_lossy(&write.stderr).contains("refusing to replace linked quality.yml"),
        "{}",
        String::from_utf8_lossy(&write.stderr)
    );
    assert!(link.is_symlink());
    assert_eq!(fs::read_to_string(&target).unwrap(), original);
}

#[test]
fn unknown_presets_stop_the_configuration_from_loading() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\ntasks:\n  lint:\n    uses: frozen-lockfile\n",
    )
    .unwrap();

    let output = quality(temp.path(), &["doctor"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("`frozen-lockfile` is a hook step preset"),
        "{stderr}"
    );
}

#[test]
fn completions_are_generated_without_project_discovery() {
    let missing_root = "/definitely/not/a/quality/project";
    let output = isolated_command(env!("CARGO_BIN_EXE_quality"))
        .arg("--root")
        .arg(missing_root)
        .args(["completions", "fish"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("complete -c quality"));
}

#[test]
fn agent_instructions_are_generated_without_project_discovery() {
    let missing_root = "/definitely/not/a/quality/project";
    let output = isolated_command(env!("CARGO_BIN_EXE_quality"))
        .arg("--root")
        .arg(missing_root)
        .args(["instructions", "--format", "agents"])
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.starts_with("## Code quality\n"));
    assert!(stdout.contains("`quality check` before handoff"));
    assert!(stdout.contains("Do not bypass configured checks"));
    assert!(stdout.contains("\n## Pull requests\n"));
    assert!(stdout.contains("`quality impact plan --base origin/main`"));
    assert!(stdout.contains("`quality release status --since origin/main`"));
    for guidance in [
        "`quality --version`",
        "`.quality-version`",
        "`quality check --format agent`",
        "`quality <command> --help`",
        "`quality check --format json`",
        "`ok` field",
        "`quality check --dry-run`",
        "`quality migrate --write`",
        "\n## Permissions\n",
        "execute repository commands",
        "explicitly asks",
        "\n## CI and release readiness\n",
    ] {
        assert!(stdout.contains(guidance), "missing {guidance}");
    }
    // The managed AGENTS.md section must not contain markers of its own.
    assert!(!stdout.contains("<!--"));
}

#[cfg(unix)]
#[test]
fn adapter_selection_filters_all_operations_and_reports_scope() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("widget.acme"), "content\n").unwrap();
    for id in ["alpha", "beta"] {
        let command = temp.path().join(id);
        fs::write(&command, "#!/bin/sh\nprintf '%s' \"$*\"\n").unwrap();
        let mut permissions = fs::metadata(&command).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(command, permissions).unwrap();
    }
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\noutput: pretty\ntools: {}\ncustom:\n  alpha:\n    command: ./alpha\n    extensions: [acme]\n    check_args: [check]\n    format_check_args: [format-check]\n    format_args: [format]\n    fix_args: [fix]\n  beta:\n    command: ./beta\n    extensions: [acme]\n    check_args: [check]\n    format_check_args: [format-check]\n    format_args: [format]\n    fix_args: [fix]\n",
    )
    .unwrap();

    let checked = quality(
        temp.path(),
        &["check", "--only", "alpha,alpha", "--format", "json"],
    );
    assert!(checked.status.success());
    let report: serde_json::Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(report["results"].as_array().unwrap().len(), 1);
    assert_eq!(report["results"][0]["tool"], "alpha");
    assert_eq!(report["scope"]["only"], serde_json::json!(["alpha"]));

    let formatted = quality(
        temp.path(),
        &["format", "--exclude", "beta", "--format", "json"],
    );
    assert!(formatted.status.success());
    let report: serde_json::Value = serde_json::from_slice(&formatted.stdout).unwrap();
    assert_eq!(report["results"].as_array().unwrap().len(), 1);
    assert_eq!(report["results"][0]["tool"], "alpha");
    assert_eq!(report["scope"]["exclude"], serde_json::json!(["beta"]));
    assert!(
        report["results"][0]["command"]
            .as_str()
            .unwrap()
            .ends_with("format")
    );

    let fixed = quality(temp.path(), &["fix", "--only", "beta", "--format", "sarif"]);
    assert!(fixed.status.success());
    let sarif: serde_json::Value = serde_json::from_slice(&fixed.stdout).unwrap();
    assert_eq!(sarif["runs"].as_array().unwrap().len(), 1);
    assert_eq!(sarif["runs"][0]["tool"]["driver"]["name"], "beta");
    assert_eq!(
        sarif["runs"][0]["properties"]["qualityScope"]["only"],
        serde_json::json!(["beta"])
    );
}

#[cfg(unix)]
#[test]
fn external_adapter_supports_detection_changed_files_and_normalization() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    fs::write(temp.path().join("widget.acme"), "initial\n").unwrap();
    let fake = temp.path().join("acme-lint");
    fs::write(
        &fake,
        "#!/bin/sh\necho 'widget.acme:8:2: warning: Company rule failed (acme-rule)'\nexit 1\n",
    )
    .unwrap();
    let mut permissions = fs::metadata(&fake).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&fake, permissions).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\noutput: pretty\ntools: {}\ncustom:\n  acme-lint:\n    name: ACME Lint\n    command: ./acme-lint\n    extensions: [acme]\n    check_args: [scan]\n    parser: generic\n",
    )
    .unwrap();
    git(temp.path(), &["add", "."]);
    git(temp.path(), &["commit", "--quiet", "-m", "initial"]);
    fs::write(temp.path().join("widget.acme"), "changed\n").unwrap();

    let output = quality(temp.path(), &["check", "--changed", "--format", "json"]);
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["results"][0]["tool"], "acme-lint");
    assert_eq!(report["results"][0]["name"], "ACME Lint");
    assert!(
        report["results"][0]["command"]
            .as_str()
            .unwrap()
            .ends_with("scan widget.acme")
    );
    assert_eq!(report["results"][0]["diagnostics"][0]["rule"], "acme-rule");

    let doctor = quality(temp.path(), &["doctor"]);
    assert!(String::from_utf8_lossy(&doctor.stdout).contains("ACME Lint"));

    let format_check = quality(temp.path(), &["format", "--check", "--format", "json"]);
    assert!(format_check.status.success());
    let format_report: serde_json::Value = serde_json::from_slice(&format_check.stdout).unwrap();
    assert_eq!(format_report["results"].as_array().unwrap().len(), 0);
}

#[test]
fn quality_version_pin_is_enforced_before_project_commands() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join(".quality-version"), "99.0.0\n").unwrap();

    let mismatch = quality(temp.path(), &["ci", "history"]);
    assert_eq!(mismatch.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&mismatch.stderr);
    assert!(stderr.contains("requires quality 99.0.0"));
    assert!(stderr.contains("v99.0.0"));

    fs::write(
        temp.path().join(".quality-version"),
        format!("{}\n", env!("CARGO_PKG_VERSION")),
    )
    .unwrap();
    assert!(quality(temp.path(), &["ci", "history"]).status.success());
}
