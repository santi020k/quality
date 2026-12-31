use super::*;

fn area<'a>(findings: &'a [Finding], name: &str) -> Vec<&'a Finding> {
    findings.iter().filter(|f| f.area == name).collect()
}

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn node_available() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

#[test]
fn quality_6_targets_6_without_the_quality_5_severity_review() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let findings = audit(root);
    assert!(area(&findings, "severity").is_empty(), "{findings:?}");
    let text = render(&findings, None);
    assert!(text.starts_with("Quality 6 migration audit"), "{text}");
    assert!(text.contains("Ready for Quality 6"), "{text}");
    assert!(TARGET_VERSION.starts_with("6."));
    assert_eq!(TARGET_MAJOR, 6);

    write(root, ".quality-version", "5.3.0\n");
    let finding = pin(root);
    assert_eq!(finding.status, Status::Action);
    assert!(finding.fix.as_deref().unwrap().contains("Quality 6"));
    write(root, ".quality-version", "6.0.0\n");
    assert_eq!(pin(root).status, Status::Ready);
}

const LEGACY_CUSTOM: &str = "\
version: 1
# Company analyzers
custom:
  acme-lint:
    command: ./acme-lint
    extensions: [acme]
    check_args: [scan]
";

#[test]
fn previews_custom_adapters_and_moves_them_on_write() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, "quality.yml", LEGACY_CUSTOM);

    let findings = configuration(root);
    let custom = area(&findings, "custom");
    assert_eq!(custom.len(), 1, "{findings:?}");
    // Quality 6 refuses the section, so its preview blocks the upgrade.
    assert_eq!(custom[0].status, Status::Action);
    assert!(custom[0].message.contains("acme-lint"));
    assert!(custom[0].message.contains("Quality 6 removed `custom`"));
    assert!(
        custom[0]
            .fix
            .as_deref()
            .unwrap()
            .contains("quality migrate --write")
    );
    assert_eq!(area(&findings, "config")[0].status, Status::Ready);
    // A preview fails and writes nothing.
    assert!(!run(root, AdoptionFormat::Json, false).unwrap());
    assert_eq!(
        fs::read_to_string(root.join("quality.yml")).unwrap(),
        LEGACY_CUSTOM
    );

    let applied = apply(root).unwrap();
    assert!(applied.refused.is_none(), "{applied:?}");
    assert_eq!(applied.written.len(), 1);
    assert!(applied.written[0].message.contains("acme-lint"));
    let migrated = fs::read_to_string(root.join("quality.yml")).unwrap();
    assert_eq!(
        migrated,
        "version: 1\n# Company analyzers\ntasks:\n  acme-lint:\n    file_mode: append\n    command: ./acme-lint\n    extensions: [acme]\n    args: [scan]\n"
    );
    assert!(area(&configuration(root), "custom").is_empty());
    assert!(render(&audit(root), Some(&applied)).contains("Updated quality.yml"));
    // A converted file has nothing left to write.
    let again = apply(root).unwrap();
    assert!(again.written.is_empty() && again.refused.is_none());
    assert!(run(root, AdoptionFormat::Json, true).unwrap());
    assert_eq!(
        fs::read_to_string(root.join("quality.yml")).unwrap(),
        migrated
    );
}

#[test]
fn write_keeps_reasons_for_disabled_and_optional_custom_adapters() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let documented = "version: 1\ncustom:\n  acme-lint:\n    command: ./acme-lint\n    enabled: false\n    reason: The editor runs it.\n  acme-scan:\n    command: ./acme-scan\n    required: false\n    reason: The scanner is flaky.\n";
    write(root, "quality.yml", documented);
    let applied = apply(root).unwrap();
    assert!(applied.refused.is_none(), "{applied:?}");
    assert_eq!(applied.written.len(), 1, "{applied:?}");
    let migrated = fs::read_to_string(root.join("quality.yml")).unwrap();
    assert_eq!(
        migrated,
        "version: 1\ntasks:\n  acme-lint:\n    file_mode: append\n    command: ./acme-lint\n    enabled: false\n    reason: The editor runs it.\n  acme-scan:\n    file_mode: append\n    command: ./acme-scan\n    required: false\n    reason: The scanner is flaky.\n"
    );
    let config =
        Config::from_text_with(&migrated, &root.join("quality.yml"), Legacy::Reject).unwrap();
    let lint = &config.tasks["acme-lint"];
    assert!(!lint.enabled);
    assert_eq!(lint.reason.as_deref(), Some("The editor runs it."));
    let scan = &config.tasks["acme-scan"];
    assert!(!scan.required);
    assert_eq!(scan.reason.as_deref(), Some("The scanner is flaky."));

    // Without a reason, the converted file would not load on Quality 6, so nothing is written.
    for (undocumented, message) in [
        (
            "version: 1\ncustom:\n  acme-lint:\n    command: ./acme-lint\n    enabled: false\n",
            "task `acme-lint` is disabled without a reason",
        ),
        (
            "version: 1\ncustom:\n  acme-scan:\n    command: ./acme-scan\n    required: false\n",
            "task `acme-scan` is optional without a reason",
        ),
    ] {
        write(root, "quality.yml", undocumented);
        let applied = apply(root).unwrap();
        assert!(applied.written.is_empty(), "{applied:?}");
        let reason = applied.refused.as_deref().unwrap();
        assert!(reason.contains("invalid for Quality 6"), "{reason}");
        assert!(reason.contains(message), "{reason}");
        assert!(!run(root, AdoptionFormat::Json, true).unwrap());
        assert_eq!(
            fs::read_to_string(root.join("quality.yml")).unwrap(),
            undocumented
        );
    }
}

