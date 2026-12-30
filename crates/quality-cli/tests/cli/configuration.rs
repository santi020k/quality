use std::fs;

#[cfg(unix)]
use crate::support::{git, initialize_git};
use crate::support::{isolated_command, quality, quality_6};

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
    // Quality 6 refuses the whole section before it compares IDs.
    let expected = if quality_6() {
        "removed in Quality 6"
    } else {
        "conflicts with a built-in"
    };
    assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
}

#[test]
fn quality_5_warns_about_custom_and_way_aliases_on_stderr_only() {
    if quality_6() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("quality.yml");
    for (text, warning) in [
        (
            "version: 1\ncustom:\n  acme-lint:\n    command: ./acme-lint\n",
            "`custom` (acme-lint) is deprecated",
        ),
        (
            "version: 1\nextends: santi020k\n",
            "`extends: santi020k` is deprecated",
        ),
    ] {
        fs::write(&path, text).unwrap();
        let output = isolated_command(env!("CARGO_BIN_EXE_quality"))
            .arg("--root")
            .arg(temp.path())
            .args(["config", "show", "--format", "json"])
            .env_remove("QUALITY_PREVIEW_V6")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(warning), "{stderr}");
        assert!(stderr.contains("quality migrate --write"), "{stderr}");
        // Shown once, and never mixed into the JSON report.
        assert_eq!(stderr.matches(warning).count(), 1, "{stderr}");
        let _: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    }
}

