//! `quality impact audit` replays first-parent history through the current policy.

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
        .output()
        .unwrap()
}

fn audit(root: &Path, last: &str) -> Value {
    let output = quality(
        root,
        &["impact", "audit", "--last", last, "--format", "json"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn write(root: &Path, path: &str, content: &str) {
    let target = root.join(path);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(target, content).unwrap();
}

fn commit(root: &Path, message: &str) -> String {
    git(root, &["add", "--all"]);
    git(root, &["commit", "--quiet", "-m", message]);
    git(root, &["rev-parse", "HEAD"])
}

fn init(root: &Path) {
    git(root, &["init", "--quiet"]);
    git(root, &["config", "user.name", "Impact tests"]);
    git(root, &["config", "user.email", "impact@example.invalid"]);
    git(root, &["config", "commit.gpgsign", "false"]);
}

/// A policy whose nodes never run: the audit must not execute anything.
fn policy() -> String {
    let never = |marker: &str| json!({"command": "sh", "args": ["-c", format!("touch {marker}")]});
    let mut web = never("web-ran");
    web["inputs"] = json!(["web/"]);
    web["depends_on"] = json!(["core"]);
    let mut core = never("core-ran");
    core["inputs"] = json!(["core/"]);
    let mut lint = never("lint-ran");
    lint["always"] = json!(true);
    serde_json::to_string_pretty(&json!({
        "schema_version": 1,
        "global_inputs": ["Cargo.lock"],
        "ignored_inputs": ["docs/"],
        "nodes": {"core": core, "web": web, "lint": lint}
    }))
    .unwrap()
}

/// Root, then: a web change, a lockfile alone, the lockfile with core, an undeclared
/// script, and documentation. Returns the commits, oldest first.
fn history(root: &Path) -> Vec<String> {
    init(root);
    write(root, "quality-impact.json", &policy());
    for path in ["core/a.rs", "web/a.ts", "docs/guide.md", "Cargo.lock"] {
        write(root, path, "initial\n");
    }
    let mut commits = vec![commit(root, "root")];
    write(root, "web/a.ts", "web\n");
    commits.push(commit(root, "web"));
    write(root, "Cargo.lock", "lock\n");
    commits.push(commit(root, "lock"));
    write(root, "Cargo.lock", "lock and core\n");
    write(root, "core/a.rs", "core\n");
    commits.push(commit(root, "lock and core"));
    write(root, "scripts/build.sh", "echo build\n");
    commits.push(commit(root, "script"));
    write(root, "docs/guide.md", "docs\n");
    commits.push(commit(root, "docs"));
    commits
}

fn find<'a>(items: &'a Value, key: &str, value: &str) -> &'a Value {
    items
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item[key] == value)
        .unwrap_or_else(|| panic!("no {key} {value} in {items}"))
}