#[test]
fn leaves_unsafe_custom_layouts_and_invalid_files_alone() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let flow = "version: 1\ncustom:\n  acme-lint: {command: ./acme-lint, check_args: [scan]}\n";
    write(root, "quality.yml", flow);
    let custom = area(&configuration(root), "custom")
        .into_iter()
        .map(|finding| (finding.status, finding.fix.clone()))
        .collect::<Vec<_>>();
    assert_eq!(custom.len(), 1);
    assert_eq!(custom[0].0, Status::Action);
    assert!(
        custom[0]
            .1
            .as_deref()
            .unwrap()
            .contains("rename `check_args` to `args`")
    );
    assert!(apply(root).unwrap().written.is_empty());
    assert_eq!(fs::read_to_string(root.join("quality.yml")).unwrap(), flow);

    let shadowing = "version: 1\ncustom:\n  swiftlint:\n    command: custom-lint\n";
    write(root, "quality.yml", shadowing);
    assert!(apply(root).unwrap().written.is_empty());
    assert_eq!(
        fs::read_to_string(root.join("quality.yml")).unwrap(),
        shadowing
    );
    let findings = configuration(root);
    assert_eq!(area(&findings, "config")[0].status, Status::Action);
    // The section is still named, because Quality 6 refuses it either way.
    let custom = area(&findings, "custom");
    assert_eq!(custom.len(), 1, "{findings:?}");
    assert!(custom[0].message.contains("must load first"));
}

#[cfg(unix)]
#[test]
fn write_refuses_a_linked_configuration() {
    let directory = tempfile::tempdir().unwrap();
    let shared = tempfile::tempdir().unwrap();
    let target = shared.path().join("quality.yml");
    fs::write(&target, LEGACY_CUSTOM).unwrap();
    std::os::unix::fs::symlink(&target, directory.path().join("quality.yml")).unwrap();
    assert!(apply(directory.path()).is_err());
    assert_eq!(fs::read_to_string(target).unwrap(), LEGACY_CUSTOM);
}

const LEGACY_WAY: &str = "version: 1\n# Shared policy\nextends: santi020k@1 # the Way\n";

#[test]
fn previews_way_aliases_and_replaces_them_on_write() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, "quality.yml", LEGACY_WAY);
    let findings = configuration(root);
    let way = area(&findings, "extends");
    assert_eq!(way.len(), 1, "{findings:?}");
    assert_eq!(way[0].status, Status::Action);
    assert!(way[0].message.contains("`extends: santi020k@1`"));
    assert!(
        way[0]
            .fix
            .as_deref()
            .unwrap()
            .contains("\"@santi020k/way@1\"")
    );
    assert_eq!(area(&findings, "config")[0].status, Status::Ready);
    assert_eq!(
        fs::read_to_string(root.join("quality.yml")).unwrap(),
        LEGACY_WAY
    );

    let applied = apply(root).unwrap();
    assert!(applied.refused.is_none(), "{applied:?}");
    assert_eq!(applied.written.len(), 1);
    assert!(applied.written[0].message.contains("santi020k@1"));
    let migrated = fs::read_to_string(root.join("quality.yml")).unwrap();
    assert_eq!(
        migrated,
        "version: 1\n# Shared policy\nextends: \"@santi020k/way@1\" # the Way\n"
    );
    // Quality 6 loads the result, and it has the same policy as the alias.
    let path = root.join("quality.yml");
    let after = Config::from_text_with(&migrated, &path, Legacy::Reject).unwrap();
    let before = Config::from_text_with(LEGACY_WAY, &path, Legacy::Accept).unwrap();
    assert_eq!(after.tasks, before.tasks);
    assert!(area(&configuration(root), "extends").is_empty());
    assert!(apply(root).unwrap().written.is_empty());
}

#[test]
fn writes_deploy_custom_and_way_conversions_together() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let legacy = r#"version: 1
# Shared policy
extends: santi020k
# Company analyzers
custom:
  acme-lint:
    command: ./acme-lint
    extensions: [acme]
    check_args: [scan]
deploy:
  targets:
    site:
      package: site
      steps:
        - command: sh
          args:
            - -c
            - printf '{"revision":"%s"}\n' "$QUALITY_DEPLOY_REVISION" > dist/release.json
        - command: wrangler
      check:
        revision_url: https://example.com/release.json
