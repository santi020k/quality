//! The `deploy` section of this repository's own quality.yml, which
//! .github/workflows/deploy-site.yml runs after a verified release.

use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

/// What the deploy job's sparse checkout holds, and what the plan reads.
const FILES: [(&str, &str); 9] = [
    ("quality.yml", include_str!("../../../quality.yml")),
    ("turbo.json", include_str!("../../../turbo.json")),
    (
        "pnpm-workspace.yaml",
        include_str!("../../../pnpm-workspace.yaml"),
    ),
    ("package.json", include_str!("../../../package.json")),
    ("wrangler.jsonc", include_str!("../../../wrangler.jsonc")),
    (
        "apps/site/package.json",
        include_str!("../../../apps/site/package.json"),
    ),
    (
        "crates/quality-cli/package.json",
        include_str!("../package.json"),
    ),
    (
        "crates/quality-cli/turbo.json",
        include_str!("../turbo.json"),
    ),
    (
        "packages/action/package.json",
        include_str!("../../../packages/action/package.json"),
    ),
];

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.hooksPath="])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn change(root: &Path, path: &str) -> String {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text = fs::read_to_string(&path).unwrap_or_default();
    // Manifests are read, so they stay valid JSON.
    let text = if path
        .extension()
        .is_some_and(|extension| extension == "json")
    {
        text.replacen('{', "{\n  \"changed\": true,", 1)
    } else {
        text + "\nChanged\n"
    };
    fs::write(path, text).unwrap();
    git(root, &["add", "--all"]);
    git(root, &["commit", "--quiet", "--message", "Change"]);
    git(root, &["rev-parse", "HEAD"])
}

fn repository() -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    for (path, text) in FILES {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    git(root, &["init", "--quiet", "--initial-branch", "main"]);
    git(root, &["add", "--all"]);
    git(root, &["commit", "--quiet", "--message", "Deployed"]);
    directory
}

fn quality_json(root: &Path, command: &[&str], args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_quality"))
        .env("QUALITY_AGENT", "0")
        .env_remove("GITHUB_OUTPUT")
        .arg("--root")
        .arg(root)
        .args(command)
        .args(["--format", "json"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn plan(root: &Path, args: &[&str]) -> Value {
    quality_json(root, &["deploy", "plan", "--target", "site"], args)
}

fn deploys(root: &Path, base: &str) -> bool {
    let plan = plan(root, &["--base", base]);
    plan["targets"][0]["deploy"].as_bool().unwrap()
}

#[test]
fn documentation_deploys_the_site_and_source_changes_do_not() {
    let repository = repository();
    let root = repository.path();
    let deployed = git(root, &["rev-parse", "HEAD"]);
    for path in [
        "apps/site/src/content/docs/deployments.md",
        "apps/site/src/pages/index.astro",
        "apps/site/public/quality.schema.json",
        "apps/site/scripts/external-links.mjs",
        "apps/site/astro.config.mjs",
        "apps/site/package.json",
        "install.sh",
        "install.ps1",
    ] {
        change(root, path);
        assert!(deploys(root, "HEAD~1"), "{path} must deploy the site");
    }
    for path in [
        "crates/quality-cli/src/main.rs",
        "crates/quality-cli-alias/src/main.rs",
        "Cargo.toml",
        "Cargo.lock",
        "crates/quality-cli/templates/github-actions.yml",
        "quality-impact.json",
        "packages/action/src/main.ts",
        "README.md",
        ".github/workflows/ci.yml",
        "apps/site/tests/site.spec.ts",
        "apps/site/scripts/search-index.test.mjs",
        "apps/site/playwright.config.ts",
    ] {
        change(root, path);
        assert!(!deploys(root, "HEAD~1"), "{path} must not deploy the site");
    }
    // A source-only commit after documentation keeps it pending, because the plan
    // compares with the last deployment rather than with the previous push.
    let documentation = change(root, "apps/site/src/content/docs/releases.md");
    change(root, "crates/quality-cli/src/deploy/plan.rs");
    assert!(deploys(root, &deployed));
    assert!(!deploys(root, &documentation));
}

#[test]
fn the_deploy_job_needs_only_its_sparse_checkout() {
    let repository = repository();
    let plan = plan(repository.path(), &["--force"]);
    assert_eq!(plan["targets"][0]["reason"], "forced");
    assert_eq!(plan["targets"][0]["deploy"], true);
}

#[test]
fn the_site_check_reads_the_revision_that_its_step_writes() {
    let repository = repository();
    let policy = quality_json(repository.path(), &["config", "show"], &[]);
    let wrangler: Value = serde_json::from_str(FILES[4].1).unwrap();
    let site = &policy["config"]["deploy"]["targets"]["site"];
    let host = wrangler["routes"][0]["pattern"].as_str().unwrap();
    assert_eq!(
        site["check"]["revision_url"],
        format!("https://{host}/release.json")
    );
    // Quality writes `{"revision": <head>}` natively into the directory that Wrangler
    // uploads, so the live marker is the file that `revision_url` reads.
    let assets = wrangler["assets"]["directory"].as_str().unwrap();
    let file = format!("{}/release.json", assets.trim_start_matches("./"));
    assert_eq!(site["revision_file"], file.as_str());
    // It is written just before the step that publishes it, which defaults to the first.
    let steps = site["steps"].as_array().unwrap();
    let before = site["revision_before_step"].as_u64().unwrap_or(1);
    let index = usize::try_from(before - 1).unwrap();
    let publish = &steps[index];
    assert_eq!(publish["command"], "wrangler");
    assert_eq!(publish["args"][0], "deploy");
    // Wrangler reads wrangler.jsonc, and its assets path, from the repository root.
    assert!(publish["working_directory"].is_null());
    assert!(
        steps
            .iter()
            .all(|step| step["command"] != "sh" && step["command"] != "bash"),
        "the revision is written by Quality, not by a shell step"
    );
    assert_eq!(steps.last().unwrap()["args"][0], "deploy");
}
