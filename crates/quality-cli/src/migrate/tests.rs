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
fn severity_review_does_not_block_an_empty_repository() {
    let directory = tempfile::tempdir().unwrap();
    let findings = audit(directory.path());
    let severity = area(&findings, "severity");
    assert_eq!(severity.len(), 1);
    assert_eq!(severity[0].status, Status::Review);
    assert!(severity[0].message.contains("warnings"));
    assert!(severity[0].message.contains("exits with 0"));
    let fix = severity[0].fix.as_deref().unwrap();
    assert!(fix.contains("--fail-level error"));
    assert!(fix.contains("--strict"));
    assert!(render(&findings, None).contains("Nothing blocks the upgrade"));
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
    assert_eq!(custom[0].status, Status::Review);
    assert!(custom[0].message.contains("acme-lint"));
    assert!(custom[0].message.contains("removed in Quality 6"));
    assert!(
        custom[0]
            .fix
            .as_deref()
            .unwrap()
            .contains("quality migrate --write")
    );
    assert_eq!(area(&findings, "config")[0].status, Status::Ready);

    assert!(run(root, AdoptionFormat::Json, false).unwrap());
    assert_eq!(
        fs::read_to_string(root.join("quality.yml")).unwrap(),
        LEGACY_CUSTOM
    );

    let written = apply(root).unwrap();
    assert_eq!(written.len(), 1);
    assert!(written[0].message.contains("acme-lint"));
    let migrated = fs::read_to_string(root.join("quality.yml")).unwrap();
    assert_eq!(
        migrated,
        "version: 1\n# Company analyzers\ntasks:\n  acme-lint:\n    file_mode: append\n    command: ./acme-lint\n    extensions: [acme]\n    args: [scan]\n"
    );
    assert!(area(&configuration(root), "custom").is_empty());
    assert!(render(&audit(root), Some(written.as_slice())).contains("Updated quality.yml"));
    // A converted file has nothing left to write.
    assert!(apply(root).unwrap().is_empty());
    assert!(run(root, AdoptionFormat::Json, true).unwrap());
    assert_eq!(
        fs::read_to_string(root.join("quality.yml")).unwrap(),
        migrated
    );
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
    assert_eq!(custom[0].0, Status::Review);
    assert!(
        custom[0]
            .1
            .as_deref()
            .unwrap()
            .contains("rename `check_args` to `args`")
    );
    assert!(apply(root).unwrap().is_empty());
    assert_eq!(fs::read_to_string(root.join("quality.yml")).unwrap(), flow);

    let shadowing = "version: 1\ncustom:\n  swiftlint:\n    command: custom-lint\n";
    write(root, "quality.yml", shadowing);
    assert!(apply(root).unwrap().is_empty());
    assert_eq!(
        fs::read_to_string(root.join("quality.yml")).unwrap(),
        shadowing
    );
    assert_eq!(
        area(&configuration(root), "config")[0].status,
        Status::Action
    );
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

    write(root, ".quality-version", "5.0.0\n");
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
            .contains("deploy migrate --write")
    );
    let config = area(&findings, "config");
    assert_eq!(config[0].status, Status::Ready, "{findings:?}");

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
        "version: 1\ntools:\n  knip:\n    enabled: false\n",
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
    write(root, ".quality-version", "5.0.0\n");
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
      - uses: "santi020k/quality/actions/setup-pnpm@v5.0.0"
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

    // Quality 5 tags, current or dynamic inputs, branches and commits without an old release
    // comment are left alone.
    write(
        root,
        ".github/workflows/ci.yml",
        r#"jobs:
  quality:
    runs-on: ubuntu-latest
    steps:
      - uses: santi020k/quality@4-fix-tests
      - uses: santi020k/quality@v5.0.0
        with:
          version: ${{ inputs.quality }}
      - uses: santi020k/quality/actions/setup-quality@92057e0741feb659d2e6b7fc7adea1a91fbea2fb # v5.0.0
        with:
          version: 5.0.0-rc.1
      - uses: santi020k/quality/actions/setup-quality@0123456789abcdef0123456789abcdef01234567
      - uses: santi020k/quality/actions/check-pr-title@main
        with:
          version: ""
      - uses: santi020k/quality/actions/incremental-ci@v5.0.0
        with:
          command: plan
          full: ${{ contains(github.event.pull_request.labels.*.name, 'ci:full') }}
      - uses: santi020k/quality/actions/incremental-ci@v5.0.0
        with:
          command: plan
          full: true
      - uses: santi020k/quality/actions/incremental-ci@v5.0.0
        with:
          command: gate
          needs: ${{ toJSON(needs) }}
          full: "unused"
  latest:
    runs-on: ubuntu-latest
    steps:
      - uses: santi020k/quality@v5.0.0
        with:
          version: 5.0.0
  shared:
    uses: santi020k/quality/.github/workflows/reusable-pnpm-ci.yml@v5
    with:
      version: v5.0.0
"#,
    );
    let findings = audit(root);
    let pins = area(&findings, "workflows");
    assert_eq!(pins.len(), 1);
    assert_eq!(pins[0].status, Status::Ready, "{pins:?}");
}

#[test]
fn flags_inputs_that_quality_5_actions_refuse() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(
        root,
        ".github/workflows/ci.yml",
        r#"jobs:
  quality:
    runs-on: ubuntu-latest
    steps:
      - uses: santi020k/quality@v5.0.0
        with:
          version: v5
      - uses: santi020k/quality/actions/setup-quality@v5.0.0
        with:
          version: latest
      - uses: santi020k/quality/actions/check-pr-title@v5.0.0
        with:
          quality-version: 05.0.0
      - uses: santi020k/quality/actions/incremental-ci@v5.0.0
        with:
          command: plan
          full: "yes"
      - uses: santi020k/quality/actions/incremental-ci@v5.0.0
        with:
          command: plan
          full: 1
  shared:
    uses: santi020k/quality/.github/workflows/reusable-pnpm-ci.yml@v5.0.0
    with:
      quality-version: 5.0.0
"#,
    );
    let findings = audit(root);
    let pins = area(&findings, "workflows");
    assert_eq!(pins.len(), 3, "{pins:?}");
    let refused = pins[0];
    assert_eq!(refused.status, Status::Action);
    for expected in [
        "`version: v5` for `santi020k/quality@v5.0.0` (expects an exact release)",
        "`version: latest` for `santi020k/quality/actions/setup-quality@v5.0.0` (Quality 5 removed `latest`)",
        "`quality-version: 05.0.0` for",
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