"#;
    write(root, "quality.yml", legacy);
    let findings = configuration(root);
    for name in ["custom", "extends", "deploy"] {
        assert_eq!(area(&findings, name)[0].status, Status::Action, "{name}");
    }
    let applied = apply(root).unwrap();
    assert!(applied.refused.is_none(), "{applied:?}");
    assert_eq!(applied.written.len(), 3, "{applied:?}");
    let migrated = fs::read_to_string(root.join("quality.yml")).unwrap();
    assert_eq!(
        migrated,
        r#"version: 1
# Shared policy
extends: "@santi020k/way@1"
# Company analyzers
tasks:
  acme-lint:
    file_mode: append
    command: ./acme-lint
    extensions: [acme]
    args: [scan]
deploy:
  targets:
    site:
      package: site
      revision_file: dist/release.json
      steps:
        - command: wrangler
      check:
        revision_url: https://example.com/release.json
"#
    );
    let path = root.join("quality.yml");
    let config = Config::from_text_with(&migrated, &path, Legacy::Reject).unwrap();
    assert_eq!(config.tasks["acme-lint"].args, ["scan"]);
    assert!(config.tasks.contains_key("pawl"));
    let findings = configuration(root);
    for name in ["custom", "extends"] {
        assert!(area(&findings, name).is_empty(), "{name}: {findings:?}");
    }
    assert_eq!(area(&findings, "deploy")[0].status, Status::Ready);
    let again = apply(root).unwrap();
    assert!(again.written.is_empty() && again.refused.is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), migrated);
}

#[test]
fn refuses_mixed_migrations_that_leave_a_manual_step() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    // A convertible `custom` section beside a deploy target that needs a person.
    let deploy = "version: 1\ncustom:\n  acme-lint:\n    command: ./acme-lint\ndeploy:\n  targets:\n    api:\n      package: api\n      check: {revision_url: https://example.org/current}\n";
    // A convertible `custom` section beside an alias in a layout left for a person.
    let way =
        "version: 1\nextends: &way santi020k\ncustom:\n  acme-lint:\n    command: ./acme-lint\n";
    for (text, manual) in [
        (deploy, "deploy target `api`"),
        (way, "`extends: santi020k`"),
    ] {
        write(root, "quality.yml", text);
        let applied = apply(root).unwrap();
        assert!(applied.written.is_empty(), "{applied:?}");
        let reason = applied.refused.as_deref().unwrap();
        assert!(reason.contains(manual), "{reason}");
        assert!(reason.contains("partially migrated"), "{reason}");
        assert_eq!(fs::read_to_string(root.join("quality.yml")).unwrap(), text);
        assert!(render(&audit(root), Some(&applied)).contains("No changes written"));
        // A refused write fails and leaves the file as it was.
        assert!(!run(root, AdoptionFormat::Json, true).unwrap());
        assert_eq!(fs::read_to_string(root.join("quality.yml")).unwrap(), text);
    }
    let findings = configuration(root);
    let alias = area(&findings, "extends");
    assert_eq!(alias[0].status, Status::Action);
    assert!(
        alias[0]
            .message
            .contains("cannot be replaced automatically")
    );
    assert!(alias[0].fix.as_deref().unwrap().contains("Quote the value"));
}

#[test]
fn verification_refuses_results_that_change_the_configuration_or_keep_legacy_settings() {
    let path = Path::new("quality.yml");
    let plan_for = |original: &str, text: &str| Plan {
        text: text.to_owned(),
        deploy: crate::deploy::migrate::preview(original).unwrap(),
        custom: custom::Outcome::Absent,
        way: way::Outcome::Absent,
    };
    let changed = plan_for(
        "version: 1\n",
        "version: 1\ntasks:\n  extra:\n    command: make\n",
    );
    let reason = verify(&changed, path).unwrap_err();
    assert!(reason.contains("same configuration at tasks"), "{reason}");
    let legacy = plan_for(LEGACY_CUSTOM, LEGACY_CUSTOM);
    let reason = verify(&legacy, path).unwrap_err();
    assert!(
        reason.contains("invalid for Quality 6") && reason.contains("custom"),
        "{reason}"
    );
    assert!(verify(&plan_for(LEGACY_CUSTOM, "version: 1\ntasks:\n  acme-lint:\n    file_mode: append\n    command: ./acme-lint\n    extensions: [acme]\n    args: [scan]\n"), path).is_ok());
}

#[test]
fn quality_6_converts_legacy_input_even_on_a_quality_5_pin() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, ".quality-version", "5.3.0\n");
    write(root, "quality.yml", LEGACY_CUSTOM);
    // The pin still blocks Quality 6, but the conversion does not depend on it.
    assert!(!run(root, AdoptionFormat::Json, true).unwrap());
    let migrated = fs::read_to_string(root.join("quality.yml")).unwrap();
    assert!(
        migrated.contains("tasks:\n  acme-lint:\n    file_mode: append"),
        "{migrated}"
    );
    assert_eq!(pin(root).status, Status::Action);
    assert!(area(&configuration(root), "custom").is_empty());
}