#[test]
fn quality_6_preview_refuses_custom_and_way_aliases_with_guidance() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("quality.yml");
    // A look-alike repository preset that the alias must not fall back to.
    fs::create_dir(temp.path().join("quality-presets")).unwrap();
    fs::write(
        temp.path().join("quality-presets/santi020k.yml"),
        "version: 1\n",
    )
    .unwrap();
    for (text, expected) in [
        (
            "version: 1\ncustom:\n  acme-lint:\n    command: ./acme-lint\n",
            "`custom` (acme-lint) was removed in Quality 6",
        ),
        (
            "version: 1\nextends: santi020k\n",
            "Write `extends: \"@santi020k/way@1\"`",
        ),
        (
            "version: 1\nextends: 'npm:@santi020k/way'\n",
            "removed alias of the bundled Way v1 policy",
        ),
    ] {
        fs::write(&path, text).unwrap();
        let output = isolated_command(env!("CARGO_BIN_EXE_quality"))
            .arg("--root")
            .arg(temp.path())
            .args(["config", "show"])
            .env("QUALITY_PREVIEW_V6", "1")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(expected), "{stderr}");
        assert!(stderr.contains("quality migrate --write"), "{stderr}");
    }
    // The canonical names keep loading the bundled policy.
    for name in ["@santi020k/way", "@santi020k/way@1"] {
        fs::write(&path, format!("version: 1\nextends: '{name}'\n")).unwrap();
        let output = isolated_command(env!("CARGO_BIN_EXE_quality"))
            .arg("--root")
            .arg(temp.path())
            .args(["config", "show"])
            .env("QUALITY_PREVIEW_V6", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
}

#[test]
fn migrate_writes_the_canonical_way_pin_and_tasks_under_both_modes() {
    for preview in [false, true] {
        if !preview && quality_6() {
            continue;
        }
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("quality.yml");
        let original = "version: 1\n# Shared policy\nextends: santi020k\n# Company analyzers\ncustom:\n  acme-lint:\n    command: ./acme-lint\n    extensions: [acme]\n    check_args: [scan]\n";
        fs::write(&path, original).unwrap();
        let run = |args: &[&str]| {
            let mut command = isolated_command(env!("CARGO_BIN_EXE_quality"));
            command.arg("--root").arg(temp.path()).args(args);
            if preview {
                command.env("QUALITY_PREVIEW_V6", "1");
            } else {
                command.env_remove("QUALITY_PREVIEW_V6");
            }
            command.output().unwrap()
        };
        let audit = run(&["migrate", "--format", "json"]);
        let report: serde_json::Value = serde_json::from_slice(&audit.stdout).unwrap();
        assert_eq!(report["target_major"], if preview { 6 } else { 5 });
        let status = |area: &str| {
            report["findings"]
                .as_array()
                .unwrap()
                .iter()
                .find(|finding| finding["area"] == area)
                .map(|finding| finding["status"].clone())
        };
        let expected = if preview { "action" } else { "review" };
        assert_eq!(status("custom"), Some(expected.into()), "{report}");
        assert_eq!(status("extends"), Some(expected.into()), "{report}");
        assert_eq!(status("severity").is_some(), !preview, "{report}");
        assert_eq!(fs::read_to_string(&path).unwrap(), original);

        let written = run(&["migrate", "--write", "--format", "json"]);
        let report: serde_json::Value = serde_json::from_slice(&written.stdout).unwrap();
        assert_eq!(report["written"].as_array().unwrap().len(), 2, "{report}");
        let migrated = fs::read_to_string(&path).unwrap();
        assert_eq!(
            migrated,
            "version: 1\n# Shared policy\nextends: \"@santi020k/way@1\"\n# Company analyzers\ntasks:\n  acme-lint:\n    file_mode: append\n    command: ./acme-lint\n    extensions: [acme]\n    args: [scan]\n"
        );
        let shown = run(&["config", "show", "--format", "json"]);
        assert!(shown.status.success(), "{shown:?}");
        assert!(
            !String::from_utf8_lossy(&shown.stderr).contains("Quality 6 rejects it"),
            "{shown:?}"
        );
        let again = run(&["migrate", "--write", "--format", "json"]);
        let report: serde_json::Value = serde_json::from_slice(&again.stdout).unwrap();
        assert!(report["written"].as_array().unwrap().is_empty());
        assert_eq!(fs::read_to_string(&path).unwrap(), migrated);
    }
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
        "version: 1\noutput: pretty\ntools: {}\ntasks:\n  alpha:\n    command: ./alpha\n    extensions: [acme]\n    file_mode: append\n    args: [check]\n    format_check_args: [format-check]\n    format_args: [format]\n    fix_args: [fix]\n  beta:\n    command: ./beta\n    extensions: [acme]\n    file_mode: append\n    args: [check]\n    format_check_args: [format-check]\n    format_args: [format]\n    fix_args: [fix]\n",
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
        "version: 1\noutput: pretty\ntools: {}\ntasks:\n  acme-lint:\n    name: ACME Lint\n    command: ./acme-lint\n    extensions: [acme]\n    file_mode: append\n    args: [scan]\n    parser: generic\n",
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

#[test]
fn shared_preset_preview_preserves_effective_policy_and_hook_order() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("quality-presets")).unwrap();
    fs::write(root.join("quality-presets/team.yml"), "version: 1\ntools:\n  actionlint: {enabled: true, required: true}\nhooks:\n  pre-pull:\n    steps:\n      - command: git\n        args: [diff, --check, HEAD, --]\n").unwrap();
    let original = "version: 1\ntools:\n  actionlint: {enabled: true, required: false}\nhooks:\n  pre-pull:\n    steps:\n      - command: git\n        args: [status]\n      - command: git\n        args: [diff, --check, HEAD, --]\n";
    let path = root.join("quality.yml");
    fs::write(&path, original).unwrap();
    let show = || {
        let output = quality(root, &["config", "show"]);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let before = show();
    let result = quality(root, &["config", "simplify", "--extends", "team"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert!(String::from_utf8_lossy(&result.stdout).contains("extends: team"));
    fs::write(&path, result.stdout).unwrap();
    assert_eq!(before, show());
    let incompatible = "version: 1\n";
    fs::write(&path, incompatible).unwrap();
    assert!(
        !quality(root, &["config", "simplify", "--extends", "team"])
            .status
            .success()
    );
    assert_eq!(fs::read_to_string(path).unwrap(), incompatible);
}

#[test]
fn shared_preset_rejects_missing_remote_nested_and_escaping_sources() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    fs::create_dir(&root).unwrap();
    fs::write(temp.path().join("outside.yml"), "version: 1\n").unwrap();
    fs::write(root.join("nested.yml"), "extends: ./base.yml\n").unwrap();
    fs::write(root.join("base.yml"), "version: 1\n").unwrap();
    for source in [
        "missing",
        "../outside.yml",
        "https://example.com/base.yml",
        "./nested.yml",
    ] {
        fs::write(
            root.join("quality.yml"),
            format!("version: 1\nextends: {source}\n"),
        )
        .unwrap();
        assert!(
            !quality(&root, &["config", "show"]).status.success(),
            "{source}"
        );
    }
}

#[cfg(unix)]
#[test]
fn editing_a_local_preset_rechecks_filtered_tasks() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    initialize_git(root);
    fs::write(
        root.join("quality.yml"),
        "version: 1\nextends: ./team.yml\n",
    )
    .unwrap();
    let preset = root.join("team.yml");
    let policy = "version: 1\ntasks:\n  example:\n    command: sh\n    args: [-c, 'exit 0']\n    inputs: ['src/**']\n";
    fs::write(&preset, policy).unwrap();
    git(root, &["add", "quality.yml", "team.yml"]);
    git(root, &["commit", "--quiet", "-m", "initial"]);
    let check = || quality(root, &["check", "--only", "example", "--changed"]);
    assert!(check().status.success());
    fs::write(preset, policy.replace("exit 0", "exit 1")).unwrap();
    assert_eq!(check().status.code(), Some(1));
}

#[cfg(unix)]
#[test]
fn installed_presets_recheck_filtered_tasks_when_the_lockfile_changes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    initialize_git(root);
    fs::write(root.join("quality.yml"), "version: 1\nextends: npm:team\n").unwrap();
    let package = root.join("node_modules/team");
    fs::create_dir_all(&package).unwrap();
    fs::write(package.join("quality.yml"), "version: 1\ntasks:\n  example:\n    command: sh\n    args: [-c, 'exit 1']\n    extensions: [ts]\n").unwrap();
    fs::write(root.join(".gitignore"), "node_modules/\n").unwrap();
    git(root, &["add", "quality.yml", ".gitignore"]);
    git(root, &["commit", "--quiet", "-m", "initial"]);
    fs::write(root.join("pnpm-lock.yaml"), "lockfileVersion: '9.0'\n").unwrap();
    let check = quality(root, &["check", "--only", "example", "--changed"]);
    assert_eq!(check.status.code(), Some(1), "{check:?}");
}

