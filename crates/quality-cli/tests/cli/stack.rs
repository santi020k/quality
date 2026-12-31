use std::fs;

use crate::support::{
    assert_matches_published_schema, git, initialize_git, isolated_command, quality,
};

fn stack_report(root: &std::path::Path) -> (Option<i32>, serde_json::Value) {
    let output = quality(root, &["stack", "check", "--format", "json"]);
    let report = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {output:?}"));
    assert_matches_published_schema(
        &report,
        include_str!("../../../../apps/site/public/quality-stack.schema.json"),
    );
    assert_eq!(report["schema_version"], 2, "{report:#}");
    assert_eq!(report["ok"], report["passed"], "{report:#}");
    (output.status.code(), report)
}

fn stack_tool<'a>(report: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    report["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["id"] == id)
        .unwrap_or(&serde_json::Value::Null)
}

#[test]
fn stack_check_passes_a_repository_that_follows_the_stack() {
    let repo = tempfile::tempdir().unwrap();
    let stack: serde_json::Value =
        serde_json::from_str(include_str!("../../src/stack.json")).unwrap();
    let commitprompt = stack_tool(&stack, "commitprompt")["recommended"]
        .as_str()
        .unwrap();
    fs::write(
        repo.path().join(".quality-version"),
        env!("CARGO_PKG_VERSION"),
    )
    .unwrap();
    fs::write(
        repo.path().join("package.json"),
        r#"{"name":"demo","scripts":{"lint":"pawl check"},"devDependencies":{"@santi020k/pawl":"1.2.0","@santi020k/commitprompt":"catalog:","@biomejs/biome":"2.6.12"}}"#,
    )
    .unwrap();
    fs::write(
        repo.path().join("pnpm-workspace.yaml"),
        "catalog:\n  '@santi020k/commitprompt': ^1.0.0\n",
    )
    .unwrap();
    // pnpm keeps its own tools in a first document, and the installed version is newer
    // than the declared range starts.
    fs::write(
        repo.path().join("pnpm-lock.yaml"),
        "---\nlockfileVersion: '9.0'\n\nimporters:\n\n  .:\n    packageManagerDependencies:\n      pnpm:\n        version: 11.0.0\n\npackages: {}\n---\nlockfileVersion: '9.0'\n\nimporters:\n\n  .:\n    devDependencies:\n      '@santi020k/commitprompt':\n        specifier: 'catalog:'\n        version: COMMITPROMPT(typescript@6.0.0)\n\npackages: {}\n"
            .replace("COMMITPROMPT", commitprompt),
    )
    .unwrap();
    fs::write(
        repo.path().join("quality.yml"),
        "version: 1\ntasks:\n  lint:\n    command: pnpm\n    args: [run, lint]\nhooks:\n  commit-msg:\n    steps:\n      - command: pnpm\n        args: [exec, commitprompt, validate, --input]\n",
    )
    .unwrap();
    let nested = repo.path().join(".claude/worktrees/old");
    fs::create_dir_all(&nested).unwrap();
    fs::write(
        nested.join("package.json"),
        r#"{"devDependencies":{"@santi020k/pawl":"0.1.0"}}"#,
    )
    .unwrap();

    let (code, report) = stack_report(repo.path());
    assert_eq!(code, Some(0), "{report:#}");
    assert_eq!(report["summary"]["ready"], 3);
    assert_eq!(
        stack_tool(&report, "commitprompt")["found"][0]["version"],
        commitprompt
    );
    assert!(stack_tool(&report, "astro-doctor").is_null());
}

#[test]
fn stack_check_reports_old_versions_and_missing_setup() {
    let repo = tempfile::tempdir().unwrap();
    // Every other command stops at this pin; the stack check has to report it.
    fs::write(repo.path().join(".quality-version"), "1.0.0\n").unwrap();
    fs::write(
        repo.path().join("package.json"),
        r#"{"name":"demo","dependencies":{"astro":"7.0.0"},"devDependencies":{"@santi020k/pawl":"1.2.0","@santi020k/commitprompt":"2.1.0","@biomejs/biome":"2.0.0","@santi020k/eslint-config-basic":"^3.8.0","@santi020k/lumen-astro":"workspace:*"}}"#,
    )
    .unwrap();
    fs::write(
        repo.path().join("quality.yml"),
        "version: 1\ntasks:\n  lint:\n    command: pnpm\n    args: [exec, pawl, check]\n    required: false\n    reason: Lint findings are advisory here.\n",
    )
    .unwrap();

    let (code, report) = stack_report(repo.path());
    assert_eq!(code, Some(1));
    assert_eq!(stack_tool(&report, "quality")["status"], "outdated");
    assert_eq!(
        stack_tool(&report, "quality")["found"][0]["source"],
        ".quality-version"
    );
    let pawl = stack_tool(&report, "pawl");
    assert_eq!(pawl["status"], "current");
    assert_eq!(
        pawl["issues"],
        serde_json::json!([
            "No required task in quality.yml runs Pawl.",
            "Pawl needs @biomejs/biome 2.6.12, not 2.0.0 in package.json."
        ])
    );
    assert_eq!(
        stack_tool(&report, "commitprompt")["issues"][0],
        "The commit-msg hook in quality.yml does not run Commitprompt."
    );
    assert_eq!(stack_tool(&report, "eslint-config")["status"], "deprecated");
    assert_eq!(stack_tool(&report, "og")["status"], "missing");
    // A package built in the repository has no version to compare.
    assert_eq!(stack_tool(&report, "lumen")["status"], "current");
    assert_eq!(
        stack_tool(&report, "lumen")["note"],
        "built in this workspace (package.json)"
    );

    let pretty = quality(repo.path(), &["stack", "check"]);
    assert_eq!(pretty.status.code(), Some(1));
    let pretty = String::from_utf8_lossy(&pretty.stdout);
    assert!(
        pretty.contains("Quality 1.0.0 in .quality-version"),
        "{pretty}"
    );
    assert!(
        pretty.contains("deprecated; replace it with pawl"),
        "{pretty}"
    );
}