#[test]
fn reports_invalid_and_old_pins_before_enforcement() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, ".quality-version", "05.0.0-rc.01\n");
    let finding = pin(root);
    assert_eq!(finding.status, Status::Action);
    assert!(
        finding.message.contains("Write `5.0.0-rc.1` instead"),
        "{}",
        finding.message
    );

    write(root, ".quality-version", "4.2.0\n");
    let finding = pin(root);
    assert_eq!(finding.status, Status::Action);
    assert!(finding.message.contains("4.2.0"));
    assert!(finding.fix.unwrap().contains("> .quality-version"));

    write(root, ".quality-version", "6.0.0\n");
    assert_eq!(pin(root).status, Status::Ready);
}

#[test]
fn previews_deploy_markers_and_validates_the_converted_file() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let legacy = r#"version: 1
deploy:
  targets:
    site:
      package: site
      steps:
        - command: sh
          args:
            - -c
            - printf '{"revision":"%s"}\n' "$QUALITY_DEPLOY_REVISION" > dist/release.json
        - command: wrangler
      check:
        revision_url: https://example.com/release.json
"#;
    write(root, "quality.yml", legacy);
    let findings = configuration(root);
    let deploy = area(&findings, "deploy");
    assert_eq!(deploy.len(), 1);
    assert_eq!(deploy[0].status, Status::Action);
    assert!(deploy[0].message.contains("`site`"));
    assert!(
        deploy[0]
            .fix
            .as_deref()
            .unwrap()
            .contains("Run `quality migrate --write`")
    );
    let config = area(&findings, "config");
    assert_eq!(config[0].status, Status::Ready, "{findings:?}");

    // `quality migrate --write` applies the deploy conversion itself.
    let applied = apply(root).unwrap();
    assert!(applied.refused.is_none(), "{applied:?}");
    assert!(applied.written[0].message.contains("`site`"));
    let migrated = fs::read_to_string(root.join("quality.yml")).unwrap();
    assert!(
        migrated.contains("revision_file: dist/release.json"),
        "{migrated}"
    );
    assert!(!migrated.contains("printf"), "{migrated}");
    assert_eq!(
        area(&configuration(root), "deploy")[0].status,
        Status::Ready
    );
    assert!(apply(root).unwrap().written.is_empty());

    // A target without a writer step cannot be converted and needs a person.
    write(
        root,
        "quality.yml",
        "version: 1\ndeploy:\n  targets:\n    api:\n      package: api\n      check: {revision_url: https://example.org/current}\n",
    );
    let findings = configuration(root);
    assert_eq!(area(&findings, "config")[0].status, Status::Review);
    let deploy = area(&findings, "deploy");
    assert_eq!(deploy[0].status, Status::Action);
    assert!(
        deploy[0].message.contains("external_revision"),
        "{}",
        deploy[0].message
    );

    write(root, "quality.yml", "version: 1\nunknown: true\n");
    let findings = configuration(root);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].status, Status::Action);
}

#[test]
fn checks_the_knip_version_the_adapter_needs() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(
        root,
        "package.json",
        r#"{"devDependencies":{"knip":"^5.40.0"}}"#,
    );
    let finding = knip(root);
    assert_eq!(finding.status, Status::Action);
    assert!(!finding.fix.unwrap().contains("npm install"));
    write(root, "yarn.lock", "");
    assert!(
        knip(root)
            .fix
            .unwrap()
            .contains("`yarn add --dev knip@^5.64.0`")
    );

    // Mixed `||` alternatives are not proof either way.
    write(
        root,
        "package.json",
        r#"{"devDependencies":{"knip":"^6.0.0 || ^4.0.0"}}"#,
    );
    assert_eq!(knip(root).status, Status::Review);
    write(
        root,
        "package.json",
        r#"{"devDependencies":{"knip":"^6.0.0 || ^5.64.0"}}"#,
    );
    assert_eq!(knip(root).status, Status::Ready);

    write(
        root,
        "package.json",
        r#"{"devDependencies":{"knip":"catalog:"}}"#,
    );
    assert_eq!(knip(root).status, Status::Review);
    write(
        root,
        "pnpm-workspace.yaml",
        "catalog:\n  knip: ^5.70.0\ncatalogs:\n  lint:\n    knip: ^5.1.0\n",
    );
    let finding = knip(root);
    assert_eq!(finding.status, Status::Ready, "{finding:?}");
    assert!(finding.message.contains("default pnpm catalog"));
    write(
        root,
        "package.json",
        r#"{"devDependencies":{"knip":"catalog:lint"}}"#,
    );
    let finding = knip(root);
    assert_eq!(finding.status, Status::Action);
    assert!(
        finding
            .fix
            .unwrap()
            .contains("`lint` pnpm catalog in pnpm-workspace.yaml")
    );
    write(
        root,
        "package.json",
        r#"{"devDependencies":{"knip":"catalog:missing"}}"#,
    );
    assert_eq!(knip(root).status, Status::Review);

    write(
        root,
        "node_modules/knip/package.json",
        r#"{"version":"5.64.1"}"#,
    );
    assert_eq!(knip(root).status, Status::Ready);
    write(
        root,
        "node_modules/knip/package.json",
        r#"{"version":"5.64.0-rc.1"}"#,
    );
    assert_eq!(knip(root).status, Status::Action);

    write(
        root,
        "quality.yml",
        "version: 1\ntools:\n  knip:\n    enabled: false\n    reason: Unused exports are reviewed by hand.\n",
    );
    assert_eq!(knip(root).status, Status::Ready);
    assert_eq!(lowest(">= 5.64.0 < 6").unwrap().minor, 64);
    assert!(lowest("latest").is_none());
    assert_eq!(range_supports("^5.40.0 || ~5.10.0"), Some(false));
    assert_eq!(range_supports("^5.64.0 || latest"), None);

    write(
        root,
        "pnpm-workspace.yaml",
        "catalogs:\n  default:\n    knip: 5.64.0\n",
    );
    assert_eq!(catalog_range(&[root], "default").as_deref(), Some("5.64.0"));
    assert_eq!(catalog_range(&[root], "lint"), None);
}

