//! `quality impact run` executes the plan that `impact plan` computes.

#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};

fn isolated_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    // A parent Git hook's repository selectors must not escape this fixture.
    for variable in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
    ] {
        command.env_remove(variable);
    }
    command
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = isolated_command("git")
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

fn quality(root: &Path, args: &[&str]) -> Output {
    isolated_command(env!("CARGO_BIN_EXE_quality"))
        .env("QUALITY_AGENT", "0")
        .arg("--root")
        .arg(root)
        .args(args)
        .env_remove("GITHUB_ACTIONS")
        .env_remove("QUALITY_CACHE_DIR")
        .env_remove("QUALITY_CACHE_SALT")
        .output()
        .unwrap()
}

fn shell(script: &str) -> Value {
    json!({"command": "sh", "args": ["-c", script]})
}

fn node(mut base: Value, extra: Value) -> Value {
    base.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    base
}

/// Commits a policy, then a change under `app/`, and returns the base revision.
fn repository(nodes: Value) -> (tempfile::TempDir, String) {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    git(root, &["init", "--quiet"]);
    git(root, &["config", "user.name", "Impact tests"]);
    git(root, &["config", "user.email", "impact@example.invalid"]);
    fs::write(
        root.join("quality-impact.json"),
        json!({
            "schema_version": 1,
            "global_inputs": ["quality-impact.json", ".gitignore"],
            "nodes": nodes
        })
        .to_string(),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "*.log\nbuilt.txt\n").unwrap();
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(root.join("docs/guide.md"), "guide\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "--quiet", "-m", "Policy"]);
    let base = git(root, &["rev-parse", "HEAD"]);
    fs::create_dir_all(root.join("app")).unwrap();
    fs::write(root.join("app/main.ts"), "export {};\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "--quiet", "-m", "Change"]);
    (temporary, base)
}

fn runs(root: &Path, log: &str) -> usize {
    fs::read_to_string(root.join(log))
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

#[test]
fn runs_selected_nodes_in_order_and_produces_verifiable_results() {
    let (temporary, base) = repository(json!({
        "build": node(shell("echo run >> build.log; touch built.txt"), json!({"inputs": ["app/"]})),
        "test": node(shell("test -f built.txt"), json!({"depends_on": ["build"]})),
        "lint": node(shell("echo run >> lint.log"), json!({"inputs": ["app/"]})),
        "docs": node(shell("echo run >> docs.log"), json!({"inputs": ["docs/"]}))
    }));
    let root = temporary.path();
    let arguments = [
        "impact",
        "run",
        "--base",
        &base,
        "--cache",
        "--plan",
        "plan.json",
        "--results",
        "results.json",
    ];
    let first = quality(root, &arguments);
    assert!(first.status.success(), "{first:?}");
    let text = String::from_utf8_lossy(&first.stdout);
    assert!(
        text.contains("Impact run: Affected (3 selected, 1 skipped by the plan)"),
        "{text}"
    );
    assert!(text.contains("Time: "), "{text}");
    assert_eq!(runs(root, "docs.log"), 0, "unaffected nodes do not run");

    let results: Value =
        serde_json::from_slice(&fs::read(root.join("results.json")).unwrap()).unwrap();
    assert_eq!(results["results"].as_array().unwrap().len(), 3);
    assert!(
        results["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|result| result["status"] == "passed" && result["exit_code"] == 0)
    );
    let verified = quality(
        root,
        &[
            "impact",
            "verify",
            "--plan",
            "plan.json",
            "--results",
            "results.json",
        ],
    );
    assert!(verified.status.success(), "{verified:?}");

    let second = quality(root, &arguments);
    assert!(second.status.success(), "{second:?}");
    let text = String::from_utf8_lossy(&second.stdout);
    assert!(text.contains("(1 cached)"), "{text}");
    assert_eq!(
        runs(root, "lint.log"),
        1,
        "an unchanged node reuses its pass"
    );
    assert_eq!(
        runs(root, "build.log"),
        2,
        "a node whose dependent must run is executed again"
    );

    let uncached = quality(
        root,
        &["impact", "run", "--base", &base, "--format", "json"],
    );
    assert!(uncached.status.success(), "{uncached:?}");
    let report: Value = serde_json::from_slice(&uncached.stdout).unwrap();
    assert_eq!(report["summary"]["passed"], 3);
    assert_eq!(runs(root, "lint.log"), 2, "the cache is opt-in");
}

#[test]
fn a_failed_node_skips_its_dependents_and_cannot_be_verified() {
    let (temporary, base) = repository(json!({
        "build": node(shell("exit 1"), json!({"inputs": ["app/"]})),
        "test": node(shell("echo run >> test.log"), json!({"depends_on": ["build"]}))
    }));
    let root = temporary.path();
    let output = quality(
        root,
        &[
            "impact",
            "run",
            "--base",
            &base,
            "--plan",
            "plan.json",
            "--results",
            "results.json",
        ],
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(runs(root, "test.log"), 0);
    let results: Value =
        serde_json::from_slice(&fs::read(root.join("results.json")).unwrap()).unwrap();
    assert_eq!(
        results["results"],
        json!([
            {"id": "build", "status": "failed", "exit_code": null},
            {"id": "test", "status": "skipped", "exit_code": null}
        ])
    );
    let verified = quality(
        root,
        &[
            "impact",
            "verify",
            "--plan",
            "plan.json",
            "--results",
            "results.json",
        ],
    );
    assert_eq!(verified.status.code(), Some(1), "{verified:?}");
}

#[test]
fn full_runs_select_every_node_and_a_base_is_otherwise_required() {
    let (temporary, _base) = repository(json!({
        "docs": node(shell("echo run >> docs.log"), json!({"inputs": ["docs/"]})),
        "audit": node(shell("echo run >> audit.log"), json!({"always": true}))
    }));
    let root = temporary.path();
    let missing = quality(root, &["impact", "run"]);
    assert_eq!(missing.status.code(), Some(2), "{missing:?}");

    for _ in 0..2 {
        let output = quality(root, &["impact", "run", "--full", "--cache"]);
        assert!(output.status.success(), "{output:?}");
    }
    assert_eq!(runs(root, "docs.log"), 1);
    assert_eq!(runs(root, "audit.log"), 2, "always nodes are never cached");
}

#[test]
fn impact_cache_rechecks_inputs_generated_by_prerequisites() {
    let (temporary, _) = repository(json!({
        "build": node(shell("printf ready > generated.txt"), json!({"inputs": ["app/"]})),
        "test": node(shell("test -f generated.txt"), json!({
            "inputs": ["generated.txt"], "depends_on": ["build"]
        }))
    }));
    let root = temporary.path();
    let generated = root.join("generated.txt");
    let arguments = ["impact", "run", "--full", "--cache"];
    let first = quality(root, &arguments);
    assert!(first.status.success(), "{first:?}");
    fs::remove_file(&generated).unwrap();

    let rebuilt = quality(root, &arguments);
    assert!(rebuilt.status.success(), "{rebuilt:?}");
    assert!(generated.is_file(), "the missing input must be regenerated");

    let cached = quality(root, &arguments);
    assert!(cached.status.success(), "{cached:?}");
    let text = String::from_utf8_lossy(&cached.stdout);
    assert!(text.contains("(2 cached)"), "{text}");
}

fn attested_run(root: &Path) -> Output {
    quality(
        root,
        &[
            "impact",
            "run",
            "--full",
            "--plan",
            "plan.json",
            "--results",
            "results.json",
        ],
    )
}

fn assert_no_bound_artifacts(root: &Path, output: &Output) {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(!root.join("results.json").exists());
    assert!(!root.join("plan.json").exists());
}

#[test]
fn dirty_source_cannot_produce_results_for_the_committed_failing_script() {
    let (temporary, _) = repository(json!({"test": shell("sh test.sh")}));
    let root = temporary.path();
    fs::write(root.join("test.sh"), "exit 1\n").unwrap();
    git(root, &["add", "test.sh"]);
    git(root, &["commit", "--quiet", "-m", "Failing script"]);
    fs::write(root.join("test.sh"), "echo ran >> test.log; exit 0\n").unwrap();
    let output = attested_run(root);
    assert_no_bound_artifacts(root, &output);
    assert_eq!(runs(root, "test.log"), 0);
    assert!(String::from_utf8_lossy(&output.stderr).contains("clean committed checkout"));
    // Dirty local checks remain useful, but do not claim a committed result.
    let local = quality(root, &["impact", "run", "--full"]);
    assert!(local.status.success(), "{local:?}");
    assert_eq!(runs(root, "test.log"), 1);
}

#[test]
fn results_require_the_planned_head_before_execution() {
    let (temporary, base) = repository(json!({"test": shell("echo ran >> test.log")}));
    let root = temporary.path();
    let output = quality(
        root,
        &[
            "impact",
            "run",
            "--full",
            "--head",
            &base,
            "--plan",
            "plan.json",
            "--results",
            "results.json",
        ],
    );
    assert_no_bound_artifacts(root, &output);
    assert_eq!(runs(root, "test.log"), 0);
    assert!(String::from_utf8_lossy(&output.stderr).contains("HEAD does not match"));
}

#[test]
fn hidden_tracked_edits_cannot_produce_results() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let (temporary, _) = repository(json!({"test": shell("echo ran >> test.log")}));
        let root = temporary.path();
        git(root, &["update-index", flag, "app/main.ts"]);
        fs::write(root.join("app/main.ts"), "changed\n").unwrap();
        let output = attested_run(root);
        assert_no_bound_artifacts(root, &output);
        assert_eq!(runs(root, "test.log"), 0);
        assert!(String::from_utf8_lossy(&output.stderr).contains("index flags"));
    }
}

#[test]
fn commands_that_change_source_or_head_cannot_emit_bound_results() {
    for command in [
        "echo changed >> app/main.ts",
        "echo new > untracked.ts",
        "git commit --quiet --allow-empty -m Command",
    ] {
        let (temporary, _) = repository(json!({"test": shell(command)}));
        let root = temporary.path();
        let output = attested_run(root);
        assert_no_bound_artifacts(root, &output);
    }
}

#[test]
fn refused_results_leave_no_reusable_cached_pass() {
    // The node passes, but edits a tracked file outside its declared inputs,
    // so its cache key stays stable while the checkout no longer matches.
    let (temporary, _) = repository(json!({
        "lint": node(
            shell("echo run >> lint.log; echo edit >> docs/guide.md"),
            json!({"inputs": ["app/"]})
        )
    }));
    let root = temporary.path();
    let arguments = [
        "impact",
        "run",
        "--full",
        "--cache",
        "--plan",
        "plan.json",
        "--results",
        "results.json",
    ];
    let refused = quality(root, &arguments);
    assert_no_bound_artifacts(root, &refused);
    git(root, &["checkout", "--quiet", "--", "docs/guide.md"]);

    let again = quality(root, &arguments);
    assert_no_bound_artifacts(root, &again);
    assert_eq!(
        runs(root, "lint.log"),
        2,
        "a refused run must not cache the pass it could not attest"
    );
}

#[test]
fn local_runs_cannot_seed_passes_for_commit_bound_runs() {
    let (temporary, _) = repository(json!({
        "lint": node(shell("echo run >> lint.log"), json!({"inputs": ["app/"]}))
    }));
    let root = temporary.path();
    // A local run may read unrelated edits, so its pass cannot vouch for a commit.
    fs::write(root.join("docs/guide.md"), "draft\n").unwrap();
    let local = quality(root, &["impact", "run", "--full", "--cache"]);
    assert!(local.status.success(), "{local:?}");
    git(root, &["checkout", "--quiet", "--", "docs/guide.md"]);

    let bound = [
        "impact",
        "run",
        "--full",
        "--cache",
        "--plan",
        "plan.json",
        "--results",
        "results.json",
    ];
    let first = quality(root, &bound);
    assert!(first.status.success(), "{first:?}");
    assert_eq!(runs(root, "lint.log"), 2, "the local pass is not reused");
    fs::remove_file(root.join("plan.json")).unwrap();
    fs::remove_file(root.join("results.json")).unwrap();

    let second = quality(root, &bound);
    assert!(second.status.success(), "{second:?}");
    assert_eq!(runs(root, "lint.log"), 2, "a commit-bound pass is reused");
}

#[test]
fn artifacts_cannot_replace_tracked_files_or_each_other() {
    let (temporary, _) = repository(json!({"test": shell("echo ran >> test.log")}));
    let root = temporary.path();
    let policy = fs::read(root.join("quality-impact.json")).unwrap();
    for arguments in [
        &["--results", "quality-impact.json"][..],
        &["--plan", "docs/guide.md"][..],
        &["--plan", "run.json", "--results", "./run.json"][..],
    ] {
        let mut command = vec!["impact", "run", "--full"];
        command.extend(arguments);
        let output = quality(root, &command);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
        assert_eq!(
            runs(root, "test.log"),
            0,
            "{arguments:?} must fail before running"
        );
    }
    assert_eq!(fs::read(root.join("quality-impact.json")).unwrap(), policy);
    assert_eq!(
        fs::read_to_string(root.join("docs/guide.md")).unwrap(),
        "guide\n"
    );
    assert!(!root.join("run.json").exists());

    // New and existing untracked artifacts stay valid destinations.
    fs::write(root.join("results.json"), "{}").unwrap();
    let output = attested_run(root);
    assert!(output.status.success(), "{output:?}");
}
