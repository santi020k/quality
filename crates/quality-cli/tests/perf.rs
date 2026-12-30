//! `quality perf`: profiled checks, their retained history and comparisons.

#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

const SECRET: &str = "perf-fixture-secret-7f3a";

fn isolated_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    for variable in [
        "QUALITY_LOCAL_CI",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
        "GITHUB_ACTIONS",
        "GITHUB_STEP_SUMMARY",
        "QUALITY_CACHE_DIR",
        "QUALITY_CACHE_SALT",
    ] {
        command.env_remove(variable);
    }
    command.env("QUALITY_AGENT", "0");
    command
}

fn git(root: &Path, args: &[&str]) {
    let status = isolated_command("git")
        .args(args)
        .current_dir(root)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn repository(tasks: Value) -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "--quiet"]);
    fs::write(
        root.join("quality.yml"),
        json!({"version": 1, "tasks": tasks}).to_string(),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "*.log\n").unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.ts"), "export const a = 1;\n").unwrap();
    directory
}

fn quality(root: &Path, args: &[&str]) -> Output {
    isolated_command(env!("CARGO_BIN_EXE_quality"))
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

fn json_output(root: &Path, args: &[&str]) -> (Option<i32>, Value) {
    let output = quality(root, args);
    let value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {output:?}"));
    (output.status.code(), value)
}

fn profile(root: &Path, args: &[&str]) -> (Option<i32>, Value) {
    let mut arguments = vec!["perf", "check", "--format", "json"];
    arguments.extend(args);
    json_output(root, &arguments)
}

fn task<'a>(profile: &'a Value, id: &str) -> &'a Value {
    profile["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["id"] == id)
        .unwrap_or_else(|| panic!("no task {id}: {profile}"))
}

fn history_files(root: &Path) -> Vec<PathBuf> {
    let directory = root.join(".git/quality/perf");
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries.map(|entry| entry.unwrap().path()).collect();
    files.sort();
    files
}