#[test]
fn stack_check_accepts_the_native_commit_check_beside_commitprompt() {
    let repo = tempfile::tempdir().unwrap();
    fs::write(
        repo.path().join("package.json"),
        r#"{"name":"demo","scripts":{"check-message":"quality commit check"},"devDependencies":{"@santi020k/commitprompt":"2.1.0"}}"#,
    )
    .unwrap();
    for step in [
        "command: quality\n        args: [commit, check]",
        "command: pnpm\n        args: [run, check-message]",
    ] {
        fs::write(
            repo.path().join("quality.yml"),
            format!("version: 1\nhooks:\n  commit-msg:\n    steps:\n      - {step}\n        pass_hook_args: true\n"),
        )
        .unwrap();
        let (code, report) = stack_report(repo.path());
        assert_eq!(code, Some(0), "{step}: {report}");
        assert_eq!(stack_tool(&report, "commitprompt")["status"], "current");
    }
}

#[test]
fn stack_check_covers_a_repository_without_javascript() {
    let repo = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| fs::write(repo.path().join(name), text).unwrap();
    write("Cargo.toml", "[package]\nname = \"demo\"\n");
    write("quality.yml", "version: 1\n");
    let (code, report) = stack_report(repo.path());
    assert_eq!(code, Some(0), "{report:#}");
    assert_eq!(stack_tool(&report, "tilde")["status"], "missing");
    // The Node.js tools do not apply without a package.json.
    for id in ["pawl", "commitprompt", "og", "lumen", "astro-doctor"] {
        assert!(stack_tool(&report, id).is_null(), "{id}");
    }

    // The native commit check replaces Commitprompt, and a local Tilde names no version.
    let hook = "version: 1\nhooks:\n  commit-msg:\n    steps:\n      - command: quality\n        args: [commit, check]\n        pass_hook_args: true\n";
    write("quality.yml", hook);
    write("tilde.toml", "words = []\n");
    let (code, report) = stack_report(repo.path());
    assert_eq!(code, Some(0), "{report:#}");
    let commitprompt = stack_tool(&report, "commitprompt");
    assert_eq!(commitprompt["status"], "current");
    assert_eq!(commitprompt["note"], "covered by `quality commit check`");
    let tilde = stack_tool(&report, "tilde");
    assert_eq!(tilde["status"], "unknown");
    assert_eq!(tilde["found"][0]["source"], "tilde.toml");

    for (tools, status) in [
        (
            "tools:\n  tilde:\n    enabled: false\n    reason: Spelling is reviewed by hand.\n",
            "missing",
        ),
        ("tools:\n  tilde:\n    enabled: true\n", "unknown"),
        (
            "tasks:\n  spelling:\n    command: tilde\n    args: [check]\n",
            "unknown",
        ),
    ] {
        write("quality.yml", &format!("version: 1\n{tools}"));
        let (_, report) = stack_report(repo.path());
        assert_eq!(stack_tool(&report, "tilde")["status"], status, "{tools}");
    }
}