#[test]
fn ignores_sparse_checkout_paths_and_commented_commands() {
    let workflow = "jobs:\n  plan:\n    steps:\n      - uses: actions/checkout@v7\n        with:\n          sparse-checkout: crates/quality-cli/templates/incremental-ci.mjs\n      - run: |\n          # node scripts/incremental-ci.mjs plan\n          quality ci incremental plan\n";
    assert!(copied_planner_workflows(&[("ci.yml".into(), workflow.into())]).is_empty());
}

#[test]
fn flags_copied_planner_scripts_and_invalid_incremental_configuration() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(
        root,
        ".github/workflows/ci.yml",
        "jobs:\n  plan:\n    steps:\n      - run: node scripts/incremental-ci.mjs plan\n",
    );
    write(root, INCREMENTAL_CONFIG, "{ not json");
    let findings = incremental(root, &workflow_files(root));
    assert_eq!(findings.len(), 2);
    assert!(findings[0].message.contains(".github/workflows/ci.yml"));
    assert!(findings.iter().all(|f| f.status == Status::Action));

    write(
        root,
        INCREMENTAL_CONFIG,
        r#"{"workflow":"ci.yml","impact":"../graph.json","jobs":{"a":{"paths":["a/**"]}}}"#,
    );
    assert!(
        incremental(root, &workflow_files(root))[1]
            .message
            .contains("repository-relative")
    );
    assert!(!repository_path("/abs.json") && repository_path("quality-impact.json"));
}

#[test]
fn validates_incremental_configuration_with_the_bundled_planner() {
    if !node_available() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(
        root,
        INCREMENTAL_CONFIG,
        r#"{"workflow":"ci.yml","jobs":{"lint":{"paths":["src/**"]}}}"#,
    );
    let finding = validate_incremental(
        root,
        &fs::read_to_string(root.join(INCREMENTAL_CONFIG)).unwrap(),
    );
    assert_eq!(finding.status, Status::Ready, "{finding:?}");

    let legacy = validate_incremental(
        root,
        r#"{"workflow":"ci.yml","baseFromRunName":true,"jobs":{"lint":{"paths":["src/**"]}}}"#,
    );
    assert_eq!(legacy.status, Status::Review, "{legacy:?}");
    assert!(legacy.fix.unwrap().contains("baseFromPlanStep"));

    // Quality 5 rejects job ids that differ only by case and jobs without inputs.
    for text in [
        r#"{"workflow":"ci.yml","jobs":{"Lint":{"paths":["a/**"]},"lint":{"paths":["b/**"]}}}"#,
        r#"{"workflow":"ci.yml","jobs":{"lint":{}}}"#,
    ] {
        let finding = validate_incremental(root, text);
        assert_eq!(finding.status, Status::Action, "{text}: {finding:?}");
        assert!(!finding.message.is_empty());
    }
}

#[test]
fn the_audit_never_writes() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let legacy = "version: 1\ndeploy:\n  targets:\n    api:\n      package: api\n      check: {revision_url: https://example.org/current}\n";
    write(root, "quality.yml", legacy);
    write(root, ".quality-version", "v4.0.0\n");
    assert!(!run(root, AdoptionFormat::Json, false).unwrap());
    assert_eq!(
        fs::read_to_string(root.join("quality.yml")).unwrap(),
        legacy
    );
    assert_eq!(
        fs::read_to_string(root.join(".quality-version")).unwrap(),
        "v4.0.0\n"
    );
    let names: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
}

