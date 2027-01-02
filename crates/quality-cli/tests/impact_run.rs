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
    fs::write(root.join(".gitignore"), "*.log\nbuilt.txt\ndist/\n").unwrap();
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
        text.contains("Impact run: affected (3 selected, 1 skipped by the plan)"),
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
            "--format",
            "json",
        ],
    );
    assert!(verified.status.success(), "{verified:?}");
    // The policy, plan, and results stay at version 1; the verification report is version 2.
    let verification: Value = serde_json::from_slice(&verified.stdout).unwrap();
    assert_eq!(verification["schema_version"], 2);
    assert_eq!(verification["ok"], true);
    assert_eq!(verification["passed"], true);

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
        &[
            "impact",
            "run",
            "--base",
            &base,
            "--no-cache",
            "--format",
            "json",
        ],
    );
    assert!(uncached.status.success(), "{uncached:?}");
    let report: Value = serde_json::from_slice(&uncached.stdout).unwrap();
    assert_eq!(report["summary"]["passed"], 3);
    assert_eq!(runs(root, "lint.log"), 2, "--no-cache runs a fresh check");
}

#[test]
fn impact_rechecks_git_selections_but_reuses_file_only_passes() {
    let (temporary, base) = repository(json!({
        "staged": {"command": "sh", "args": ["-c", "echo run >> staged.log", "check", "--staged"], "inputs": ["app/"]},
        "changed": {"command": "sh", "args": ["-c", "echo run >> changed.log", "check", "--changed=HEAD"], "inputs": ["app/"]},
        "since": {"command": "sh", "args": ["-c", "echo run >> since.log", "check", "--since", "HEAD"], "inputs": ["app/"]},
        "since_joined": {"command": "sh", "args": ["-c", "echo run >> since_joined.log", "check", "--since=HEAD"], "inputs": ["app/"]},
        "sincere": {"command": "sh", "args": ["-c", "echo run >> sincere.log", "check", "--sincere"], "inputs": ["app/"]},
        "ordinary": node(shell("echo run >> ordinary.log"), json!({"inputs": ["app/"]}))
    }));
    let root = temporary.path();
    for _ in 0..2 {
        let output = quality(root, &["impact", "run", "--base", &base, "--cache"]);
        assert!(output.status.success(), "{output:?}");
    }
    assert_eq!(runs(root, "staged.log"), 2);
    assert_eq!(runs(root, "changed.log"), 2);
    assert_eq!(runs(root, "since.log"), 2);
    assert_eq!(runs(root, "since_joined.log"), 2);
    assert_eq!(
        runs(root, "sincere.log"),
        1,
        "a similar flag keeps the cache"
    );
    assert_eq!(runs(root, "ordinary.log"), 1);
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
fn impact_no_cache_overrides_v6_reuse_without_populating_the_cache() {
    let (temporary, _) = repository(json!({
        "lint": node(shell("echo run >> lint.log"), json!({"inputs": ["app/"]}))
    }));
    let root = temporary.path();
    let run = |extra: &[&str]| {
        isolated_command(env!("CARGO_BIN_EXE_quality"))
            .env_remove("QUALITY_CACHE_DIR")
            .env_remove("QUALITY_CACHE_SALT")
            .arg("--root")
            .arg(root)
            .args(["impact", "run", "--full"])
            .args(extra)
            .output()
            .unwrap()
    };
    for (args, count) in [
        (&["--no-cache"][..], 1),
        (&[][..], 2),
        (&[][..], 2),
        (&["--no-cache"][..], 3),
        (&["--results", "results.json"][..], 4),
        (&["--results", "results.json"][..], 5),
    ] {
        let output = run(args);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(runs(root, "lint.log"), count);
    }
    assert_eq!(run(&["--cache", "--no-cache"]).status.code(), Some(2));
    assert_eq!(runs(root, "lint.log"), 5);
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

fn v6_full_run(root: &Path) -> Output {
    isolated_command(env!("CARGO_BIN_EXE_quality"))
        .env("QUALITY_AGENT", "0")
        .env_remove("GITHUB_ACTIONS")
        .env_remove("QUALITY_CACHE_DIR")
        .env_remove("QUALITY_CACHE_SALT")
        .arg("--root")
        .arg(root)
        .args(["impact", "run", "--full"])
        .output()
        .unwrap()
}

#[test]
fn nodes_with_outputs_always_run_and_rebuild_deleted_or_stale_outputs() {
    let (temporary, _) = repository(json!({
        "build": node(
            shell("echo run >> build.log; mkdir -p dist; cat app/main.ts > dist/bundle.txt"),
            json!({"inputs": ["app/"], "outputs": ["dist/bundle.txt", "dist/bundle.txt"]})
        ),
        "lint": node(shell("echo run >> lint.log"), json!({"inputs": ["docs/"]}))
    }));
    let root = temporary.path();
    let bundle = root.join("dist/bundle.txt");
    let first_revision = git(root, &["rev-parse", "HEAD"]);

    let plan = quality(root, &["impact", "plan", "--full", "--format", "json"]);
    assert!(plan.status.success(), "{plan:?}");
    let plan: Value = serde_json::from_slice(&plan.stdout).unwrap();
    assert!(
        plan["config"]["nodes"]["lint"].get("outputs").is_none(),
        "empty outputs keep existing plan identities: {plan}"
    );
    assert_eq!(
        plan["config"]["nodes"]["build"]["outputs"],
        json!(["dist/bundle.txt"])
    );

    for _ in 0..2 {
        let output = v6_full_run(root);
        assert!(output.status.success(), "{output:?}");
    }
    assert_eq!(
        runs(root, "build.log"),
        2,
        "a node with outputs is not reused"
    );
    assert_eq!(
        runs(root, "lint.log"),
        1,
        "input-only nodes still reuse passes"
    );

    fs::remove_file(&bundle).unwrap();
    let rebuilt = v6_full_run(root);
    assert!(rebuilt.status.success(), "{rebuilt:?}");
    assert!(bundle.is_file(), "a deleted output must be rebuilt");
    assert_eq!(runs(root, "build.log"), 3);

    fs::write(root.join("app/main.ts"), "export const next = 2;\n").unwrap();
    git(root, &["commit", "--quiet", "-am", "Next"]);
    assert!(v6_full_run(root).status.success());
    git(root, &["checkout", "--quiet", "--detach", &first_revision]);
    let switched = v6_full_run(root);
    assert!(switched.status.success(), "{switched:?}");
    assert_eq!(
        fs::read_to_string(&bundle).unwrap(),
        "export {};\n",
        "an output from another revision must not survive a cache hit"
    );
    assert_eq!(runs(root, "build.log"), 5);
    assert_eq!(runs(root, "lint.log"), 1);
}

#[test]
fn a_successful_node_that_skips_a_declared_output_fails() {
    let (temporary, _) = repository(json!({
        "build": node(
            shell("echo run >> build.log"),
            json!({"inputs": ["app/"], "outputs": ["dist/bundle.txt"]})
        ),
        "test": node(shell("echo run >> test.log"), json!({"depends_on": ["build"]}))
    }));
    let root = temporary.path();
    for expected in 1..=2 {
        let output = quality(
            root,
            &[
                "impact",
                "run",
                "--full",
                "--cache",
                "--plan",
                "plan.json",
                "--results",
                "results.json",
            ],
        );
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(runs(root, "build.log"), expected);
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
    }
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
fn a_failed_artifact_write_leaves_no_commit_bound_cache_entry() {
    for broken in ["--plan", "--results"] {
        let (temporary, _) = repository(json!({
            "lint": node(shell("echo run >> lint.log"), json!({"inputs": ["app/"]}))
        }));
        let root = temporary.path();
        let run = |plan: &str, results: &str| {
            quality(
                root,
                &[
                    "impact",
                    "run",
                    "--full",
                    "--cache",
                    "--plan",
                    plan,
                    "--results",
                    results,
                ],
            )
        };
        // An empty directory is invisible to Git but cannot be replaced by a file.
        fs::create_dir(root.join("occupied")).unwrap();
        let failed = if broken == "--plan" {
            run("occupied", "results.json")
        } else {
            run("plan.json", "occupied")
        };
        assert_eq!(failed.status.code(), Some(2), "{failed:?}");
        assert_eq!(runs(root, "lint.log"), 1);
        let retry = run("plan.json", "results.json");
        assert!(retry.status.success(), "{retry:?}");
        assert_eq!(runs(root, "lint.log"), 2, "{broken} failed to write");
        let cached = run("plan.json", "results.json");
        assert!(cached.status.success(), "{cached:?}");
        assert_eq!(runs(root, "lint.log"), 2);
    }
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
        &["--plan", "run.json", "--results", "missing/../run.json"][..],
        &["--plan", "new/run.json", "--results", "new/sub/../run.json"][..],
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
    assert!(!root.join("missing").exists());
    assert!(!root.join("new").exists());

    // New and existing untracked artifacts stay valid destinations.
    fs::write(root.join("results.json"), "{}").unwrap();
    let output = attested_run(root);
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn nested_projects_protect_tracked_destinations_beyond_their_root() {
    let (temporary, _) = repository(json!({"test": shell("echo ran >> test.log")}));
    let root = temporary.path();
    let project = root.join("app");
    git(
        root,
        &["mv", "quality-impact.json", "app/quality-impact.json"],
    );
    git(root, &["commit", "--quiet", "-m", "Nested project"]);
    let guide = root.join("docs/guide.md");
    fs::write(&guide, "uncommitted edits\n").unwrap();

    for (flag, path) in [
        ("--results", "../docs/guide.md"),
        ("--plan", guide.to_str().unwrap()),
        ("--plan", "../docs/GUIDE.md"),
    ] {
        // The uppercase spelling aliases the tracked guide only on a
        // case-insensitive filesystem.
        if !project.join(path).exists() {
            continue;
        }
        let output = quality(&project, &["impact", "run", "--full", flag, path]);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("tracked by Git"));
        assert_eq!(fs::read_to_string(&guide).unwrap(), "uncommitted edits\n");
        assert_eq!(runs(&project, "test.log"), 0);
    }

    let external = tempfile::tempdir().unwrap();
    let results = external.path().join("reports/results.json");
    for command in ["run", "verify"] {
        let mut arguments = vec!["impact", command];
        if command == "run" {
            arguments.push("--full");
        }
        arguments.extend([
            "--plan",
            "../plan.json",
            "--results",
            results.to_str().unwrap(),
        ]);
        let output = quality(&project, &arguments);
        assert!(output.status.success(), "{output:?}");
    }
}

#[test]
fn artifact_writes_protect_the_tracked_symlink_itself() {
    let (temporary, _) = repository(json!({"test": shell("echo ran >> test.log")}));
    let root = temporary.path();
    let link = root.join("results.json");
    fs::write(root.join("built.txt"), "existing\n").unwrap();
    std::os::unix::fs::symlink("built.txt", &link).unwrap();
    git(root, &["add", "results.json"]);
    git(root, &["commit", "--quiet", "-m", "Tracked link"]);
    let output = attested_run(root);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("tracked by Git"));
    if root.join("RESULTS.json").is_symlink() {
        let output = quality(
            root,
            &["impact", "run", "--full", "--results", "RESULTS.json"],
        );
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("tracked by Git"));
    }
    assert_eq!(fs::read_link(link).unwrap(), Path::new("built.txt"));
    assert_eq!(runs(root, "test.log"), 0);
}

#[test]
fn new_artifacts_respect_the_case_sensitivity_of_their_filesystem() {
    let (temporary, _) = repository(json!({"test": shell("echo ran >> test.log")}));
    let root = temporary.path();
    let output = quality(
        root,
        &[
            "impact",
            "run",
            "--full",
            "--plan",
            "plan.json",
            "--results",
            "PLAN.json",
        ],
    );
    if root.join("QUALITY-IMPACT.JSON").is_file() {
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("same file"));
        assert_eq!(runs(root, "test.log"), 0);
        assert!(!root.join("plan.json").exists());
    } else {
        assert!(output.status.success(), "{output:?}");
        let verified = quality(
            root,
            &[
                "impact",
                "verify",
                "--plan",
                "plan.json",
                "--results",
                "PLAN.json",
            ],
        );
        assert!(verified.status.success(), "{verified:?}");
    }
}