#[test]
fn profiles_a_real_check_and_retains_only_sanitized_timings() {
    let directory = repository(json!({
        "build": {
            "command": "sh",
            "args": ["-c", format!("echo {SECRET}; echo run >> build.log")],
            "inputs": ["src/"]
        },
        "test": {
            "command": "sh",
            "args": ["-c", "echo run >> test.log"],
            "inputs": ["src/"],
            "depends_on": ["build"]
        }
    }));
    let root = directory.path();

    let (code, first) = profile(root, &[]);
    assert_eq!(code, Some(0), "{first}");
    assert_eq!(first["ok"], true);
    assert_eq!(first["status"], "passed");
    assert_eq!(first["schema_version"], 1);
    assert_eq!(task(&first, "build")["status"], "passed");
    assert_eq!(task(&first, "test")["status"], "passed");
    assert!(first["duration_ms"].as_u64() >= first["execution_ms"].as_u64());
    let phases: Vec<&str> = first["phases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|phase| phase["name"].as_str().unwrap())
        .collect();
    for phase in [
        "discover",
        "select",
        "baseline",
        "file_discovery",
        "file_hashing",
        "cache_keys",
        "cache_lookup",
        "workers",
    ] {
        assert!(phases.contains(&phase), "{phases:?}");
    }
    assert!(
        !first["critical_path"]["tasks"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(first["cache"]["enabled"], true);
    assert!(first.get("previous").is_none(), "{first}");
    let first_id = first["id"].as_str().unwrap().to_owned();
    assert!(first_id.starts_with("run-"));

    let (code, second) = profile(root, &[]);
    assert_eq!(code, Some(0), "{second}");
    assert_eq!(task(&second, "build")["status"], "cached");
    assert_eq!(task(&second, "test")["status"], "cached");
    assert_eq!(second["cache"]["hits"], 2);
    assert_eq!(second["previous"]["base"], first_id.as_str());
    assert_eq!(fs::read_to_string(root.join("build.log")).unwrap(), "run\n");

    let files = history_files(root);
    assert_eq!(files.len(), 2, "{files:?}");
    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        for private in [SECRET, "sh -c", "build.log", "echo"] {
            assert!(!text.contains(private), "{private} in {}", file.display());
        }
    }

    // Without history nothing is retained and no ID is reported.
    let (code, temporary_run) = profile(root, &["--no-history", "--no-cache"]);
    assert_eq!(code, Some(0), "{temporary_run}");
    assert!(temporary_run.get("id").is_none());
    assert_eq!(temporary_run["cache"]["enabled"], false);
    assert_eq!(history_files(root).len(), 2);
}

#[test]
fn failures_and_budgets_decide_the_exit_status() {
    let directory = repository(json!({
        "slow": {"command": "sh", "args": ["-c", "sleep 0.2"]}
    }));
    let root = directory.path();

    let (code, over) = profile(root, &["--budget", "50ms"]);
    assert_eq!(code, Some(1), "{over}");
    assert_eq!(over["ok"], false);
    assert_eq!(over["status"], "passed");
    assert_eq!(over["budget"]["budget_ms"], 50);
    assert_eq!(over["budget"]["exceeded"], true);
    assert!(over["budget"]["margin_ms"].as_i64().unwrap() < 0);

    let (code, within) = profile(root, &["--budget", "10m"]);
    assert_eq!(code, Some(0), "{within}");
    assert_eq!(within["budget"]["exceeded"], false);

    let invalid = quality(root, &["perf", "check", "--budget", "soon"]);
    assert_eq!(invalid.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&invalid.stderr).contains("invalid duration"),
        "{invalid:?}"
    );

    let failing = repository(json!({
        "lint": {"command": "sh", "args": ["-c", "exit 3"]},
        "test": {"command": "true", "depends_on": ["lint"]}
    }));
    let (code, failed) = profile(failing.path(), &[]);
    assert_eq!(code, Some(1), "{failed}");
    assert_eq!(failed["ok"], false);
    assert_eq!(failed["status"], "failed");
    assert_eq!(task(&failed, "lint")["status"], "failed");
    assert_eq!(task(&failed, "test")["status"], "skipped");

    let pretty = quality(failing.path(), &["perf", "check", "--no-history"]);
    assert_eq!(pretty.status.code(), Some(1));
    let text = String::from_utf8_lossy(&pretty.stdout);
    assert!(text.contains("Performance profile: failed"), "{text}");
    assert!(text.contains("lint"), "{text}");
}

#[test]
fn history_and_comparisons_select_retained_profiles_only() {
    let directory = repository(json!({
        "lint": {"command": "true"}
    }));
    let root = directory.path();

    let (_, empty) = json_output(root, &["perf", "history", "--format", "json"]);
    assert_eq!(empty["runs"], json!([]));
    let missing = quality(root, &["perf", "compare"]);
    assert_eq!(missing.status.code(), Some(2), "{missing:?}");

    let ids: Vec<String> = (0..3)
        .map(|_| {
            let (code, run) = profile(root, &[]);
            assert_eq!(code, Some(0), "{run}");
            run["id"].as_str().unwrap().to_owned()
        })
        .collect();

    let (code, history) = json_output(root, &["perf", "history", "--format", "json"]);
    assert_eq!(code, Some(0));
    let listed: Vec<&str> = history["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|run| run["id"].as_str().unwrap())
        .collect();
    assert_eq!(listed, [&ids[2], &ids[1], &ids[0]]);
    let (_, limited) = json_output(
        root,
        &["perf", "history", "--limit", "1", "--format", "json"],
    );
    assert_eq!(limited["runs"].as_array().unwrap().len(), 1);

    let (code, comparison) = json_output(root, &["perf", "compare", "--format", "json"]);
    assert_eq!(code, Some(0), "{comparison}");
    assert_eq!(comparison["base"], ids[1].as_str());
    assert_eq!(comparison["head"], ids[2].as_str());
    assert_eq!(comparison["threshold_percent"], 10);
    assert_eq!(comparison["tasks"][0]["id"], "lint");

    let bare = ids[0].trim_start_matches("run-");
    let (code, explicit) = json_output(
        root,
        &["perf", "compare", bare, "latest", "--format", "json"],
    );
    assert_eq!(code, Some(0), "{explicit}");
    assert_eq!(explicit["base"], ids[0].as_str());

    for selector in [format!("../{}.json", ids[0]), "latest".to_owned()] {
        let output = quality(root, &["perf", "compare", &selector, "latest"]);
        assert_eq!(output.status.code(), Some(2), "{selector}: {output:?}");
    }

    let pretty = quality(root, &["perf", "history"]);
    assert!(
        String::from_utf8_lossy(&pretty.stdout).contains(&ids[2]),
        "{pretty:?}"
    );
}

#[test]
fn a_lost_cache_hit_is_a_regression() {
    let directory = repository(json!({
        "build": {"command": "sh", "args": ["-c", "sleep 0.2"], "inputs": ["src/"]}
    }));
    let root = directory.path();
    profile(root, &[]);
    let (_, cached) = profile(root, &[]);
    assert_eq!(task(&cached, "build")["status"], "cached");
    let (_, rebuilt) = profile(root, &["--no-cache"]);
    assert_eq!(task(&rebuilt, "build")["status"], "passed");

    let output = quality(
        root,
        &[
            "perf",
            "compare",
            "--fail-on-regression",
            "--format",
            "json",
        ],
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let comparison: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(comparison["regressed"], true);
    assert_eq!(comparison["cache_hits_delta"], -1);
    assert_eq!(comparison["tasks"][0]["regressed"], true);
}