#[test]
fn installed_presets_merge_offline_and_report_the_exact_source() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let path = root.join("quality.yml");
    for (reference, requested) in [
        ("npm:team-policy", "npm:team-policy"),
        ("@team/quality-preset", "npm:@team/quality-preset"),
        ("npm:@team/quality-preset", "@team/quality-preset"),
    ] {
        let name = reference.strip_prefix("npm:").unwrap_or(reference);
        let package = root.join("node_modules").join(name);
        fs::create_dir_all(&package).unwrap();
        fs::write(
            package.join("quality.yml"),
            "version: 1\ntools:\n  eslint: {enabled: true, required: true}\n",
        )
        .unwrap();
        fs::write(
            &path,
            format!("version: 1\nextends: '{reference}'\ntools:\n  eslint: {{required: false}}\n"),
        )
        .unwrap();
        let result = quality(root, &["config", "show", "--format", "json"]);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let shown: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(shown["extends"]["preset"], reference);
        assert_eq!(
            shown["extends"]["source"],
            package
                .join("quality.yml")
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
        );
        assert_eq!(shown["config"]["tools"]["eslint"]["enabled"], true);
        assert_eq!(shown["config"]["tools"]["eslint"]["required"], false);
        let preview = quality(root, &["config", "simplify", "--extends", requested]);
        assert!(
            preview.status.success(),
            "{}",
            String::from_utf8_lossy(&preview.stderr)
        );
        let policy: yaml_serde::Value = yaml_serde::from_slice(&preview.stdout).unwrap();
        assert_eq!(policy["extends"], requested);
    }
}

