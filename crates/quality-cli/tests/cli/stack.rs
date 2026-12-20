use std::fs;

use crate::support::{assert_matches_published_schema, quality};

fn stack_report(root: &std::path::Path) -> (Option<i32>, serde_json::Value) {
    let output = quality(root, &["stack", "check", "--format", "json"]);
    let report = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {output:?}"));
    assert_matches_published_schema(
        &report,
        include_str!("../../../../apps/site/public/quality-stack.schema.json"),
    );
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
        r#"{"name":"demo","scripts":{"lint":"pawl check"},"devDependencies":{"@santi020k/pawl":"1.0.0","@santi020k/commitprompt":"catalog:","@biomejs/biome":"2.6.10"}}"#,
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
        r#"{"name":"demo","dependencies":{"astro":"7.0.0"},"devDependencies":{"@santi020k/pawl":"1.0.0","@santi020k/commitprompt":"2.1.0","@biomejs/biome":"2.0.0","@santi020k/eslint-config-basic":"^3.8.0","@santi020k/lumen-astro":"workspace:*"}}"#,
    )
    .unwrap();
    fs::write(
        repo.path().join("quality.yml"),
        "version: 1\ntasks:\n  lint:\n    command: pnpm\n    args: [exec, pawl, check]\n    required: false\n",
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
            "Pawl needs @biomejs/biome 2.6.10, not 2.0.0 in package.json."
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
        ("tools:\n  tilde:\n    enabled: false\n", "missing"),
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