#[test]
fn finds_script_configurations_and_skips_unrelated_json() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let config = r#"{"workflow":"ci.yml","jobs":{"a":{"paths":["a/**"]}}}"#;
    write(root, "scripts/incremental-web.json", config);
    write(root, "scripts/incremental-api.json", config);
    // Fixtures and other JSON without both planner fields are not configurations.
    write(
        root,
        "scripts/incremental-fixture.json",
        r#"{"jobs":{"a":{}}}"#,
    );
    write(
        root,
        "scripts/incremental-events.json",
        r#"[{"workflow":"ci.yml","jobs":{}}]"#,
    );
    write(root, "scripts/incremental-broken.json", "{ not json");
    write(root, "scripts/other.json", config);
    write(root, "scripts/incremental-ci.mjs", config);
    let paths: Vec<String> = script_configs(root)
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    assert_eq!(
        paths,
        [
            "scripts/incremental-api.json",
            "scripts/incremental-web.json"
        ]
    );

    // Failures name the file they came from.
    write(
        root,
        "scripts/incremental-web.json",
        r#"{"workflow":"ci.yml","impact":"/g.json","jobs":{"a":{"paths":["a/**"]}}}"#,
    );
    let findings = incremental(root, &workflow_files(root));
    let failing: Vec<_> = findings
        .iter()
        .filter(|f| f.status == Status::Action)
        .collect();
    assert_eq!(failing.len(), 1, "{findings:?}");
    assert!(
        failing[0].message.contains("scripts/incremental-web.json"),
        "{}",
        failing[0].message
    );
    assert!(
        !findings
            .iter()
            .any(|f| f.message.contains("not configured"))
    );
}

#[test]
fn flags_enabled_legacy_full_variable_in_workflows() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(
        root,
        ".github/workflows/ci.yml",
        "env:\n  INCREMENTAL_CI_FULL: true\njobs:\n  plan:\n    steps:\n      - run: echo \"INCREMENTAL_CI_FULL=true\" >> \"$GITHUB_ENV\"\n",
    );
    write(
        root,
        ".github/workflows/full.yaml",
        "env:\n  INCREMENTAL_CI_FULL: ${{ contains(github.event.pull_request.labels.*.name, 'ci:full') }}\n",
    );
    write(
        root,
        ".github/workflows/quiet.yml",
        concat!(
            "# INCREMENTAL_CI_FULL: true was removed\n",
            "env:\n",
            "  INCREMENTAL_CI_FULL: false\n",
            "  OTHER: 'x' # INCREMENTAL_CI_FULL=true\n",
            "  INCREMENTAL_CI_FULL_NOTE: true\n",
            "  MY_INCREMENTAL_CI_FULL: true\n",
            "jobs:\n",
            "  a:\n",
            "    if: env.INCREMENTAL_CI_FULL == 'true'\n",
            "    steps:\n",
            "      - run: INCREMENTAL_CI_FULL=\"\" node plan.mjs\n",
            "      - run: echo \"$INCREMENTAL_CI_FULL\"\n",
        ),
    );
    let files = workflow_files(root);
    assert_eq!(
        legacy_full_workflows(&files),
        [
            ".github/workflows/ci.yml:2",
            ".github/workflows/ci.yml:6",
            ".github/workflows/full.yaml:2"
        ]
    );
    let findings = incremental(root, &workflow_files(root));
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].status, Status::Action);
    assert!(findings[0].fix.as_deref().unwrap().contains("--full"));
}