#[test]
fn versioned_way_snapshot_is_offline_and_keeps_the_profile_optional() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("quality.yml");
    let shadow = temp.path().join("node_modules/@santi020k/way");
    fs::create_dir_all(&shadow).unwrap();
    fs::write(shadow.join("quality.yml"), "version: 999").unwrap();
    let mut previous = None;
    for name in [
        "santi020k",
        "santi020k@1",
        "@santi020k/way",
        "@santi020k/way@1",
        "npm:@santi020k/way",
    ] {
        fs::write(&path, format!("version: 1\nextends: '{name}'\n")).unwrap();
        let result = quality(temp.path(), &["config", "show"]);
        // Quality 6 refuses the old aliases instead of reading the shadowing package.
        if quality_6() && !name.starts_with('@') {
            assert_eq!(result.status.code(), Some(2), "{name}");
            assert!(String::from_utf8_lossy(&result.stderr).contains("@santi020k/way@1"));
            continue;
        }
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let value: yaml_serde::Value = yaml_serde::from_slice(&result.stdout).unwrap();
        assert_eq!(value["stack"]["required"].as_sequence().unwrap().len(), 7);
        assert!(value["profile"].is_null());
        assert_eq!(value["tasks"]["pawl"]["command"], "pnpm");
        assert_eq!(value["hooks"]["pre-pull"]["steps"][0]["command"], "git");
        if let Some(before) = previous.replace(value.clone()) {
            assert_eq!(before, value);
        }
    }
}

#[test]
fn simplify_can_preview_the_scoped_name_for_the_same_way_policy() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("quality.yml");
    let original = "version: 1\nextends: santi020k@1\n";
    fs::write(&path, original).unwrap();
    let result = quality(
        temp.path(),
        &["config", "simplify", "--extends", "@santi020k/way"],
    );
    if quality_6() {
        // Quality 6 refuses the alias; `quality migrate --write` replaces it.
        assert_eq!(result.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&result.stderr).contains("quality migrate --write"));
        assert_eq!(fs::read_to_string(path).unwrap(), original);
        return;
    }
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let preview: yaml_serde::Value = yaml_serde::from_slice(&result.stdout).unwrap();
    assert_eq!(preview["extends"], "@santi020k/way");
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}

#[test]
fn simplify_without_a_base_keeps_quoted_keys_and_inline_lists() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("quality.yml");
    let task =
        "tasks:\n  \"example\":\n    command: git\n    args: [diff, --check] # local policy\n";
    fs::write(&path, format!("version: 1\noutput: pretty\n{task}")).unwrap();
    let preview = quality(temp.path(), &["config", "simplify"]);
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    assert_eq!(
        String::from_utf8(preview.stdout).unwrap(),
        format!("version: 1\n{task}")
    );
}

#[test]
fn compact_workflow_round_trip_preserves_gates_and_literal_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join("quality.yml");
    let original = r#"# Team checks
version: 1
tools:
  actionlint: {enabled: true, required: true}
tasks:
  verify:
    command: pnpm
    args: [run, verify, '--', 'a,b', 'x:y', 'true', '1', '', '$HOME']
    required: true
    parser: generic
  skip: {enabled: false}
  build:
    command: pnpm
    args: [run, build]
    depends_on: [verify]
    required: false
hooks:
  pre-push:
    steps:
      - command: pnpm
        args: [run, verify]
        env: {CI: 'true'}
      - run: [make, verify, --, 'one long argument that keeps this step on multiple lines in the compact preview without losing any spaces']
release:
  repository: example/project
  packages:
    web:
      version: {file: package.json}
      changelog: CHANGELOG.md
      tag: "v{version}"
      title: "App {version}"
      major_tag: true
      sync:
        - apps/web/package.json
        - packages/lib/package.json
        - {file: app.json, pointer: /expo/version}
        - {file: a/Cargo.toml, pattern: '^version = "{version}"$'}
        - {file: b/Cargo.toml, pattern: '^version = "{version}"$'}
  before_publish: []
  after_version:
    - command: pnpm
      args: [install, --lockfile-only]
