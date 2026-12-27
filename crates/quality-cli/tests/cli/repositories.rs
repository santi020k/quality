use std::fs;

use crate::support::{assert_matches_published_schema, initialize_git, quality};

#[test]
fn repositories_audit_and_apply_emit_an_adoption_report() {
    let parent = tempfile::tempdir().unwrap();
    let configured = parent.path().join("configured");
    let missing = parent.path().join("missing");
    fs::create_dir_all(&configured).unwrap();
    fs::create_dir_all(&missing).unwrap();
    initialize_git(&configured);
    initialize_git(&missing);
    fs::write(
        configured.join("quality.yml"),
        "version: 1\noutput: pretty\ntools:\n  swiftlint:\n    enabled: true\n    required: true\n    command: definitely-not-a-real-tool\n",
    )
    .unwrap();
    fs::write(
        missing.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();

    let audit = quality(
        parent.path(),
        &["repositories", "audit", "--format", "json"],
    );
    assert!(audit.status.success());
    let report: serde_json::Value = serde_json::from_slice(&audit.stdout).unwrap();
    assert_eq!(report["schema_version"], 1);
    assert_matches_published_schema(
        &report,
        include_str!("../../../../apps/site/public/quality-repositories.schema.json"),
    );
    assert_eq!(report["summary"]["total"], 2);
    assert_eq!(report["summary"]["needs_configuration"], 1);
    assert_eq!(report["summary"]["missing_toolchains"], 1);
    assert_eq!(
        report["repositories"][0]["missing_toolchains"][0],
        "swiftlint"
    );

    let pretty = quality(parent.path(), &["repositories", "audit"]);
    assert!(pretty.status.success());
    assert!(String::from_utf8_lossy(&pretty.stdout).contains("missing: swiftlint"));

    let applied = quality(
        parent.path(),
        &["repositories", "apply", "--format", "json"],
    );
    assert!(applied.status.success());
    let report: serde_json::Value = serde_json::from_slice(&applied.stdout).unwrap();
    assert_eq!(report["summary"]["created"], 1);
    assert!(missing.join("quality.yml").exists());
    assert!(configured.join("quality.yml").exists());
}

#[test]
fn repositories_audit_compares_direct_quality_workflow_references() {
    let repo = tempfile::tempdir().unwrap();
    initialize_git(repo.path());
    let workflows = repo.path().join(".github/workflows");
    fs::create_dir_all(&workflows).unwrap();
    let target = "abcde12345".repeat(4);
    fs::write(
        workflows.join("ci.yaml"),
        format!(
            r"
jobs:
  build:
    steps:
      - uses: santi020k/quality/actions/setup-pnpm@v1
      - uses: 'santi020k/quality/actions/setup-pnpm@v1' # same pin
      - uses: santi020k/quality@{target}
      - uses: santi020k/quality-other@main
      - run: echo 'uses santi020k/quality@ignored'
  shared:
    uses: santi020k/quality/.github/workflows/reusable-pnpm-ci.yml@main
"
        ),
    )
    .unwrap();
    let audit = quality(
        repo.path(),
        &[
            "repositories",
            "audit",
            "--action-target",
            &target.to_uppercase(),
            "--format",
            "json",
        ],
    );
    assert!(audit.status.success());
    let report: serde_json::Value = serde_json::from_slice(&audit.stdout).unwrap();
    assert_matches_published_schema(
        &report,
        include_str!("../../../../apps/site/public/quality-repositories.schema.json"),
    );
    assert_eq!(report["action_target"], target);
    let pins = report["repositories"][0]["action_pins"].as_array().unwrap();
    assert_eq!(pins.len(), 3);
    assert_eq!(pins[0]["needs_update"], false);
    assert_eq!(pins[1]["current_ref"], "main");
    assert_eq!(pins[2]["current_ref"], "v1");
    assert_eq!(pins[2]["needs_update"], true);
    assert_eq!(pins[2]["workflow"], ".github/workflows/ci.yaml");
    assert!(!repo.path().join("quality.yml").exists());

    // One unreadable workflow is reported on its repository; the audit goes on.
    fs::write(
        workflows.join("broken.yml"),
        "jobs: [
",
    )
    .unwrap();
    let broken = quality(
        repo.path(),
        &[
            "repositories",
            "audit",
            "--action-target",
            &target,
            "--format",
            "json",
        ],
    );
    assert!(broken.status.success(), "{broken:?}");
    let report: serde_json::Value = serde_json::from_slice(&broken.stdout).unwrap();
    assert_matches_published_schema(
        &report,
        include_str!("../../../../apps/site/public/quality-repositories.schema.json"),
    );
    let entry = &report["repositories"][0];
    assert!(entry.get("action_pins").is_none(), "{entry}");
    assert!(
        entry["action_pins_error"]
            .as_str()
            .unwrap()
            .contains("broken.yml"),
        "{entry}"
    );
    fs::remove_file(workflows.join("broken.yml")).unwrap();
    assert!(
        !quality(
            repo.path(),
            &["repositories", "audit", "--action-target", "abc123"]
        )
        .status
        .success()
    );
}

#[test]
fn repositories_audit_can_fail_on_invalid_configuration() {
    let parent = tempfile::tempdir().unwrap();
    let repository = parent.path().join("invalid");
    fs::create_dir_all(&repository).unwrap();
    initialize_git(&repository);
    fs::write(repository.join("quality.yml"), "version: 2\n").unwrap();

    let default = quality(
        parent.path(),
        &["repositories", "audit", "--format", "json"],
    );
    assert!(default.status.success());

    let strict = quality(
        parent.path(),
        &[
            "repositories",
            "audit",
            "--format",
            "json",
            "--fail-on",
            "invalid",
        ],
    );
    assert_eq!(strict.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&strict.stdout).unwrap();
    assert_eq!(report["summary"]["invalid"], 1);
}

#[test]
fn repositories_audit_can_fail_on_missing_configuration() {
    let parent = tempfile::tempdir().unwrap();
    let repository = parent.path().join("missing");
    fs::create_dir_all(&repository).unwrap();
    initialize_git(&repository);

    let strict = quality(
        parent.path(),
        &[
            "repositories",
            "audit",
            "--fail-on",
            "missing-configuration",
        ],
    );
    assert_eq!(strict.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&strict.stdout).contains("needs_configuration"));
}