#[test]
fn flags_outdated_managed_launchers_only_where_git_runs_them() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let hooks_yml = "version: 1\nhooks:\n  pre-commit:\n    steps:\n      - command: git\n  pre-pull:\n    steps:\n      - command: git\n";
    write(root, "quality.yml", hooks_yml);
    // Outside Git there is nothing to inspect.
    assert!(hooks(root).is_none());
    let git = |args: &[&str]| {
        let output = crate::git::command(root).args(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    git(&["init", "--quiet"]);
    assert!(hooks(root).is_none());
    // Another manager's hook is not Quality's to update.
    write(root, ".git/hooks/pre-commit", "#!/bin/sh\necho mine\n");
    assert!(hooks(root).is_none());
    let legacy =
        "#!/bin/sh\n# Managed by quality. Do not edit.\nexec quality hooks run pre-commit \"$@\"\n";
    write(root, ".git/hooks/pre-commit", legacy);
    write(root, ".git/hooks/pre-pull", legacy);
    let finding = hooks(root).unwrap();
    assert_eq!(finding.status, Status::Action);
    assert!(
        finding.message.contains("pre-commit"),
        "{}",
        finding.message
    );
    assert!(!finding.message.contains("pre-pull"), "{}", finding.message);
    assert!(finding.fix.unwrap().contains("quality hooks install"));
    assert_eq!(area(&audit(root), "hooks").len(), 1);
    // Migration must see hooks even when the running CLI rejects old spellings.
    write(
        root,
        "quality.yml",
        &format!("{hooks_yml}custom:\n  lint:\n    command: lint\n"),
    );
    assert_eq!(area(&audit(root), "hooks").len(), 1);
    write(root, "quality.yml", hooks_yml);
    // Git ignores the hooks folder while core.hooksPath is set.
    git(&["config", "core.hooksPath", ".husky"]);
    assert!(hooks(root).is_none());
    git(&["config", "--unset", "core.hooksPath"]);
    let config = Config::parse_yaml(hooks_yml).unwrap();
    crate::hooks::install(root, &config).unwrap();
    assert!(hooks(root).is_none());
}

#[test]
fn flags_quality_4_workflow_pins_that_a_valid_pin_misses() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, ".quality-version", "6.0.0\n");
    write(
        root,
        ".github/workflows/ci.yml",
        r#"name: CI
on: [pull_request]
jobs:
  quality:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      # - uses: santi020k/quality@v4.0.0
      - uses: santi020k/quality@v4.7.0
        with:
          version: v4.7.0
      - uses: santi020k/quality/actions/setup-quality@92057e0741feb659d2e6b7fc7adea1a91fbea2fb # v4.5.1
      - uses: "santi020k/quality/actions/setup-pnpm@v6.0.0"
        with:
          node-version: "4"
      - uses: santi020k/quality-other@v4.0.0
      - uses: other/quality@v4.0.0
      - run: |
          echo "uses: santi020k/quality@v4.0.0"
  shared:
    uses: santi020k/quality/.github/workflows/reusable-pnpm-ci.yml@v4
    with:
      version: 4.7.0
"#,
    );
    let findings = audit(root);
    assert_eq!(area(&findings, "pin")[0].status, Status::Ready);
    let pins = area(&findings, "workflows");
    assert_eq!(pins.len(), 2, "{pins:?}");
    let stale = pins[0];
    assert_eq!(stale.status, Status::Action);
    for expected in [
        "ci.yml: `santi020k/quality@v4.7.0`",
        "`version: v4.7.0` for `santi020k/quality@v4.7.0`",
        "ci.yml: `santi020k/quality/.github/workflows/reusable-pnpm-ci.yml@v4`",
        "`version: 4.7.0` for",
    ] {
        assert!(
            stale.message.contains(expected),
            "{expected}: {}",
            stale.message
        );
    }
    assert_eq!(stale.message.lines().count(), 5, "{}", stale.message);
    for unrelated in [
        "setup-pnpm",
        "actions/checkout",
        "quality-other",
        "other/quality",
    ] {
        assert!(!stale.message.contains(unrelated), "{}", stale.message);
    }
    let fix = stale.fix.as_deref().unwrap();
    assert!(
        fix.contains("tag") && fix.contains(".quality-version"),
        "{fix}"
    );
    let commit = pins[1];
    assert_eq!(commit.status, Status::Review);
    for expected in ["setup-quality@92057e0", "# v4.5.1"] {
        assert!(commit.message.contains(expected), "{}", commit.message);
    }
    assert_eq!(commit.message.lines().count(), 2, "{}", commit.message);

    // Quality 6 tags, current or dynamic inputs, branches and commits without an old release
    // comment are left alone.
    write(
        root,
        ".github/workflows/ci.yml",
        r#"jobs:
  quality:
    runs-on: ubuntu-latest
    steps:
      - uses: santi020k/quality@4-fix-tests
      - uses: santi020k/quality@v6.0.0
        with:
          version: ${{ inputs.quality }}
      - uses: santi020k/quality/actions/setup-quality@92057e0741feb659d2e6b7fc7adea1a91fbea2fb # v6.0.0
        with:
          version: 6.0.0-rc.1
      - uses: santi020k/quality/actions/setup-quality@0123456789abcdef0123456789abcdef01234567
      - uses: santi020k/quality/actions/check-pr-title@main
        with:
          version: ""
      - uses: santi020k/quality/actions/incremental-ci@v6.0.0
        with:
          command: plan
          full: ${{ contains(github.event.pull_request.labels.*.name, 'ci:full') }}
      - uses: santi020k/quality/actions/incremental-ci@v6.0.0
        with:
          command: plan
          full: true
      - uses: santi020k/quality/actions/incremental-ci@v6.0.0
        with:
          command: gate
          needs: ${{ toJSON(needs) }}
          full: "unused"
  latest:
    runs-on: ubuntu-latest
    steps:
      - uses: santi020k/quality@v6.0.0
        with:
          version: 6.0.0
  shared:
    uses: santi020k/quality/.github/workflows/reusable-pnpm-ci.yml@v6
    with:
      version: v6.0.0
"#,
    );
    let findings = audit(root);
    let pins = area(&findings, "workflows");
    assert_eq!(pins.len(), 1);
    assert_eq!(pins[0].status, Status::Ready, "{pins:?}");
}