#[test]
fn replays_first_parent_commits_and_ranks_full_run_triggers() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let commits = history(root);
    let report = audit(root, "50");

    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["head"], commits[5].as_str());
    assert_eq!(report["requested_commits"], 50);
    assert_eq!(report["shallow_repository"], false);
    let summary = &report["summary"];
    assert_eq!(summary["commits"], 6);
    assert_eq!(summary["compared"], 5);
    assert_eq!(summary["history_unavailable"], 1);
    assert_eq!(summary["affected"], 2);
    assert_eq!(summary["full"], 4);
    assert_eq!(summary["nodes"], 3);
    // Full: 4 × 3 nodes; web: core, web, lint; docs: lint.
    assert_eq!(summary["node_runs"], 16);
    assert_eq!(summary["possible_node_runs"], 18);
    assert_eq!(summary["full_by_cause"]["global_input"], 2);
    assert_eq!(summary["full_by_cause"]["unclassified_input"], 1);
    assert_eq!(summary["full_by_cause"]["history_unavailable"], 1);

    // Newest first; each replay compares with its first parent.
    let replayed = report["commits"].as_array().unwrap();
    let ids: Vec<&str> = replayed
        .iter()
        .map(|commit| commit["commit"].as_str().unwrap())
        .collect();
    let expected: Vec<&str> = commits.iter().rev().map(String::as_str).collect();
    assert_eq!(ids, expected);
    assert_eq!(replayed[0]["selected"], json!(["lint"]));
    assert_eq!(replayed[0]["parent"], commits[4].as_str());
    assert_eq!(replayed[4]["selected"], json!(["core", "lint", "web"]));
    assert_eq!(replayed[4]["mode"], "affected");
    let root_commit = &replayed[5];
    assert_eq!(root_commit["history"], "root");
    assert_eq!(root_commit["mode"], "full");
    assert_eq!(
        root_commit["reasons"],
        json!([{"kind": "base_unavailable"}])
    );
    assert!(root_commit.get("parent").is_none());
    // The lockfile with core: its other change alone selects core, web, and lint.
    assert_eq!(
        replayed[2]["without_triggers"],
        json!({"co_occurring_paths": 1, "mode": "affected", "selected": 3})
    );
    assert_eq!(
        replayed[3]["without_triggers"],
        json!({"co_occurring_paths": 0, "mode": "affected", "selected": 1})
    );

    let rules = &report["trigger_rules"]["items"];
    assert_eq!(rules[0]["rule"], "Cargo.lock");
    let lock = find(rules, "rule", "Cargo.lock");
    assert_eq!(lock["kind"], "global_input");
    assert_eq!(lock["full_runs"], 2);
    assert_eq!(lock["only_trigger_runs"], 1);
    assert_eq!(lock["co_occurring_runs"], 1);
    assert_eq!(lock["sole_cause_runs"], 2);
    assert_eq!(lock["co_occurring_node_runs"], 4);
    assert_eq!(lock["node_runs_at_stake"], 2);
    let scripts = find(rules, "rule", "scripts/");
    assert_eq!(scripts["kind"], "unclassified_input");
    assert_eq!(scripts["only_trigger_runs"], 1);
    assert_eq!(scripts["node_runs_at_stake"], 2);
    assert_eq!(scripts["sample_paths"], json!(["scripts/build.sh"]));
    assert_eq!(report["trigger_rules"]["omitted"], 0);

    let paths = &report["trigger_paths"]["items"];
    assert_eq!(paths[0]["path"], "Cargo.lock");
    assert_eq!(paths[0]["full_runs"], 2);
    assert_eq!(paths[0]["sole_cause_runs"], 2);

    let nodes = report["nodes"].as_array().unwrap();
    let order: Vec<&str> = nodes
        .iter()
        .map(|node| node["id"].as_str().unwrap())
        .collect();
    assert_eq!(order, ["lint", "core", "web"]);
    assert_eq!(nodes[0]["selected"], 6);
    assert_eq!(nodes[0]["always"], true);
    assert_eq!(nodes[1]["in_full"], 4);
    assert_eq!(nodes[1]["by_prerequisite"], 1);
    assert_eq!(nodes[2]["by_input"], 1);

    let inputs = &report["broad_inputs"]["items"];
    assert_eq!(inputs[0]["input"], "web/");
    assert_eq!(inputs[0]["nodes"], json!(["web"]));
    assert_eq!(inputs[0]["only_input_runs"], 1);
    assert_eq!(inputs[0]["attributable_node_runs"], 2);
    let core = find(inputs, "input", "core/");
    assert_eq!(core["matched_commits"], 1);
    assert_eq!(core["attributable_node_runs"], 0);

    let feedback = report["feedback"].as_array().unwrap();
    let kinds: Vec<&str> = feedback
        .iter()
        .map(|item| item["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["history", "global_input", "unclassified_input"]);
    assert!(
        feedback[2]["message"]
            .as_str()
            .unwrap()
            .contains("ignored_inputs only for files that no check reads")
    );

    // Read-only: no node ran, and the checkout is untouched.
    for marker in ["core-ran", "web-ran", "lint-ran"] {
        assert!(!root.join(marker).exists(), "{marker}");
    }
    assert_eq!(git(root, &["status", "--porcelain"]), "");
    // The same history gives the same report.
    assert_eq!(audit(root, "50"), report);
}

#[test]
fn bounds_the_replay_and_prints_a_readable_summary() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let commits = history(root);
    let report = audit(root, "2");
    assert_eq!(report["summary"]["commits"], 2);
    assert_eq!(report["summary"]["history_unavailable"], 0);
    assert_eq!(report["commits"][1]["commit"], commits[4].as_str());

    let output = quality(root, &["impact", "audit", "--last", "6"]);
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("Impact audit: 6 first-parent commits"),
        "{text}"
    );
    assert!(text.contains("commands are not executed"), "{text}");
    assert!(text.contains("Full-run trigger rules:"), "{text}");
    assert!(text.contains("Feedback:"), "{text}");

    for last in ["0", "501"] {
        let output = quality(
            root,
            &["impact", "audit", "--last", last, "--format", "json"],
        );
        assert!(!output.status.success(), "--last {last}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("--last must be between 1 and 500")
        );
    }
}