deploy:
  targets:
    docs:
      inputs: [docs]
      steps:
        - command: make
          args: [publish]
    web:
      inputs: [apps/web]
      revision_file: apps/web/dist/release.json
      steps:
        - name: Deploy to Cloudflare Workers
          command: wrangler
          args: [deploy]
          working_directory: apps/web
      check:
        urls: [https://example.com/, https://example.com/docs/]
        revision_url: https://example.com/release.json
"#;
    fs::write(&path, original).unwrap();
    let run = |args: &[&str]| {
        let result = quality(root, args);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap()
    };
    let show = || run(&["config", "show", "--format", "json"]);
    let preview = || run(&["config", "simplify", "--compact"]);
    let before = show();
    let short = preview();
    for snippet in [
        "actionlint: required",
        "verify: [pnpm, run, verify",
        "skip: off",
        "- [make, publish]",
        "- [pnpm, install, --lockfile-only]",
        "- run:\n        - make",
        "run: [pnpm",
        "worker: apps/web",
        "revision_url: https://example.com/release.json",
        "check: [/, /docs/]",
        "major: true",
        "files: [apps/web/package.json, packages/lib/package.json]",
        "cargo_version: [a/Cargo.toml, b/Cargo.toml]",
        "version: package.json",
        "required: false",
        "before_publish: []",
    ] {
        assert!(short.contains(snippet), "{snippet} missing from {short}");
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    fs::write(path, &short).unwrap();
    assert_eq!(show(), before);
    assert_eq!(preview(), short);
}

#[test]
fn compact_wraps_long_path_lists_in_order_and_keeps_unbreakable_lists_as_blocks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join("quality.yml");
    let paths = (1..=14)
        .map(|n| format!("      - packages/library-{n:02}/src/**"))
        .collect::<Vec<_>>()
        .join("\n");
    let long = format!("apps/{}/dist/**", "generated-".repeat(10));
    let original = format!(
        r#"version: 1
tasks:
  verify:
    command: make
    args:
      - verify
      - 'true'
      - '1'
      - ''
      - 'a,b'
      - '#comment'
      - 'key:'
      - '$HOME'
    inputs:
      - src/z/**
      - src/a/**
      - docs/**/*.md
      - scripts/**/*.mjs
      - package.json
      - pnpm-lock.yaml
      - tsconfig.json
release:
  repository: example/project
  packages:
    web:
      version: {{file: package.json}}
      paths:
{paths}
deploy:
  shared: [turbo.json, pnpm-workspace.yaml]
  ignore:
    - '**/*.md'
    - '**/*.test.ts'
    - '**/*.spec.ts'
    - '**/__snapshots__/**'
    - '**/fixtures/**'
    - docs/**
    - .github/**
    - .changeset/**
  targets:
    web:
      inputs:
        - apps/web/**
        - {long}
      steps:
        - command: make
          args: [publish]
"#
    );
    fs::write(&path, &original).unwrap();
    let run = |args: &[&str]| {
        let result = quality(root, args);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap()
    };
    let show = || run(&["config", "show", "--format", "json"]);
    let preview = || run(&["config", "simplify", "--compact"]);
    let before = show();
    let short = preview();
    // Layout: long flow lists wrap onto indented continuation lines, and a list with an
    // entry that cannot fit stays a block list.
    for snippet in [
        "paths: [packages/library-01/src/**, packages/library-02/src/**,",
        "\n        packages/library-",
        "library-14/src/**]",
        "ignore: ['**/*.md',",
        "shared: [turbo.json, pnpm-workspace.yaml]",
        "inputs:\n        - apps/web/**\n        - apps/generated-",
    ] {
        assert!(short.contains(snippet), "{snippet:?} missing from {short}");
    }
    // Quoting and order: compare with whitespace collapsed so the assertion does not depend
    // on where a flow list wraps.
    let flat = short.split_whitespace().collect::<Vec<_>>().join(" ");
    for snippet in [
        "verify, 'true', '1', '', \"a,b\", \"#comment\", \"key:\"",
        "src/z/**, src/a/**",
    ] {
        assert!(flat.contains(snippet), "{snippet:?} missing from {short}");
    }
    // Only the entry that cannot fit may exceed the width.
    let wide = short
        .lines()
        .filter(|line| line.len() > 104)
        .collect::<Vec<_>>();
    assert!(
        wide.iter().all(|line| line.contains(&long)),
        "{wide:?} are too wide in {short}"
    );
    assert!(
        short.lines().count() + 15 < original.lines().count(),
        "{short}"
    );
    fs::write(&path, &short).unwrap();
    assert_eq!(show(), before);
    assert_eq!(preview(), short);
}