#[test]
fn flags_inputs_that_current_actions_refuse() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(
        root,
        ".github/workflows/ci.yml",
        r#"jobs:
  quality:
    runs-on: ubuntu-latest
    steps:
      - uses: santi020k/quality@v6.0.0
        with:
          version: v6
      - uses: santi020k/quality/actions/setup-quality@v6.0.0
        with:
          version: latest
      - uses: santi020k/quality/actions/check-pr-title@v6.0.0
        with:
          quality-version: 06.0.0
      - uses: santi020k/quality/actions/incremental-ci@v6.0.0
        with:
          command: plan
          full: "yes"
      - uses: santi020k/quality/actions/incremental-ci@v6.0.0
        with:
          command: plan
          full: 1
  shared:
    uses: santi020k/quality/.github/workflows/reusable-pnpm-ci.yml@v6.0.0
    with:
      quality-version: 6.0.0
"#,
    );
    let findings = audit(root);
    let pins = area(&findings, "workflows");
    assert_eq!(pins.len(), 3, "{pins:?}");
    let refused = pins[0];
    assert_eq!(refused.status, Status::Action);
    for expected in [
        "`version: v6` for `santi020k/quality@v6.0.0` (expects an exact release)",
        "`version: latest` for `santi020k/quality/actions/setup-quality@v6.0.0` (Quality 5 removed `latest`)",
        "`quality-version: 06.0.0` for",
    ] {
        assert!(
            refused.message.contains(expected),
            "{expected}: {}",
            refused.message
        );
    }
    assert_eq!(refused.message.lines().count(), 4, "{}", refused.message);
    assert!(refused.fix.as_deref().unwrap().contains("exact release"));
    assert_eq!(pins[1].status, Status::Action);
    assert!(pins[1].message.contains("renamed `version`"));
    let full = pins[2];
    assert_eq!(full.status, Status::Action);
    for expected in ["`full: yes`", "`full: 1`"] {
        assert!(full.message.contains(expected), "{}", full.message);
    }
    assert_eq!(full.message.lines().count(), 3, "{}", full.message);

    assert!(workflows::accepts_release("v5.0.0-rc.1+build.01"));
    assert!(!workflows::accepts_release("V5.0.0"));
    assert!(!workflows::accepts_release("5.0"));
    assert!(workflows::accepts_release("${{ inputs.quality }}"));
}

#[test]
fn explains_removed_quality_4_incremental_fields() {
    let legacy: Value = serde_json::from_str(
        r#"{"workflow":"ci.yml","requiredSteps":["lint"],"jobs":{
                "build":{"workspaceStep":"setup","paths":["a/**"]},
                "test":{"name":"Test","lanes":{"node":{"name":"Test (node)","paths":["b/**"]}}}}}"#,
    )
    .unwrap();
    let guidance = incremental_guidance(&legacy).join(" ");
    assert!(
        guidance.contains("gate job") && guidance.contains("\"fresh\": true"),
        "{guidance}"
    );
    assert!(guidance.contains("workspaceStep"), "{guidance}");
    assert!(guidance.contains("lanes.<lane>.name"), "{guidance}");
    let current: Value =
        serde_json::from_str(r#"{"workflow":"ci.yml","jobs":{"a":{"paths":["a/**"]}}}"#).unwrap();
    assert!(incremental_guidance(&current).is_empty());

    if !node_available() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let finding = validate_incremental_at(
        directory.path(),
        "scripts/incremental-ci.json",
        &legacy.to_string(),
    );
    assert_eq!(finding.status, Status::Action, "{finding:?}");
    assert!(
        finding.message.starts_with("scripts/incremental-ci.json: "),
        "{}",
        finding.message
    );
    let fix = finding.fix.unwrap();
    assert!(
        fix.contains("requiredSteps") && fix.contains("docs/migrate.md"),
        "{fix}"
    );
}

#[test]
fn empty_custom_needs_removal_even_without_adapters() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let text = "custom: {} # keep this comment\n";
    let path = root.join("quality.yml");
    write(root, "quality.yml", text);
    assert!(Config::from_text_with(text, &path, Legacy::Accept).is_ok());
    assert!(Config::from_text_with(text, &path, Legacy::Reject).is_err());
    assert!(Config::from_text_with("custom: null", &path, Legacy::Accept).is_err());
    assert_eq!(
        area(&configuration(root), "custom")[0].status,
        Status::Action
    );
    assert!(apply(root).unwrap().written.is_empty());
    assert_eq!(fs::read_to_string(path).unwrap(), text);
}

#[test]
fn previews_recommended_checks_without_quality_yml_and_never_runs_them() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(
        root,
        "package.json",
        r#"{"packageManager":"pnpm@10.0.0","scripts":{"test":"touch migrate-ran"}}"#,
    );

    // `quality check` resolves the missing policy as `recommended` and adds the script.
    let project = Project::discover(root).unwrap();
    let (config, added) = crate::workflow::resolve_with_ids(&project, false).unwrap();
    assert_eq!(config.profile, Some(crate::cli::PresetProfile::Recommended));
    assert!(added.iter().any(|id| id == "auto-test"), "{added:?}");

    let findings = audit(root);
    let defaults = area(&findings, "defaults");
    assert_eq!(defaults.len(), 1, "{findings:?}");
    assert_eq!(defaults[0].status, Status::Review);
    assert!(
        defaults[0].message.starts_with("No quality.yml")
            && defaults[0].message.contains("`auto-test`: `pnpm")
            && defaults[0].message.contains("not run by this audit"),
        "{}",
        defaults[0].message
    );
    let fix = defaults[0].fix.as_deref().unwrap();
    assert!(
        fix.contains("`profile: minimal` and `profile_reason: \"…\"`")
            && fix.contains("enabled: false, reason:"),
        "{fix}"
    );

    // A review never blocks, and neither the preview nor `--write` runs the script or
    // creates quality.yml.
    assert!(run(root, AdoptionFormat::Json, false).unwrap());
    assert!(run(root, AdoptionFormat::Json, true).unwrap());
    assert!(!root.join("migrate-ran").exists());
    assert!(!root.join("quality.yml").exists());
}