#[test]
fn replays_merges_against_their_first_parent_only() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    init(root);
    write(root, "quality-impact.json", &policy());
    for path in ["core/a.rs", "web/a.ts", "Cargo.lock"] {
        write(root, path, "initial\n");
    }
    let base = commit(root, "root");
    git(root, &["checkout", "--quiet", "-b", "feature"]);
    write(root, "web/a.ts", "web\n");
    commit(root, "web");
    write(root, "core/a.rs", "core\n");
    commit(root, "core");
    git(root, &["checkout", "--quiet", "-"]);
    git(
        root,
        &["merge", "--quiet", "--no-ff", "-m", "merge", "feature"],
    );
    let report = audit(root, "50");
    let replayed = report["commits"].as_array().unwrap();
    assert_eq!(replayed.len(), 2, "side-branch commits are not replayed");
    assert_eq!(replayed[0]["merge"], true);
    assert_eq!(replayed[0]["parent"], base.as_str());
    assert_eq!(replayed[0]["changed_paths"], 2);
    assert_eq!(replayed[0]["mode"], "affected");
    assert_eq!(report["summary"]["merges"], 1);
}

#[test]
fn marks_shallow_boundaries_without_fetching() {
    let temporary = tempfile::tempdir().unwrap();
    let source = temporary.path().join("source");
    fs::create_dir(&source).unwrap();
    let commits = history(&source);
    let clone = temporary.path().join("clone");
    let url = format!("file://{}", source.display());
    let output = isolated_command("git")
        .args(["clone", "--quiet", "--depth", "2", &url])
        .arg(&clone)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = audit(&clone, "50");
    assert_eq!(report["shallow_repository"], true);
    let replayed = report["commits"].as_array().unwrap();
    assert_eq!(replayed.len(), 2);
    assert_eq!(replayed[0]["history"], "compared");
    assert_eq!(replayed[1]["commit"], commits[4].as_str());
    assert_eq!(replayed[1]["history"], "shallow_boundary");
    assert_eq!(replayed[1]["mode"], "full");
    let history = &report["feedback"][0];
    assert_eq!(history["kind"], "history");
    assert!(history["message"].as_str().unwrap().contains("--deepen"));
    assert_eq!(
        git(&clone, &["rev-parse", "--is-shallow-repository"]),
        "true"
    );
}

#[test]
fn audits_a_project_below_the_repository_root() {
    let temporary = tempfile::tempdir().unwrap();
    let repository = temporary.path();
    init(repository);
    let project = repository.join("app");
    write(
        &project,
        "quality-impact.json",
        &serde_json::to_string(&json!({
            "schema_version": 1,
            "nodes": {"build": {"inputs": ["src/"], "command": "true"}}
        }))
        .unwrap(),
    );
    write(&project, "src/a.rs", "initial\n");
    write(repository, "outside.txt", "initial\n");
    commit(repository, "root");
    write(repository, "outside.txt", "changed\n");
    commit(repository, "outside");
    write(&project, "src/a.rs", "changed\n");
    commit(repository, "inside");
    let report = audit(&project, "2");
    let replayed = report["commits"].as_array().unwrap();
    assert_eq!(replayed[0]["changed_paths"], 1);
    assert_eq!(replayed[0]["selected"], json!(["build"]));
    assert_eq!(replayed[1]["changed_paths"], 0);
    assert_eq!(replayed[1]["selected"], json!([]));
    assert_eq!(replayed[1]["mode"], "affected");
    assert_eq!(report["feedback"][0]["kind"], "none");
}

#[test]
fn requires_a_committed_head() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    init(root);
    write(root, "quality-impact.json", &policy());
    let output = quality(root, &["impact", "audit", "--format", "json"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("committed HEAD"));
}

#[test]
fn optional_timing_estimates_require_complete_live_results() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    history(root);
    let mut sample = json!({"ok": true, "schema_version": 2, "results": [
        {"tool":"web","status":"passed","duration_ms":250},
        {"tool":"core","status":"passed","duration_ms":150},
        {"tool":"lint","status":"passed","duration_ms":50}
    ]});
    let args = [
        "impact",
        "audit",
        "--last",
        "1",
        "--timings",
        "report.json",
        "--format",
        "json",
    ];
    write(root, "report.json", &sample.to_string());
    let output = quality(root, &args);
    assert!(output.status.success(), "{output:?}");
    let audit: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        audit["estimate"],
        json!({"full_task_ms":450,"selected_task_ms":50,"skipped_task_ms":400})
    );
    sample["results"][0]["cached"] = json!(true);
    write(root, "report.json", &sample.to_string());
    assert_eq!(quality(root, &args).status.code(), Some(2));
    sample["results"].as_array_mut().unwrap().remove(0);
    write(root, "report.json", &sample.to_string());
    assert_eq!(quality(root, &args).status.code(), Some(2));
}