#[test]
fn repositories_audit_can_fail_on_missing_toolchain() {
    let parent = tempfile::tempdir().unwrap();
    let repository = parent.path().join("missing-toolchain");
    fs::create_dir_all(&repository).unwrap();
    initialize_git(&repository);
    fs::write(
        repository.join("quality.yml"),
        "version: 1\ntools:\n  swiftlint:\n    enabled: true\n    required: true\n    command: definitely-not-a-real-tool\n",
    )
    .unwrap();

    let strict = quality(
        parent.path(),
        &["repositories", "audit", "--fail-on", "missing-toolchain"],
    );
    assert_eq!(strict.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&strict.stdout).contains("missing: swiftlint"));
}

#[test]
fn duplicates_identify_shared_scripts_without_printing_the_command() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["first", "second"] {
        let root = dir.path().join(name);
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(
            root.join("package.json"),
            r#"{"scripts":{"build":"echo private"}}"#,
        )
        .unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.path().join("first"), dir.path().join("alias")).unwrap();
    let out = crate::support::quality(
        dir.path(),
        &["repositories", "duplicates", "--format", "json"],
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("first/package.json#build") && text.contains("second/package.json#build"),
        "{out:?}"
    );
    assert!(!text.contains("private"));
    assert!(!text.contains("alias/"));
}

#[test]
fn audit_finds_workflow_improvements_without_echoing_commands() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("workspace");
    fs::create_dir_all(root.join(".github")).unwrap();
    initialize_git(&root);
    fs::write(
        root.join("quality.yml"),
        r#"version: 1
deploy:
  targets:
    site:
      inputs: [apps/docs]
      steps:
        - command: sh
          args: [-c, 'echo "$QUALITY_DEPLOY_REVISION" > private-output.json']
        - command: wrangler
          args: [deploy]
"#,
    )
    .unwrap();
    fs::write(
        root.join("quality-impact.json"),
        r#"{"schema_version":1,"nodes":{"site":{"inputs":["apps/docs/"],"command":"pnpm"}}}"#,
    )
    .unwrap();
    fs::write(
        root.join(".github/incremental-ci.json"),
        r#"{"workflow":"ci.yml","jobs":{"site":{"paths":["apps/docs/**"]}}}"#,
    )
    .unwrap();
    let result = quality(
        parent.path(),
        &["repositories", "audit", "--format", "json"],
    );
    assert!(result.status.success());
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_matches_published_schema(
        &report,
        include_str!("../../../../apps/site/public/quality-repositories.schema.json"),
    );
    assert_eq!(report["summary"]["with_improvements"], 1);
    let suggestions = report["repositories"][0]["config_improvements"].to_string();
    assert!(suggestions.contains("revision_file"));
    assert!(suggestions.contains("quality-impact.json"));
    assert!(!suggestions.contains("private-output"));
}

#[test]
fn a_workspace_can_preview_preset_migration_without_changing_local_policy() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("website");
    fs::create_dir_all(root.join("apps/website")).unwrap();
    initialize_git(&root);
    let source = include_str!("../fixtures/ecosystem/website.yml");
    let path = root.join("quality.yml");
    fs::write(&path, source).unwrap();
    let audit = quality(
        parent.path(),
        &["repositories", "audit", "--format", "json"],
    );
    let report: serde_json::Value = serde_json::from_slice(&audit.stdout).unwrap();
    assert_eq!(report["summary"]["invalid"], 0, "{report}");
    assert_eq!(report["summary"]["with_improvements"], 1, "{report}");
    let preview = quality(&root, &["tasks", "presets"]);
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    let migrate = quality(&root, &["tasks", "presets", "--write"]);
    assert!(
        migrate.status.success(),
        "{}",
        String::from_utf8_lossy(&migrate.stderr)
    );
    let changed = fs::read_to_string(&path).unwrap();
    assert!(changed.contains("uses: pawl"), "{changed}");
    assert!(changed.contains("uses: stack-check"), "{changed}");
    assert!(changed.contains("uses: actionlint"), "{changed}");
    for line in [
        "# Workspace imports resolve",
        "depends_on: [packages]",
        "args: [--silent, run, audit:seo:json]",
        "CI: \"true\"",
        "tag: v{version}",
        "revision_file: apps/website/dist/release.json",
    ] {
        assert!(changed.contains(line), "{changed}");
    }
    assert!(
        quality(&root, &["tasks", "presets", "--write"])
            .status
            .success()
    );
    assert_eq!(fs::read_to_string(path).unwrap(), changed);
}