#[test]
fn compact_commands_replace_inherited_arguments_even_when_empty() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("base.yml"),
        "tasks:\n  lint:\n    run: [pnpm, run, lint]\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("quality.yml"),
        "extends: ./base.yml\ntasks:\n  lint: [make]\n",
    )
    .unwrap();
    let result = quality(dir.path(), &["config", "show", "--format", "json"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    let lint = &value["config"]["tasks"]["lint"];
    assert_eq!(lint["command"], "make");
    assert!(!lint.to_string().contains("pnpm"));
    assert!(lint["args"].is_null() || lint["args"] == serde_json::json!([]));
}

#[test]
fn grouped_release_and_deploy_paths_keep_order_and_sync_rules() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("quality.yml");
    let original = r#"version: 1
release:
  packages:
    app:
      version: package.json
      paths: [src, [a, b], [c, d], assets]
      sync:
        - {file: a.md, pattern: 'v{version}', every: true}
        - {file: b.md, replace_all: 'v{version}'}
        - {file: c.md, pattern: 'v{version}'}
deploy:
  shared: [[theme, fonts], icons]
  ignore: [docs, ['**/*.test.ts', '**/*.spec.ts']]
  targets:
    app:
      inputs: [[src, assets], public]
      steps: [[make, publish]]
"#;
    fs::write(&path, original).unwrap();
    let run = |args: &[&str]| {
        let result = quality(dir.path(), args);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap()
    };
    let show = || run(&["config", "show", "--format", "json"]);
    let preview = || run(&["config", "simplify", "--compact"]);
    let before = show();
    let policy: serde_json::Value = serde_json::from_str(&before).unwrap();
    let release = &policy["config"]["release"]["packages"]["app"];
    assert_eq!(
        release["paths"],
        serde_json::json!(["src", "a", "b", "c", "d", "assets"])
    );
    let deploy = &policy["config"]["deploy"];
    assert_eq!(
        deploy["shared"],
        serde_json::json!(["theme", "fonts", "icons"])
    );
    assert_eq!(
        deploy["ignore"],
        serde_json::json!(["docs", "**/*.test.ts", "**/*.spec.ts"])
    );
    assert_eq!(
        deploy["targets"]["app"]["inputs"],
        serde_json::json!(["src", "assets", "public"])
    );
    let short = preview();
    assert!(
        short.contains("replace_all:") && short.contains("files: [a.md, b.md]"),
        "{short}"
    );
    assert!(
        short.contains("pattern:") && short.contains("file: c.md"),
        "{short}"
    );
    fs::write(path, &short).unwrap();
    assert_eq!(show(), before);
    assert_eq!(preview(), short);
}

#[test]
fn refused_migration_preserves_the_file_and_the_json_contract() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("quality.yml");
    let original = "extends: &way santi020k\ncustom:\n  acme-lint:\n    command: ./acme-lint\n";
    fs::write(&path, original).unwrap();
    let output = quality(temp.path(), &["migrate", "--write", "--format", "json"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    crate::support::assert_matches_published_schema(
        &report,
        include_str!("../../../../apps/site/public/quality-migrate.schema.json"),
    );
    assert_eq!(report["ok"], false);
    assert_eq!(report["ready"], false);
    assert_eq!(report["written"], serde_json::json!([]));
    assert!(
        report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| {
                finding["status"] == "action"
                    && finding["message"]
                        .as_str()
                        .unwrap()
                        .contains("No changes written")
            })
    );
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}