#[test]
fn a_node_cannot_redirect_an_artifact_into_tracked_source() {
    let (temporary, _) = repository(json!({"test": shell("ln -s docs report.log")}));
    let root = temporary.path();
    let output = quality(
        root,
        &[
            "impact",
            "run",
            "--full",
            "--results",
            "report.log/guide.md",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("tracked by Git"));
    assert_eq!(
        fs::read_to_string(root.join("docs/guide.md")).unwrap(),
        "guide\n"
    );
}

#[test]
fn plan_accepts_a_schema_key_and_writes_github_outputs() {
    let (temporary, base) = repository(json!({
        "build": node(shell("true"), json!({"inputs": ["app/"]})),
        "docs": node(shell("true"), json!({"inputs": ["docs/"]}))
    }));
    let root = temporary.path();
    let mut config: Value =
        serde_json::from_str(&fs::read_to_string(root.join("quality-impact.json")).unwrap())
            .unwrap();
    config["$schema"] = json!("https://quality.santi020k.com/quality-impact.schema.json");
    fs::write(root.join("quality-impact.json"), config.to_string()).unwrap();
    git(root, &["commit", "--quiet", "-am", "Schema"]);

    let output_file = root.join("github-output");
    let output = isolated_command(env!("CARGO_BIN_EXE_quality"))
        .env("QUALITY_AGENT", "0")
        .env("GITHUB_OUTPUT", &output_file)
        .arg("--root")
        .arg(root)
        .args([
            "impact",
            "plan",
            "--base",
            &base,
            "--format",
            "json",
            "--github-output",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(plan["config"].get("$schema").is_none(), "{plan}");
    let written = fs::read_to_string(output_file).unwrap();
    // The policy itself changed, so every node runs.
    assert!(written.contains("any=true\n"), "{written}");
    assert!(written.contains("build=true\n"), "{written}");

    // A node named like a summary output would overwrite it.
    config["nodes"]["any"] = config["nodes"]["docs"].clone();
    fs::write(root.join("quality-impact.json"), config.to_string()).unwrap();
    let output = isolated_command(env!("CARGO_BIN_EXE_quality"))
        .env("QUALITY_AGENT", "0")
        .env("GITHUB_OUTPUT", root.join("colliding-output"))
        .arg("--root")
        .arg(root)
        .args(["impact", "plan", "--full", "--github-output"])
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("the impact node ID `any` would overwrite the `any` output"),
        "{output:?}"
    );
    assert!(!root.join("colliding-output").exists());

    let missing = quality(
        root,
        &["impact", "plan", "--full", "--config", "missing.json"],
    );
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("missing.json does not exist"),
        "{missing:?}"
    );
}

#[test]
fn release_validation_keeps_failed_attempts_and_limits_scope() {
    let script = r#"if test -e first.log; then status=passed; else touch first.log; status=failed; fi
printf '{"test":"watch","status":"%s"}\n' "$status" > "$QUALITY_TEST_RESULTS"
test "$status" = passed"#;
    let (repo, base) = repository(json!({
        "unit":node(shell(script),json!({"inputs":["app/"]})),
        "docs":node(shell("touch unexpected.log"),json!({"inputs":["docs/"]}))
    }));
    let root = repo.path();
    let args = [
        "release",
        "validate",
        "--base",
        &base,
        "--config",
        "quality-impact.json",
        "--repeat",
        "2",
        "--history",
        "history.log",
        "--environment",
        "linux",
        "--format",
        "json",
    ];
    let result = quality(root, &args);
    assert_eq!(
        result.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let value: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(value["ok"], false);
    // Each attempt records the reporter row and the command's own `[command]` row.
    assert_eq!(value["samples"], 4);
    assert!(!root.join("unexpected.log").exists());
    let flaky = quality(
        root,
        &[
            "ci",
            "flaky",
            "--history",
            "history.log",
            "--format",
            "json",
        ],
    );
    assert_eq!(flaky.status.code(), Some(1));
    let value: Value = serde_json::from_slice(&flaky.stdout).unwrap();
    assert_eq!(value["counts"]["flaky"], 2);
    assert_eq!(value["flaky"][0]["test"], "[command]");
    assert_eq!(value["flaky"][1]["test"], "watch");
    let history = fs::read(root.join("history.log")).unwrap();
    assert!(!quality(root, &args).status.success());
    assert_eq!(history, fs::read(root.join("history.log")).unwrap());
}

#[test]
fn release_validation_records_a_failed_command_beside_passing_tests() {
    let script = r#"printf '{"test":"watch","status":"passed"}\n' > "$QUALITY_TEST_RESULTS"
if test -e first.log; then exit 0; fi
touch first.log
exit 1"#;
    let (repo, base) = repository(json!({
        "unit":node(shell(script),json!({"inputs":["app/"]}))
    }));
    let root = repo.path();
    let result = quality(
        root,
        &[
            "release",
            "validate",
            "--base",
            &base,
            "--config",
            "quality-impact.json",
            "--repeat",
            "2",
            "--history",
            "history.log",
            "--environment",
            "linux",
            "--format",
            "json",
        ],
    );
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    let value: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(value["ok"], false, "{value}");
    assert_eq!(value["samples"], 4, "{value}");
    let flaky = quality(
        root,
        &[
            "ci",
            "flaky",
            "--history",
            "history.log",
            "--format",
            "json",
        ],
    );
    assert_eq!(flaky.status.code(), Some(1), "{flaky:?}");
    let value: Value = serde_json::from_slice(&flaky.stdout).unwrap();
    assert_eq!(value["counts"]["flaky"], 1, "{value}");
    assert_eq!(value["flaky"].as_array().unwrap().len(), 1, "{value}");
    assert_eq!(value["flaky"][0]["test"], "[command]", "{value}");
    assert_eq!(value["flaky"][0]["suite"], "unit", "{value}");
}

#[test]
fn release_validation_rejects_invalid_records_and_checkout_changes() {
    for script in [
        r#"echo invalid > "$QUALITY_TEST_RESULTS""#,
        "touch surprise.ts",
    ] {
        let (repo, _) = repository(json!({"unit":node(shell(script),json!({"inputs":["app/"]}))}));
        let result = quality(
            repo.path(),
            &[
                "release",
                "validate",
                "--full",
                "--config",
                "quality-impact.json",
                "--history",
                "history.log",
                "--environment",
                "linux",
            ],
        );
        assert!(!result.status.success());
        assert!(!repo.path().join("history.log").exists());
    }
}

#[test]
fn validation_preserves_reporter_causes_and_records_runner_timeouts() {
    let script = r#"echo '{"test":"check","status":"failed","cause":"assertion"}' > "$QUALITY_TEST_RESULTS"
sleep 12"#;
    let (repo, base) = repository(json!({
        "unit":node(shell(script),json!({"inputs":["app/"]}))
    }));
    let args = [
        "release",
        "validate",
        "--base",
        &base,
        "--config",
        "quality-impact.json",
        "--timeout-seconds",
        "1",
        "--repeat",
        "1",
        "--history",
        "history.log",
        "--environment",
        "linux",
        "--format",
        "json",
    ];
    let output = quality(repo.path(), &args);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report = quality(
        repo.path(),
        &[
            "ci",
            "flaky",
            "--history",
            "history.log",
            "--format",
            "json",
        ],
    );
    assert_eq!(report.status.code(), Some(1), "{report:?}");
    let value: Value = serde_json::from_slice(&report.stdout).unwrap();
    assert_eq!(
        value["failures"][0]["classification"], "assertion",
        "{value}"
    );
    assert_eq!(
        value["infrastructure"][0]["evidence"][0]["cause"], "timeout",
        "{value}"
    );
}

#[test]
fn v6_retries_only_failed_or_changed_checks_and_keeps_release_evidence_fresh() {
    let (temporary, _) = repository(json!({
        "source": node(shell("echo run >> source.log"), json!({"inputs": ["app/"]})),
        "retry": node(shell("echo run >> retry.log; test -f ready.log"), json!({"inputs": ["docs/"]})),
        "audit": node(shell("echo run >> audit.log"), json!({"inputs": ["app/"], "always": true})),
        "opaque": shell("echo run >> opaque.log")
    }));
    let root = temporary.path();
    let run = |args: &[&str]| {
        isolated_command(env!("CARGO_BIN_EXE_quality"))
            .env_remove("QUALITY_CACHE_DIR")
            .env_remove("QUALITY_CACHE_SALT")
            .arg("--root")
            .arg(root)
            .args(["impact", "run", "--full"])
            .args(args)
            .output()
            .unwrap()
    };
    assert_eq!(run(&[]).status.code(), Some(1));
    fs::write(root.join("ready.log"), "").unwrap();
    for _ in 0..2 {
        let out = run(&[]);
        assert!(out.status.success(), "{out:?}");
    }
    assert_eq!(runs(root, "source.log"), 1);
    assert_eq!(runs(root, "retry.log"), 2);
    assert_eq!(runs(root, "audit.log"), 3);
    assert_eq!(runs(root, "opaque.log"), 3);
    fs::write(root.join("app/main.ts"), "export const update = 2;").unwrap();
    git(root, &["commit", "-am", "Change source"]);
    assert!(run(&[]).status.success());
    assert_eq!(runs(root, "source.log"), 2);
    assert_eq!(runs(root, "retry.log"), 2);

    for expected in 3..=4 {
        let out = run(&["--results", "results.json"]);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(runs(root, "source.log"), expected);
    }
}