#[test]
fn stack_check_skips_a_tool_in_its_own_repository() {
    let repo = tempfile::tempdir().unwrap();
    fs::create_dir_all(repo.path().join("packages/pawl")).unwrap();
    fs::write(repo.path().join("package.json"), r#"{"name":"root"}"#).unwrap();
    fs::write(
        repo.path().join("packages/pawl/package.json"),
        r#"{"name":"@santi020k/pawl","version":"9.0.0"}"#,
    )
    .unwrap();
    let (_, report) = stack_report(repo.path());
    assert_eq!(stack_tool(&report, "pawl")["status"], "current");
    assert_eq!(
        stack_tool(&report, "pawl")["note"],
        "source repository; not checked"
    );
    assert_eq!(stack_tool(&report, "commitprompt")["status"], "missing");

    let repo = tempfile::tempdir().unwrap();
    fs::write(
        repo.path().join("Cargo.toml"),
        "[package]\nname = \"tilde\"\nrepository = \"https://github.com/santi020k/tilde\"\n",
    )
    .unwrap();
    fs::write(repo.path().join("tilde.toml"), "words = []\n").unwrap();
    let (_, report) = stack_report(repo.path());
    assert_eq!(
        stack_tool(&report, "tilde")["note"],
        "source repository; not checked"
    );
    assert!(stack_tool(&report, "pawl").is_null());
}

#[test]
fn stack_check_shows_workspace_packages_and_tools_that_hooks_run() {
    let repo = tempfile::tempdir().unwrap();
    fs::create_dir_all(repo.path().join("apps/docs")).unwrap();
    fs::write(repo.path().join("package.json"), r#"{"name":"root"}"#).unwrap();
    fs::write(
        repo.path().join("apps/docs/package.json"),
        r#"{"name":"docs","dependencies":{"@santi020k/astro-doctor":"workspace:*","astro":"6.0.0"}}"#,
    )
    .unwrap();
    fs::write(
        repo.path().join("quality.yml"),
        "version: 1\nhooks:\n  commit-msg:\n    steps:\n      - command: commitprompt\n        args: [validate, --input]\n        pass_hook_args: true\n",
    )
    .unwrap();
    let (_, report) = stack_report(repo.path());
    let doctor = stack_tool(&report, "astro-doctor");
    assert_eq!(doctor["status"], "current", "{report:#}");
    assert_eq!(
        doctor["note"],
        "built in this workspace (apps/docs/package.json)"
    );
    // A hook that runs a global Commitprompt still uses it.
    let commitprompt = stack_tool(&report, "commitprompt");
    assert_eq!(commitprompt["status"], "unknown", "{report:#}");
    assert_eq!(commitprompt["found"][0]["source"], "quality.yml");
}

#[test]
fn stack_check_reads_tilde_from_its_npm_package() {
    let repo = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| fs::write(repo.path().join(name), text).unwrap();
    let stack: serde_json::Value =
        serde_json::from_str(include_str!("../../src/stack.json")).unwrap();
    let recommended = stack_tool(&stack, "tilde")["recommended"].as_str().unwrap();
    write("tilde.toml", "words = []\n");
    write(
        "package.json",
        r#"{"name":"demo","devDependencies":{"@santi020k/tilde":"^0.6.0"}}"#,
    );
    // The lockfile's installed version wins over the declared range.
    let lock = |version: &str| {
        format!(
            "lockfileVersion: '9.0'\n\nimporters:\n\n  .:\n    devDependencies:\n      '@santi020k/tilde':\n        specifier: ^0.6.0\n        version: {version}\n\npackages: {{}}\n"
        )
    };
    write("pnpm-lock.yaml", &lock("0.6.2"));

    let (code, report) = stack_report(repo.path());
    assert_eq!(code, Some(1), "{report:#}");
    let tilde = stack_tool(&report, "tilde");
    assert_eq!(tilde["status"], "outdated");
    assert_eq!(
        tilde["found"],
        serde_json::json!([{
            "package": "@santi020k/tilde",
            "version": "0.6.2",
            "source": "package.json",
            "status": "outdated"
        }])
    );

    write("pnpm-lock.yaml", &lock(recommended));
    let (_, report) = stack_report(repo.path());
    assert_eq!(stack_tool(&report, "tilde")["status"], "current");
}

#[test]
fn frozen_versions_are_scoped_to_a_manifest_and_required_tools_fail_closed() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    fs::write(
        root.join("pnpm-workspace.yaml"),
        "catalog:\n  '@santi020k/lumen': 5.3.0\n",
    )
    .unwrap();
    let add = |dir: &str| {
        fs::create_dir_all(root.join(dir)).unwrap();
        fs::write(
            root.join(dir).join("package.json"),
            r#"{"dependencies":{"@santi020k/lumen":"catalog:"}}"#,
        )
        .unwrap();
    };
    add("archive");
    let policy = "version: 1\nstack:\n  exceptions:\n    - {path: archive/package.json, package: '@santi020k/lumen', version: 5.3.0, reason: frozen}\n";
    fs::write(root.join("quality.yml"), policy).unwrap();
    let (code, report) = stack_report(root);
    assert_eq!(code, Some(0), "{report}");
    assert_eq!(
        stack_tool(&report, "lumen")["found"][0]["exception"],
        "frozen"
    );
    fs::write(
        root.join("quality.yml"),
        format!("{policy}  required: [tilde]\n"),
    )
    .unwrap();
    assert_eq!(stack_report(root).0, Some(1));
    fs::write(root.join("quality.yml"), policy).unwrap();
    add("current");
    assert_eq!(stack_report(root).0, Some(1));
}

#[test]
fn local_quality_counts_and_a_current_pin_cannot_hide_a_stale_lock() {
    let repo = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| fs::write(repo.path().join(name), text).unwrap();
    let version = env!("CARGO_PKG_VERSION");
    write("quality.yml", "version: 1\nstack:\n  required: [quality]\n");
    write(
        "package.json",
        &format!(r#"{{"devDependencies":{{"@santi020k/quality":"{version}"}}}}"#),
    );
    let (code, report) = stack_report(repo.path());
    assert_eq!(code, Some(0), "{report}");
    assert_eq!(stack_tool(&report, "quality")["status"], "current");

    write(".quality-version", version);
    write(
        "pnpm-lock.yaml",
        "importers:\n  .:\n    devDependencies:\n      '@santi020k/quality':\n        version: 1.0.0\n",
    );
    let (code, report) = stack_report(repo.path());
    assert_eq!(code, Some(1), "{report}");
    let tool = stack_tool(&report, "quality");
    assert_eq!(tool["status"], "outdated");
    assert_eq!(tool["found"].as_array().unwrap().len(), 2);
}

#[test]
fn an_exception_needs_a_complete_version_and_an_exact_resolution() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    let write = |name: &str, text: &str| fs::write(root.join(name), text).unwrap();
    let policy = "version: 1\nstack:\n  exceptions:\n    - {path: package.json, package: '@santi020k/lumen', version: '5.3.0', reason: frozen}\n";
    write(
        "package.json",
        r#"{"dependencies":{"@santi020k/lumen":"^5.3.0"}}"#,
    );
    write("quality.yml", &policy.replace("5.3.0", "5"));
    let invalid = quality(root, &["stack", "check"]);
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("exact semantic version"));
    write("quality.yml", policy);
    let unlocked = quality(root, &["stack", "check"]);
    assert!(!unlocked.status.success());
    assert!(String::from_utf8_lossy(&unlocked.stderr).contains("unused stack exception"));
    write(
        "pnpm-lock.yaml",
        "importers:\n  .:\n    dependencies:\n      '@santi020k/lumen':\n        version: 5.3.0\n",
    );
    let (code, report) = stack_report(root);
    assert_eq!(code, Some(0), "{report}");
    assert_eq!(
        stack_tool(&report, "lumen")["found"][0]["exception"],
        "frozen"
    );
}

