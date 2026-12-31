use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn plan_for(path: &str) -> Value {
    plan_with_graph(path, include_str!("../../../quality-impact.json"))
}

fn plan_with_graph(path: &str, graph: &str) -> Value {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    git(root, &["init", "--quiet"]);
    git(root, &["config", "user.name", "Impact tests"]);
    git(root, &["config", "user.email", "impact@example.invalid"]);
    fs::write(root.join("quality-impact.json"), graph).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "--quiet", "-m", "Policy"]);
    let base = git(root, &["rev-parse", "HEAD"]);
    let changed = root.join(path);
    fs::create_dir_all(changed.parent().unwrap()).unwrap();
    fs::write(changed, "Changed fixture\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "--quiet", "-m", "Change"]);
    let output = Command::new(env!("CARGO_BIN_EXE_quality"))
        .env("QUALITY_AGENT", "0")
        .arg("--root")
        .arg(root)
        .args(["impact", "plan", "--base", &base, "--format", "json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn selected(plan: &Value, id: &str) -> bool {
    plan["selected"]
        .as_array()
        .unwrap()
        .iter()
        .any(|node| node["id"] == id)
}

#[test]
fn action_scope_retains_analyzers_and_bundle_freshness() {
    let plan = plan_for("packages/action/src/main.ts");
    assert_eq!(plan["mode"], "affected");
    for id in [
        "action",
        "action-dist",
        "analyzers",
        "security",
        "release-contracts",
    ] {
        assert!(selected(&plan, id), "missing {id}");
    }
    assert!(!selected(&plan, "site-browser"));
    assert!(!selected(&plan, "rust"));
}

#[test]
fn documentation_runs_analyzers_and_only_the_contracts_that_read_it() {
    for path in [
        "README.md",
        "docs/impact-pipelines.md",
        ".changeset/note.md",
    ] {
        let plan = plan_for(path);
        assert_eq!(plan["mode"], "affected", "{path}");
        let ids: Vec<_> = plan["selected"]
            .as_array()
            .unwrap()
            .iter()
            .map(|node| node["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            if path == "README.md" {
                vec!["analyzers", "release-contracts", "security"]
            } else {
                vec!["analyzers", "security"]
            },
            "{path}"
        );
    }
}

#[test]
fn scripts_and_workflows_select_their_consumers() {
    for path in [
        "scripts/release-performance.mjs",
        ".github/workflows/release.yml",
    ] {
        let plan = plan_for(path);
        assert_eq!(plan["mode"], "affected");
        for id in ["analyzers", "security", "release-contracts"] {
            assert!(selected(&plan, id), "{path}: missing {id}");
        }
        assert_eq!(selected(&plan, "rust"), path.starts_with(".github/"));
        assert!(!selected(&plan, "site-browser"));
        assert!(!selected(&plan, "action"));
    }
}

#[test]
fn site_scope_runs_the_browser_suite_without_the_cli() {
    let plan = plan_for("apps/site/src/content/docs/commands.md");
    assert_eq!(plan["mode"], "affected");
    assert!(selected(&plan, "site-build"));
    assert!(selected(&plan, "site-browser"));
    assert!(!selected(&plan, "rust"));
    assert!(!selected(&plan, "action"));
}

#[test]
fn an_unclassified_path_selects_complete_gate() {
    for path in [
        "new-directory/file.txt",
        "packages/new/index.ts",
        "quality.yml",
    ] {
        assert_eq!(plan_for(path)["mode"], "full", "{path}");
    }
}

#[test]
fn rust_scope_retains_real_playground_validation() {
    for path in [
        "crates/quality-cli/src/tools.rs",
        "crates/quality-cli/src/commit_rules/rules.rs",
        "crates/quality-cli-alias/src/main.rs",
        "quality-readiness.json",
        // deploy_repository.rs embeds these workspace manifests at compile time.
        "apps/site/package.json",
        "packages/action/package.json",
    ] {
        let plan = plan_for(path);
        assert_eq!(plan["mode"], "affected", "{path}");
        for id in ["rust", "playground", "analyzers"] {
            assert!(selected(&plan, id), "{path}: missing {id}");
        }
    }
}

#[test]
fn every_shared_schema_and_planner_change_selects_complete_gate() {
    for path in [
        "apps/site/public/quality-doctor.schema.json",
        "apps/site/public/quality-ci-plan.schema.json",
        "apps/site/public/quality-local-ci.schema.json",
        "apps/site/public/quality-repositories.schema.json",
        "crates/quality-cli/src/impact.rs",
    ] {
        let plan = plan_for(path);
        assert_eq!(plan["mode"], "full", "{path}");
        assert!(selected(&plan, "rust"));
        assert!(selected(&plan, "site-browser"));
        assert!(selected(&plan, "action-dist"));
        assert!(selected(&plan, "playground"));
    }
}

#[test]
fn incremental_ci_workspace_fixture_matches_the_cli() {
    let graph = include_str!("../../../scripts/fixtures/workspace-impact.json");
    for (path, expected) in [
        ("tests/mobile.ts", vec!["audit", "browser", "build", "site"]),
        ("crates/main.rs", vec!["audit", "build", "cli"]),
        ("notes/a.md", vec!["audit"]),
        (
            "pnpm-lock.yaml",
            vec!["audit", "browser", "build", "cli", "site"],
        ),
    ] {
        let plan = plan_with_graph(path, graph);
        let mut actual: Vec<_> = plan["selected"]
            .as_array()
            .unwrap()
            .iter()
            .map(|node| node["id"].as_str().unwrap())
            .collect();
        actual.sort_unstable();
        assert_eq!(actual, expected, "{path}");
    }
}