/// The version that this build recommends, so that a new release of a tool breaks no test.
fn recommended(id: &str) -> String {
    let stack: serde_json::Value =
        serde_json::from_str(include_str!("../../src/stack.json")).unwrap();
    stack_tool(&stack, id)["recommended"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn update(root: &std::path::Path, args: &[&str]) -> (Option<i32>, String) {
    let output = quality(root, &[&["stack", "update"], args].concat());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (output.status.code(), text)
}

#[test]
fn stack_update_raises_every_declared_version_and_nothing_else() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    let write = |name: &str, text: &str| fs::write(root.join(name), text).unwrap();
    let read = |name: &str| fs::read_to_string(root.join(name)).unwrap();
    let manifest = |pawl: &str, tilde: &str, biome: &str| {
        // Tabs, the order and the spacing are the repository's own.
        format!(
            "{{\n\t\"name\": \"demo\",\n\t\"packageManager\": \"pnpm@12.30.1\",\n\t\"scripts\": {{ \"lint\": \"pawl check\" }},\n\t\"devDependencies\": {{\n\t\t\"@santi020k/tilde\": \"{tilde}\",\n\t\t\"@santi020k/pawl\" : \"{pawl}\",\n\t\t\"@santi020k/commitprompt\": \"catalog:\",\n\t\t\"@santi020k/og\": \"99.0.0\",\n\t\t\"@biomejs/biome\": \"{biome}\"\n\t}}\n}}\n"
        )
    };
    let workspace = |pawl: &str, commitprompt: &str| {
        format!(
            "packages: [.]\n# Tools\ncatalog:\n  '@santi020k/commitprompt': ^{commitprompt} # one line\nminimumReleaseAgeExclude:\n  - '@santi020k/pawl@{pawl}'\n  - \"@santi020k/pawl-eslint@0.1.0 || {pawl}\"\n  - '@other/pawl@1.0.0'\noverrides:\n  '@santi020k/commitprompt': 1.0.0\n"
        )
    };
    let stack: serde_json::Value =
        serde_json::from_str(include_str!("../../src/stack.json")).unwrap();
    let biome = stack_tool(&stack, "pawl")["requires"]["@biomejs/biome"]
        .as_str()
        .unwrap();
    let (pawl, tilde) = (recommended("pawl"), recommended("tilde"));
    write("package.json", &manifest("1.0.0", "^0.1.0", "2.0.0"));
    write("pnpm-workspace.yaml", &workspace("1.0.0", "1.0.0"));
    write(".quality-version", "1.0.0\n");
    write(
        "quality.yml",
        "version: 1\ntasks:\n  lint:\n    command: pnpm\n    args: [run, lint]\nhooks:\n  commit-msg:\n    steps:\n      - command: quality\n        args: [commit, check]\n",
    );

    let before = (read("package.json"), read("pnpm-workspace.yaml"));
    let (code, preview) = update(root, &["--dry-run"]);
    assert_eq!(code, Some(0), "{preview}");
    assert!(
        preview.contains("Would update 7 versions in 3 files."),
        "{preview}"
    );
    assert_eq!(before, (read("package.json"), read("pnpm-workspace.yaml")));
    assert_eq!(read(".quality-version"), "1.0.0\n");

    // Only the named tool changes.
    let (code, output) = update(root, &["tilde"]);
    assert_eq!(code, Some(0), "{output}");
    assert_eq!(
        read("package.json"),
        manifest("1.0.0", &format!("^{tilde}"), "2.0.0")
    );

    let (code, output) = update(root, &[]);
    assert_eq!(code, Some(0), "{output}");
    assert!(output.contains("Run `pnpm install`"), "{output}");
    assert_eq!(
        read("package.json"),
        manifest(&pawl, &format!("^{tilde}"), biome)
    );
    // An override and a package of another scope are not the tool's version.
    assert_eq!(
        read("pnpm-workspace.yaml"),
        workspace(&pawl, &recommended("commitprompt"))
    );
    assert_eq!(
        read(".quality-version"),
        format!("{}\n", env!("CARGO_PKG_VERSION"))
    );
    // The check agrees, and a newer OG was not lowered.
    let (code, report) = stack_report(root);
    assert_eq!(code, Some(0), "{report:#}");
    assert_eq!(stack_tool(&report, "og")["status"], "newer");
    let (code, again) = update(root, &[]);
    assert_eq!(code, Some(0));
    assert!(again.contains("Nothing to update."), "{again}");
}

#[test]
fn stack_update_keeps_frozen_versions_and_reports_what_a_person_decides() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    let write = |name: &str, text: &str| {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let read = |name: &str| fs::read_to_string(root.join(name)).unwrap();
    let lumen = recommended("lumen");
    write(
        "pnpm-workspace.yaml",
        "catalogs:\n  archive:\n    '@santi020k/lumen': 5.3.0\n  current:\n    '@santi020k/lumen': 5.3.0\nminimumReleaseAgeExclude:\n  - '@santi020k/lumen@5.3.0'\n",
    );
    let uses =
        |catalog: &str| format!(r#"{{"dependencies":{{"@santi020k/lumen":"catalog:{catalog}"}}}}"#);
    write("archive/package.json", &uses("archive"));
    write("web/package.json", &uses("current"));
    write(
        "quality.yml",
        "version: 1\nstack:\n  exceptions:\n    - {path: archive/package.json, package: '@santi020k/lumen', version: 5.3.0, reason: frozen}\n",
    );
    let (code, output) = update(root, &[]);
    assert_eq!(code, Some(0), "{output}");
    assert!(output.contains("is a major version"), "{output}");
    // The archive still needs its own release age entry, and the new version needs one too.
    assert_eq!(
        read("pnpm-workspace.yaml"),
        format!(
            "catalogs:\n  archive:\n    '@santi020k/lumen': 5.3.0\n  current:\n    '@santi020k/lumen': {lumen}\nminimumReleaseAgeExclude:\n  - '@santi020k/lumen@5.3.0 || {lumen}'\n"
        )
    );

    // One catalog entry cannot serve a frozen project and a current one.
    write("web/package.json", &uses("archive"));
    write(
        "docs/package.json",
        r#"{"dependencies":{"@santi020k/tilde":">=0.1.0 <1","@santi020k/eslint-config-basic":"^3.0.0"}}"#,
    );
    write(
        "docs/package-lock.json",
        r#"{"packages":{"node_modules/@santi020k/tilde":{"version":"0.1.0"},"node_modules/@santi020k/eslint-config-basic":{"version":"3.0.0"}}}"#,
    );
    let before = read("pnpm-workspace.yaml");
    let (code, output) = update(root, &[]);
    assert_eq!(code, Some(1), "{output}");
    assert_eq!(read("pnpm-workspace.yaml"), before);
    for expected in [
        "also serves archive/package.json, which quality.yml keeps at 5.3.0",
        "@santi020k/tilde 0.1.0 comes from `>=0.1.0 <1` in docs/package.json",
        "@santi020k/eslint-config-basic is deprecated. Replace it with pawl",
    ] {
        assert!(output.contains(expected), "{expected}\n{output}");
    }
}

#[test]
fn stack_update_only_asks_for_an_install_when_the_lockfile_is_behind() {
    let repo = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| fs::write(repo.path().join(name), text).unwrap();
    let manifest = format!(
        r#"{{"devDependencies":{{"@santi020k/tilde":"{}"}}}}"#,
        recommended("tilde")
    );
    write("package.json", &manifest);
    write(
        "pnpm-lock.yaml",
        "importers:\n  .:\n    devDependencies:\n      '@santi020k/tilde':\n        version: 0.1.0\n",
    );
    let (code, output) = update(repo.path(), &[]);
    assert_eq!(code, Some(0), "{output}");
    assert!(output.contains("Run `pnpm install`"), "{output}");
    assert_eq!(
        fs::read_to_string(repo.path().join("package.json")).unwrap(),
        manifest
    );
}

#[test]
fn stack_update_refuses_an_unknown_tool_a_broken_policy_and_a_newer_pin() {
    let repo = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| fs::write(repo.path().join(name), text).unwrap();
    let manifest = r#"{"devDependencies":{"@santi020k/tilde":"0.1.0"}}"#;
    write("package.json", manifest);
    let fails_with = |args: &[&str], expected: &str| {
        let (code, output) = update(repo.path(), args);
        assert!(!matches!(code, Some(0 | 1)), "{output}");
        assert!(output.contains(expected), "{output}");
        assert_eq!(
            fs::read_to_string(repo.path().join("package.json")).unwrap(),
            manifest
        );
    };
    fails_with(&["eslint"], "unknown stack tool `eslint`");
    // The versions to keep are in this file, so an unreadable one stops the update.
    write("quality.yml", "stack: [");
    fails_with(&[], "invalid YAML");
    write("quality.yml", "version: 1\n");
    write(".quality-version", "99.0.0\n");
    fails_with(&[], "this project pins quality 99.0.0");
}

#[test]
fn stack_update_moves_actions_to_the_commit_of_the_release() {
    let version = env!("CARGO_PKG_VERSION");
    // A local copy of the repository on GitHub, so that the test needs no network.
    let github = tempfile::tempdir().unwrap();
    let remote = github.path().join("santi020k/quality");
    fs::create_dir_all(&remote).unwrap();
    initialize_git(&remote);
    git(
        &remote,
        &["commit", "--quiet", "--allow-empty", "-m", "release"],
    );
    let commit = isolated_command("git")
        .arg("-C")
        .arg(&remote)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    let commit = String::from_utf8(commit.stdout).unwrap().trim().to_owned();

    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    let update = || {
        let base = github.path().to_string_lossy().replace('\\', "/");
        let output = isolated_command(env!("CARGO_BIN_EXE_quality"))
            .arg("--root")
            .arg(root)
            .args(["stack", "update", "quality"])
            .env("GIT_CONFIG_COUNT", "1")
            .env(
                "GIT_CONFIG_KEY_0",
                format!("url.file:///{}/.insteadOf", base.trim_start_matches('/')),
            )
            .env("GIT_CONFIG_VALUE_0", "https://github.com/")
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        (output.status.code(), text)
    };
    let major = version.split('.').next().unwrap();
    let old = "a".repeat(40);
    let workflow = |commit: &str, version: &str, tag: &str, moving: &str| {
        format!(
            "jobs:
  check:
    steps:
      # - uses: santi020k/quality@{old} # v1.0.0
      - uses: santi020k/quality/actions/setup-pnpm@{commit} # v{version}
        with:
          version: 1.0.0
      - name: Title
        uses: \"santi020k/quality/actions/check-pr-title@{commit}\" # v{version}
        with:
          version: \"{version}\"
      - uses: santi020k/quality@{tag}
        with:
          version: v{version} # the CLI
      - uses: santi020k/quality@{moving}
      - uses: other/action@{old} # v1.0.0
        with:
          version: 1.0.0
  title:
    uses: santi020k/quality/.github/workflows/reusable-pr-title.yml@{commit} # v{version}
    with:
      quality-range: '{version}'
"
        )
    };
    let action = |commit: &str, version: &str| {
        format!(
            "runs:\n  steps:\n    - uses: santi020k/quality/actions/setup-quality@{commit} # v{version}\n"
        )
    };
    let write = |name: &str, text: &str| {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let read = |name: &str| fs::read_to_string(root.join(name)).unwrap();
    let (ci, local) = (
        ".github/workflows/ci.yml",
        ".github/actions/setup/action.yml",
    );
    write(ci, &workflow(&old, "1.0.0", "v1.0.0", "v1"));
    write(local, &action(&old, "1.0.0"));
    write(".quality-version", "1.0.0");

    // Without a release there is no commit to pin, and a half-finished update helps nobody.
    let (code, output) = update();
    assert!(!matches!(code, Some(0 | 1)), "{output}");
    assert!(
        output.contains(&format!("has no v{version} release")),
        "{output}"
    );
    assert_eq!(read(".quality-version"), "1.0.0");

    // An annotated tag is an object of its own, and Actions need the commit behind it.
    git(
        &remote,
        &["tag", "-a", &format!("v{version}"), "-m", "release"],
    );
    let (code, output) = update();
    assert_eq!(code, Some(0), "{output}");
    assert_eq!(
        read(ci),
        workflow(
            &commit,
            version,
            &format!("v{version}"),
            &format!("v{major}")
        )
    );
    assert_eq!(read(local), action(&commit, version));
    assert_eq!(read(".quality-version"), version);

    // An installer's address and argument go together, so a person changes them.
    let installer = "steps:\n  - run: curl https://raw.githubusercontent.com/santi020k/quality/v1.0.0/install.sh | sh -s -- santi020k/quality v1.0.0\n";
    write(ci, installer);
    let (code, output) = update();
    assert_eq!(code, Some(1), "{output}");
    assert_eq!(
        output.matches("installs Quality 1.0.0").count(),
        1,
        "{output}"
    );
    assert_eq!(read(ci), installer);
}

#[test]
fn stack_update_stops_at_an_exception_that_freezes_nothing() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    let manifest = r#"{"dependencies":{"@santi020k/lumen":"5.3.0"}}"#;
    fs::create_dir_all(root.join("apps/archive")).unwrap();
    fs::write(root.join("apps/archive/package.json"), manifest).unwrap();
    fs::write(
        root.join("quality.yml"),
        "version: 1\nstack:\n  exceptions:\n    - {path: apps/archived/package.json, package: '@santi020k/lumen', version: 5.3.0, reason: frozen}\n",
    )
    .unwrap();
    let (code, output) = update(root, &[]);
    assert!(!matches!(code, Some(0 | 1)), "{output}");
    assert!(output.contains("unused stack exception"), "{output}");
    assert_eq!(
        fs::read_to_string(root.join("apps/archive/package.json")).unwrap(),
        manifest
    );
}

#[test]
fn stack_update_keeps_biome_beside_the_pawl_that_needs_it() {
    let stack: serde_json::Value =
        serde_json::from_str(include_str!("../../src/stack.json")).unwrap();
    let biome = stack_tool(&stack, "pawl")["requires"]["@biomejs/biome"]
        .as_str()
        .unwrap();
    let pawl = recommended("pawl");
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    let write = |name: &str, text: &str| {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let read = |name: &str| fs::read_to_string(root.join(name)).unwrap();
    let manifest = |pawl: &str, biome: &str| {
        format!(
            r#"{{"devDependencies":{{"@santi020k/pawl":"{pawl}","@biomejs/biome":"{biome}"}}}}"#
        )
    };
    write("apps/archive/package.json", &manifest("1.0.0", "2.6.10"));
    write("apps/web/package.json", &manifest("1.0.0", "2.6.10"));
    // The range accepts the installed 1.0.0, so an install alone would change nothing.
    write("apps/docs/package.json", &manifest("^1", "2.6.10"));
    write(
        "package-lock.json",
        r#"{"packages":{"node_modules/@santi020k/pawl":{"version":"1.0.0"},"node_modules/@biomejs/biome":{"version":"2.6.10"}}}"#,
    );
    write(
        "quality.yml",
        "version: 1\nstack:\n  exceptions:\n    - {path: apps/archive/package.json, package: '@santi020k/pawl', version: 1.0.0, reason: frozen}\n",
    );
    let (code, output) = update(root, &["pawl"]);
    assert_eq!(code, Some(0), "{output}");
    assert_eq!(
        read("apps/archive/package.json"),
        manifest("1.0.0", "2.6.10")
    );
    assert_eq!(read("apps/web/package.json"), manifest(&pawl, biome));
    assert_eq!(
        read("apps/docs/package.json"),
        manifest(&format!("^{pawl}"), biome)
    );

    // Biome stays when a person has to raise Pawl.
    write("apps/docs/package.json", &manifest(">=1 <2", "2.6.10"));
    let (code, output) = update(root, &["pawl"]);
    assert_eq!(code, Some(1), "{output}");
    assert!(
        output.contains("@santi020k/pawl 1.0.0 comes from `>=1 <2`"),
        "{output}"
    );
    assert_eq!(read("apps/docs/package.json"), manifest(">=1 <2", "2.6.10"));
}

#[test]
fn stack_update_reports_every_workflow_version_that_it_cannot_change() {
    let repo = tempfile::tempdir().unwrap();
    let path = repo.path().join(".github/workflows/ci.yml");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let version = env!("CARGO_PKG_VERSION");
    for (step, expected) in [
        (
            format!("uses: santi020k/quality@v{version}\n        with: {{ version: v1.0.0 }}"),
            "asks for Quality v1.0.0 in `version`",
        ),
        (
            format!("with:\n          version: v1.0.0\n        uses: santi020k/quality@v{version}"),
            "asks for Quality v1.0.0 in `version`",
        ),
        (
            "run: curl -fsSL https://quality.santi020k.com/install.sh | sh -s -- v1.0.0".to_owned(),
            "installs Quality 1.0.0",
        ),
        (
            "run: |\n          curl -fsSL https://quality.santi020k.com/install.sh \\\n            | sh -s -- \"v1.0.0\""
                .to_owned(),
            "installs Quality 1.0.0",
        ),
        (
            "run: $env:QUALITY_VERSION = \"v1.0.0\"; irm https://quality.santi020k.com/install.ps1 | iex"
                .to_owned(),
            "installs Quality 1.0.0",
        ),
        (
            "uses: santi020k/quality@main # v1.0.0".to_owned(),
            "follows `main` of santi020k/quality, marked v1.0.0",
        ),
    ] {
        let text = format!("jobs:\n  check:\n    steps:\n      - name: Quality\n        {step}\n");
        fs::write(&path, &text).unwrap();
        let (code, output) = update(repo.path(), &[]);
        assert_eq!(code, Some(1), "{step}\n{output}");
        assert!(output.contains(expected), "{step}\n{output}");
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }
    // The reference decides, so an old comment beside a current tag needs nobody. Neither does
    // the version of another installer.
    let text = format!(
        "jobs:\n  check:\n    steps:\n      - uses: santi020k/quality@v{version} # v1.0.0\n      - run: curl https://quality.santi020k.com/install.sh | sh && other --tag v1.0.0\n      - run: curl https://example.com/install.sh | sh -s -- v1.0.0\n"
    );
    fs::write(&path, &text).unwrap();
    let (code, output) = update(repo.path(), &[]);
    assert_eq!(code, Some(0), "{output}");
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn stack_update_never_lowers_a_range_that_is_ahead_of_the_lockfile() {
    let repo = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| fs::write(repo.path().join(name), text).unwrap();
    // Biome stays too, because the newer Pawl has its own requirement.
    let manifest = r#"{"devDependencies":{"@santi020k/pawl":"^99","@biomejs/biome":"99.0.0","@santi020k/og":"~99.1","@santi020k/tilde":"^99.0.0"}}"#;
    write("package.json", manifest);
    write(
        "package-lock.json",
        r#"{"packages":{"node_modules/@santi020k/pawl":{"version":"1.0.0"},"node_modules/@biomejs/biome":{"version":"2.6.10"},"node_modules/@santi020k/og":{"version":"2.0.0"},"node_modules/@santi020k/tilde":{"version":"0.1.0"}}}"#,
    );
    let (code, output) = update(repo.path(), &[]);
    assert_eq!(code, Some(0), "{output}");
    assert!(output.contains("Run `npm install`"), "{output}");
    assert_eq!(
        fs::read_to_string(repo.path().join("package.json")).unwrap(),
        manifest
    );
}

#[cfg(unix)]
#[test]
fn stack_update_writes_through_a_link_inside_the_repository_only() {
    let repo = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = repo.path();
    let manifest =
        |tilde: &str| format!(r#"{{"devDependencies":{{"@santi020k/tilde":"{tilde}"}}}}"#);
    fs::write(root.join("shared.json"), manifest("0.1.0")).unwrap();
    std::os::unix::fs::symlink("shared.json", root.join("package.json")).unwrap();
    let (code, output) = update(root, &[]);
    assert_eq!(code, Some(0), "{output}");
    assert!(root.join("package.json").is_symlink());
    assert_eq!(
        fs::read_to_string(root.join("shared.json")).unwrap(),
        manifest(&recommended("tilde"))
    );

    let target = outside.path().join("package.json");
    fs::write(&target, manifest("0.1.0")).unwrap();
    fs::remove_file(root.join("package.json")).unwrap();
    std::os::unix::fs::symlink(&target, root.join("package.json")).unwrap();
    for args in [&["--dry-run"][..], &[]] {
        let (code, output) = update(root, args);
        assert!(!matches!(code, Some(0 | 1)), "{output}");
        assert_eq!(fs::read_to_string(&target).unwrap(), manifest("0.1.0"));
    }
}

#[test]
fn stack_checks_and_updates_exact_readiness_versions_beside_a_current_pin() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    let version = env!("CARGO_PKG_VERSION");
    fs::write(root.join(".quality-version"), version).unwrap();
    fs::write(root.join("quality.yml"), "version: 1\n").unwrap();
    let path = root.join("quality-readiness.json");
    let original = r#"[
  {"tools":[{"name":"quality","version":"1.0.0","compare":"exact"}]},
  {"tools":[{"name":"quality","version":"1.0.0","compare":"major"}]},
  {"tools":[{"name":"node","version":"1.0.0","compare":"exact"}]}
]
"#;
    fs::write(&path, original).unwrap();
    let (code, report) = stack_report(root);
    assert_eq!(code, Some(1));
    let tool = stack_tool(&report, "quality");
    assert_eq!(tool["status"], "outdated");
    assert!(tool["found"].as_array().unwrap().iter().any(|entry| {
        entry["source"] == "quality-readiness.json" && entry["version"] == "1.0.0"
    }));

    let (code, preview) = update(root, &["quality", "--dry-run"]);
    assert_eq!(code, Some(0), "{preview}");
    assert!(preview.contains("quality-readiness.json"));
    assert_eq!(fs::read_to_string(&path).unwrap(), original);

    let (code, result) = update(root, &["quality"]);
    assert_eq!(code, Some(0), "{result}");
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        original.replacen("1.0.0", version, 1)
    );
    let (_, report) = stack_report(root);
    assert_eq!(stack_tool(&report, "quality")["status"], "current");
}
