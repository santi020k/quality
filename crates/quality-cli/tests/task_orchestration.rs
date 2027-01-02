//! Task ordering, the result cache, timing reports, and adapter caches.

#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};

fn repository(config: Value) -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "--quiet"]);
    fs::write(root.join("quality.yml"), config.to_string()).unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.ts"), "export const a = 1;\n").unwrap();
    directory
}

// Fixture processes must not inherit the repository of a parent Git hook:
// an absolute GIT_DIR or GIT_INDEX_FILE would redirect them to that repository.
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
    ] {
        command.env_remove(variable);
    }
    // A person's run, whatever coding agent runs the tests.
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

fn quality_command(root: &Path) -> Command {
    let mut command = isolated_command(env!("CARGO_BIN_EXE_quality"));
    command
        .arg("--root")
        .arg(root)
        .env_remove("GITHUB_ACTIONS")
        .env_remove("GITHUB_STEP_SUMMARY")
        .env_remove("QUALITY_CACHE_DIR")
        .env_remove("QUALITY_CACHE_SALT");
    command
}

fn quality(root: &Path, args: &[&str]) -> Output {
    quality_command(root).args(args).output().unwrap()
}

fn report(root: &Path, args: &[&str]) -> (Option<i32>, Value) {
    let mut arguments = vec!["check", "--format", "json"];
    arguments.extend(args);
    let output = quality(root, &arguments);
    let report = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {output:?}"));
    (output.status.code(), report)
}

/// A task that appends one line to `log` each time it really runs.
fn counting(log: &str, extra: Value) -> Value {
    let mut task = json!({
        "command": "sh",
        "args": ["-c", format!("echo run >> {log}")]
    });
    task.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    task
}

fn runs(root: &Path, log: &str) -> usize {
    fs::read_to_string(root.join(log))
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

fn result<'a>(report: &'a Value, tool: &str) -> &'a Value {
    report["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|result| result["tool"] == tool)
        .unwrap_or_else(|| panic!("no result for {tool}: {report}"))
}

#[test]
fn wrapper_scripts_cannot_reenter_a_running_check() {
    // Bound the fixture even if the recursion guard regresses.
    let directory = repository(json!({"version": 1, "tasks": {
        "verify": {
            "command": "sh",
            "args": ["-c", "echo run >> calls.log; test ! -f entered || exit 99; touch entered; exec \"$1\" check --only verify --format pretty", "wrapper", env!("CARGO_BIN_EXE_quality")]
        }
    }}));
    let root = directory.path();
    let (code, actual) = report(root, &["--only", "verify"]);
    assert_eq!(code, Some(1), "{actual}");
    assert_eq!(runs(root, "calls.log"), 1);
    let output = result(&actual, "verify")["output"].as_str().unwrap();
    assert!(
        output.contains("recursive Quality invocation blocked"),
        "{output}"
    );
}

#[test]
fn nested_checks_can_select_another_task_or_project() {
    let binary = env!("CARGO_BIN_EXE_quality");
    let directory = repository(json!({"version": 1, "tasks": {
        "verify": {"command": binary, "args": ["check", "--only", "child"]},
        "child": {"command": binary, "args": ["--root", "nested", "check", "--only", "verify"]}
    }}));
    let root = directory.path();
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(
        root.join("nested/quality.yml"),
        json!({"version": 1, "tasks": {
            "verify": {"command": binary, "args": ["check", "--only", "child"]},
            "child": counting("called.log", json!({}))
        }})
        .to_string(),
    )
    .unwrap();
    let (code, actual) = report(root, &["--only", "verify"]);
    assert_eq!(code, Some(0), "{actual}");
    assert_eq!(runs(root, "nested/called.log"), 1);
}

#[test]
fn dependent_tasks_wait_for_their_dependencies_and_report_wall_time() {
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "a-test": {
                "command": "sh",
                "args": ["-c", "test -f built.txt"],
                "depends_on": ["z-build"]
            },
            "z-build": {"command": "sh", "args": ["-c", "sleep 0.2; touch built.txt"]},
            "lint": {"command": "sh", "args": ["-c", "true"]}
        }
    }));
    let (code, report) = report(directory.path(), &[]);
    assert_eq!(code, Some(0), "{report}");
    assert_eq!(report["summary"]["passed"], 3);
    assert!(report["duration_ms"].as_u64().unwrap() >= 200);
    assert!(report.get("skipped").is_none());

    let output = quality(directory.path(), &["check"]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("Time: "), "{text}");
    assert!(text.contains("across 3 tools"), "{text}");
}

#[test]
fn a_failed_dependency_skips_its_dependents_and_fails_the_run() {
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "build": {"command": "sh", "args": ["-c", "echo broken; exit 1"]},
            "test": counting("test.log", json!({"depends_on": ["build"]})),
            "e2e": counting("e2e.log", json!({"depends_on": ["test"]})),
            "lint": counting("lint.log", json!({}))
        }
    }));
    let root = directory.path();
    let (code, report) = report(root, &[]);
    assert_eq!(code, Some(1), "{report}");
    let skipped: Vec<_> = report["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| task["tool"].as_str().unwrap())
        .collect();
    assert_eq!(skipped, ["e2e", "test"]);
    assert_eq!(
        report["skipped"][1]["reason"],
        "dependency `build` did not pass"
    );
    assert_eq!(runs(root, "test.log"), 0);
    assert_eq!(runs(root, "e2e.log"), 0);
    assert_eq!(runs(root, "lint.log"), 1);

    let output = quality(root, &["check"]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("skipped (dependency `build` did not pass)"),
        "{text}"
    );
    assert!(text.contains("2 did not run"), "{text}");

    let agent = quality(root, &["check", "--format", "agent"]);
    let text = String::from_utf8_lossy(&agent.stdout);
    assert!(text.contains("Status: **failed**"), "{text}");
    assert!(text.contains("- Skipped: test (dependency"), "{text}");
}

#[test]
fn an_optional_dependency_that_is_not_installed_does_not_hold_back_dependents() {
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "format": {"command": "quality-test-missing-formatter", "required": false, "reason": "The formatter is optional."},
            "test": counting("test.log", json!({"depends_on": ["format"], "inputs": ["src/"]}))
        }
    }));
    let root = directory.path();
    let (code, report) = report(root, &[]);
    assert_eq!(code, Some(0), "{report}");
    assert!(report.get("skipped").is_none(), "{report}");
    assert_eq!(result(&report, "format")["status"], "missing");
    assert_eq!(result(&report, "test")["status"], "passed");
    assert_eq!(runs(root, "test.log"), 1);

    let required = repository(json!({
        "version": 1,
        "tasks": {
            "format": {"command": "quality-test-missing-formatter"},
            "test": counting("test.log", json!({"depends_on": ["format"]}))
        }
    }));
    let (code, report) = self::report(required.path(), &[]);
    assert_eq!(code, Some(1), "{report}");
    assert_eq!(report["skipped"][0]["tool"], "test");
}

#[test]
fn skipped_tasks_fail_even_when_the_fail_level_tolerates_the_dependency() {
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "lint": {
                "command": "sh",
                "args": ["-c", "echo 'src/a.ts:1:1: warning: tolerated'; exit 1"]
            },
            "test": counting("test.log", json!({"depends_on": ["lint"]}))
        }
    }));
    let (code, report) = report(directory.path(), &["--fail-level", "error"]);
    assert_eq!(code, Some(1), "{report}");
    assert_eq!(report["skipped"][0]["tool"], "test");
}

#[test]
fn fail_fast_follows_dependency_order() {
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "a-test": counting("order.log", json!({"depends_on": ["z-build"]})),
            "z-build": {"command": "sh", "args": ["-c", "test ! -f order.log"]}
        }
    }));
    let (code, report) = report(directory.path(), &["--fail-fast"]);
    assert_eq!(code, Some(0), "{report}");
    assert_eq!(runs(directory.path(), "order.log"), 1);
}

#[test]
fn fail_fast_overlaps_ready_checks_and_skips_pending_work() {
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "a": {"command": "sh", "args": ["-c", "while test ! -f started; do sleep 0.02; done; exit 1"], "timeout_seconds": 5},
            "b": {"command": "sh", "args": ["-c", "touch started; sleep 0.5; echo done > finished"]},
            "c": counting("pending", json!({}))
        }
    }));
    let root = directory.path();
    let (code, report) = report(root, &["--fail-fast", "--jobs", "2"]);
    assert_eq!(code, Some(1), "{report}");
    assert_eq!(runs(root, "finished"), 1);
    assert_eq!(runs(root, "pending"), 0);
    assert_eq!(report["skipped"][0]["tool"], "c");
}

#[test]
fn invalid_task_graphs_and_inputs_are_rejected() {
    for (tasks, message) in [
        (
            json!({"a": {"command": "true", "depends_on": ["missing"]}}),
            "not a configured task",
        ),
        (
            json!({"a": {"command": "true", "depends_on": ["a"]}}),
            "cannot depend on itself",
        ),
        (
            json!({
                "a": {"command": "true", "depends_on": ["b"]},
                "b": {"command": "true", "depends_on": ["a"]}
            }),
            "form a cycle",
        ),
        (
            json!({"a": {"command": "true", "inputs": ["../outside"]}}),
            "invalid input",
        ),
        (
            json!({"a": {"command": "true", "inputs": [":!src"]}}),
            "invalid input",
        ),
        (
            json!({"a": {"command": "true", "cache": true}}),
            "without `inputs`",
        ),
    ] {
        let directory = repository(json!({"version": 1, "tasks": tasks}));
        let output = quality(directory.path(), &["check"]);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(message), "{message}: {error}");
    }
}

#[test]
fn installed_presets_are_cached_even_when_git_ignores_dependencies() {
    let directory = repository(json!({
        "version": 1,
        "extends": "npm:team",
        "tasks": {"lint": counting("lint.log", json!({"inputs": ["src/"]}))}
    }));
    let root = directory.path();
    fs::write(root.join(".gitignore"), "*.log\nnode_modules/\n").unwrap();
    let package = root.join("node_modules/team");
    fs::create_dir_all(&package).unwrap();
    let policy = package.join("quality.yml");
    fs::write(&policy, "version: 1\n").unwrap();
    assert_eq!(report(root, &[]).0, Some(0));
    assert_eq!(result(&report(root, &[]).1, "lint")["cached"], true);
    fs::write(&policy, "version: 1\n# updated\n").unwrap();
    assert_eq!(report(root, &[]).0, Some(0));
    assert_eq!(runs(root, "lint.log"), 2);
}

#[cfg(unix)]
#[test]
fn pnpm_linked_presets_are_cached_and_invalidated() {
    let directory = repository(json!({
        "version": 1,
        "extends": "npm:team",
        "tasks": {"lint": counting("lint.log", json!({"inputs": ["src/"]}))}
    }));
    let root = directory.path();
    fs::write(root.join(".gitignore"), "*.log\nnode_modules/\n").unwrap();
    let package = root.join("node_modules/.pnpm/team@1.0.0/node_modules/team");
    fs::create_dir_all(&package).unwrap();
    let link = root.join("node_modules/team");
    std::os::unix::fs::symlink(".pnpm/team@1.0.0/node_modules/team", link).unwrap();
    let policy = package.join("quality.yml");
    fs::write(&policy, "version: 1\n").unwrap();
    let (code, first) = report(root, &[]);
    assert_eq!(code, Some(0), "{first}");
    let (code, second) = report(root, &[]);
    assert_eq!(code, Some(0), "{second}");
    assert_eq!(result(&second, "lint")["cached"], true, "{second}");
    assert_eq!(runs(root, "lint.log"), 1);
    fs::write(&policy, "version: 1\n# updated\n").unwrap();
    let (code, edited) = report(root, &[]);
    assert_eq!(code, Some(0), "{edited}");
    assert!(result(&edited, "lint").get("cached").is_none(), "{edited}");
    assert_eq!(runs(root, "lint.log"), 2);
}

#[test]
fn staging_another_file_invalidates_a_changed_only_check_without_editing_the_work_tree() {
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "lint": {
                "command": "sh",
                "args": ["pawl", "check", "--changed"],
                "inputs": ["src/"]
            }
        }
    }));
    let root = directory.path();
    let plan = quality(root, &["check", "--dry-run", "--explain"]);
    let text = String::from_utf8_lossy(&plan.stdout);
    assert!(text.contains("selects files from Git state"), "{text}");

    // Stand in for an index-sensitive linter that rejects the second file.
    fs::write(root.join("pawl"), "git diff --cached --quiet -- src/b.ts\n").unwrap();
    fs::write(root.join("src/b.ts"), "invalid\n").unwrap();
    git(root, &["add", "src/a.ts"]);
    let (code, first) = report(root, &[]);
    assert_eq!(code, Some(0), "{first}");

    git(root, &["add", "src/b.ts"]);
    let (code, second) = report(root, &[]);
    assert_eq!(code, Some(1), "{second}");
    assert_eq!(result(&second, "lint")["status"], "failed", "{second}");
}

/// `--since <ref>` selects files from Git state like `--changed`, so moving the
/// reference must not reuse a pass. Similar-looking arguments keep the cache.
#[test]
fn since_selections_are_never_cached_but_similar_arguments_are() {
    let task = |log: &str, flags: &[&str]| {
        let mut args = vec![
            json!("-c"),
            json!(format!("echo run >> {log}")),
            json!("check"),
        ];
        args.extend(flags.iter().map(|flag| json!(flag)));
        json!({"command": "sh", "args": args, "inputs": ["src/"], "cache": true})
    };
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "spaced": task("spaced.log", &["--since", "origin/main"]),
            "joined": task("joined.log", &["--since=origin/main"]),
            "sincere": task("sincere.log", &["--sincere"]),
            "prefixed": task("prefixed.log", &["--since-origin"]),
            "bare": task("bare.log", &["since=origin/main"])
        }
    }));
    let root = directory.path();
    let plan = quality(root, &["check", "--dry-run", "--explain"]);
    assert!(plan.status.success(), "{plan:?}");
    let text = String::from_utf8_lossy(&plan.stdout);
    assert_eq!(
        text.matches("`--changed`, `--since` or `--staged` selects files from Git state")
            .count(),
        2,
        "{text}"
    );

    for _ in 0..2 {
        let (code, actual) = report(root, &[]);
        assert_eq!(code, Some(0), "{actual}");
    }
    assert_eq!(runs(root, "spaced.log"), 2);
    assert_eq!(runs(root, "joined.log"), 2);
    for log in ["sincere.log", "prefixed.log", "bare.log"] {
        assert_eq!(runs(root, log), 1, "{log}");
    }
}

#[test]
fn tasks_with_inputs_reuse_a_pass_until_an_input_changes() {
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "lint": counting("lint.log", json!({"inputs": ["src/"]})),
            "audit": counting("audit.log", json!({}))
        }
    }));
    let root = directory.path();
    fs::write(root.join(".gitignore"), "*.log\n").unwrap();

    let (code, first) = report(root, &[]);
    assert_eq!(code, Some(0), "{first}");
    assert!(result(&first, "lint").get("cached").is_none());
    assert_eq!(
        fs::read_to_string(root.join(".quality/cache/.gitignore")).unwrap(),
        "*\n"
    );

    let (code, second) = report(root, &[]);
    assert_eq!(code, Some(0));
    assert_eq!(result(&second, "lint")["cached"], true);
    assert_eq!(result(&second, "lint")["status"], "passed");
    assert!(result(&second, "audit").get("cached").is_none());
    assert_eq!(runs(root, "lint.log"), 1);
    assert_eq!(
        runs(root, "audit.log"),
        2,
        "tasks without inputs always run"
    );

    let output = quality(root, &["check"]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("cached"), "{text}");
    assert!(text.contains("(1 cached)"), "{text}");

    let (_, uncached) = report(root, &["--no-cache"]);
    assert!(result(&uncached, "lint").get("cached").is_none());
    assert_eq!(runs(root, "lint.log"), 2);

    fs::write(root.join("README.md"), "unrelated\n").unwrap();
    let (_, unrelated) = report(root, &[]);
    assert_eq!(result(&unrelated, "lint")["cached"], true);

    fs::write(root.join("src/a.ts"), "export const a = 2;\n").unwrap();
    let (_, edited) = report(root, &[]);
    assert!(result(&edited, "lint").get("cached").is_none());
    assert_eq!(runs(root, "lint.log"), 3);
}

/// Count the Git operations, since wall-clock assertions are unreliable on busy workers.
#[test]
fn warm_planning_shares_the_inventory_and_input_hash_batch() {
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "a": counting("a.log", json!({"inputs": ["src/"]})),
            "b": counting("b.log", json!({"inputs": ["src/**/*.ts"]})),
            "c": counting("c.log", json!({"inputs": ["src/"], "depends_on": ["a"]}))
        }
    }));
    let root = directory.path();
    assert_eq!(report(root, &[]).0, Some(0));
    let trace = root.join(".git/trace.jsonl");
    let output = quality_command(root)
        .env("GIT_TRACE2_EVENT", &trace)
        .args(["check", "--format", "json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let actual: Value = serde_json::from_slice(&output.stdout).unwrap();
    for id in ["a", "b", "c"] {
        assert_eq!(result(&actual, id)["cached"], true, "{actual}");
    }
    let events = fs::read_to_string(trace).unwrap();
    let starts: Vec<Value> = events
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|event| event["event"] == "start")
        .collect();
    for argument in [":(glob)**", "--stdin-paths"] {
        let count = starts
            .iter()
            .filter(|event| {
                event["argv"]
                    .as_array()
                    .is_some_and(|argv| argv.iter().any(|arg| arg == argument))
            })
            .count();
        assert_eq!(count, 1, "expected one shared Git call with {argument}");
    }
}

#[test]
fn inherited_git_literal_pathspecs_do_not_hide_edited_cache_inputs() {
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "lint": {
                "command": "grep",
                "args": ["-Fxq", "valid", "src/a.ts"],
                "inputs": ["src/**"]
            }
        }
    }));
    let root = directory.path();
    let check = || {
        let output = quality_command(root)
            .args(["check", "--format", "json"])
            .env("GIT_LITERAL_PATHSPECS", "1")
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {output:?}"));
        (output.status.code(), report)
    };

    fs::write(root.join("src/a.ts"), "valid\n").unwrap();
    let (code, first) = check();
    assert_eq!(code, Some(0), "{first}");
    assert!(result(&first, "lint").get("cached").is_none());
    let (code, repeated) = check();
    assert_eq!(code, Some(0), "{repeated}");
    assert_eq!(result(&repeated, "lint")["cached"], true);

    fs::write(root.join("src/a.ts"), "invalid\n").unwrap();
    let (code, edited) = check();
    assert_eq!(code, Some(1), "{edited}");
    assert!(result(&edited, "lint").get("cached").is_none());
    assert_eq!(result(&edited, "lint")["status"], "failed");
}

#[test]
fn failures_are_never_cached_and_the_cache_can_be_disabled_or_moved() {
    let directory = repository(json!({
        "version": 1,
        "cache": {"directory": ".cache/quality"},
        "tasks": {
            "flaky": {
                "command": "sh",
                "args": ["-c", "echo run >> flaky.log; test -f fixed"],
                "inputs": ["src/"]
            },
            "opted-out": counting("opted-out.log", json!({"inputs": ["src/"], "cache": false}))
        }
    }));
    let root = directory.path();
    fs::write(root.join(".gitignore"), "*.log\nfixed\n").unwrap();

    assert_eq!(report(root, &[]).0, Some(1));
    assert_eq!(report(root, &[]).0, Some(1));
    assert_eq!(runs(root, "flaky.log"), 2, "a failure must run again");

    fs::write(root.join("fixed"), "").unwrap();
    assert_eq!(report(root, &[]).0, Some(0));
    let (_, cached) = report(root, &[]);
    assert_eq!(result(&cached, "flaky")["cached"], true);
    assert_eq!(runs(root, "flaky.log"), 3);
    assert_eq!(runs(root, "opted-out.log"), 4);
    assert!(root.join(".cache/quality/tasks").is_dir());
    assert!(!root.join(".quality").exists());

    let elsewhere = tempfile::tempdir().unwrap();
    let output = isolated_command(env!("CARGO_BIN_EXE_quality"))
        .arg("--root")
        .arg(root)
        .args(["check", "--format", "json"])
        .env("QUALITY_CACHE_DIR", elsewhere.path())
        .output()
        .unwrap();
    let moved: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(result(&moved, "flaky").get("cached").is_none());
    assert!(elsewhere.path().join("tasks").is_dir());
}

#[test]
fn a_cached_dependency_runs_again_when_a_dependent_must_run() {
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "build": counting("build.log", json!({"inputs": ["src/"]})),
            "test": counting("test.log", json!({"inputs": ["src/", "tests/"], "depends_on": ["build"]})),
            "no-inputs": counting("no-inputs.log", json!({"depends_on": ["test"]}))
        }
    }));
    let root = directory.path();
    fs::write(root.join(".gitignore"), "*.log\n").unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(root.join("tests/a.test.ts"), "one\n").unwrap();

    assert_eq!(report(root, &[]).0, Some(0));
    // `no-inputs` always runs, so everything it depends on runs with it.
    let (_, second) = report(root, &[]);
    assert!(result(&second, "build").get("cached").is_none());
    assert_eq!(runs(root, "build.log"), 2);

    let (_, selected) = report(root, &["--exclude", "no-inputs"]);
    assert_eq!(result(&selected, "build")["cached"], true);
    assert_eq!(result(&selected, "test")["cached"], true);

    fs::write(root.join("tests/a.test.ts"), "two\n").unwrap();
    let (_, edited) = report(root, &["--exclude", "no-inputs"]);
    assert!(result(&edited, "build").get("cached").is_none());
    assert!(result(&edited, "test").get("cached").is_none());
    assert_eq!(runs(root, "build.log"), 3);

    // A dependency left out of the run was not verified, so nothing is reused.
    let (_, alone) = report(root, &["--only", "test"]);
    assert!(result(&alone, "test").get("cached").is_none());
    let (_, alone_again) = report(root, &["--only", "test"]);
    assert!(result(&alone_again, "test").get("cached").is_none());
}

#[test]
fn cache_records_the_inputs_observed_after_prerequisites_run() {
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "build": {"command": "sh", "args": ["-c", "printf ready > generated.txt"],
                "inputs": ["src/"]},
            "check-generated": {"command": "sh", "args": ["-c", "test -f generated.txt"],
                "inputs": ["generated.txt"], "depends_on": ["build"]}
        }
    }));
    let root = directory.path();
    let generated = root.join("generated.txt");
    assert_eq!(report(root, &[]).0, Some(0));
    fs::remove_file(&generated).unwrap();

    let (code, rebuilt) = report(root, &[]);
    assert_eq!(code, Some(0), "{rebuilt}");
    assert!(generated.is_file(), "the missing input must be regenerated");
    assert!(result(&rebuilt, "check-generated").get("cached").is_none());

    let (_, repeated) = report(root, &[]);
    assert_eq!(result(&repeated, "build")["cached"], true);
    assert_eq!(result(&repeated, "check-generated")["cached"], true);
}

#[test]
fn cache_does_not_record_a_task_that_changes_its_own_input() {
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "rewrite": {"command": "sh", "args": ["-c", "printf ready > state.txt"],
                "inputs": ["state.txt"]}
        }
    }));
    let root = directory.path();
    let input = root.join("state.txt");
    fs::write(&input, "original").unwrap();
    assert_eq!(report(root, &[]).0, Some(0));
    fs::write(&input, "original").unwrap();

    let (code, repeated) = report(root, &[]);
    assert_eq!(code, Some(0), "{repeated}");
    assert_eq!(fs::read_to_string(input).unwrap(), "ready");
    assert!(result(&repeated, "rewrite").get("cached").is_none());
}

#[test]
fn changed_runs_keep_the_prerequisites_of_selected_tasks() {
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "build": {
                "command": "sh",
                "args": ["-c", "touch built.txt"],
                "extensions": ["rs"]
            },
            "test": {
                "command": "sh",
                "args": ["-c", "test -f built.txt"],
                "extensions": ["ts"],
                "depends_on": ["build"]
            }
        }
    }));
    let root = directory.path();
    fs::write(root.join(".gitignore"), "built.txt\n.quality/\n").unwrap();
    git(root, &["add", "."]);
    git(
        root,
        &[
            "-c",
            "user.name=Quality",
            "-c",
            "user.email=quality@example.com",
            "commit",
            "--quiet",
            "-m",
            "initial",
        ],
    );
    fs::write(root.join("src/a.ts"), "export const a = 3;\n").unwrap();
    let (code, report) = report(root, &["--changed"]);
    assert_eq!(code, Some(0), "{report}");
    assert_eq!(report["summary"]["passed"], 2);
}

#[test]
fn github_actions_runs_get_a_timing_summary_in_readable_mode() {
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "slow": {"command": "sh", "args": ["-c", "sleep 0.2"], "inputs": ["src/"]},
            "quick": {"command": "sh", "args": ["-c", "true"]},
            "broken": {"command": "sh", "args": ["-c", "exit 1"]},
            "after": {"command": "sh", "args": ["-c", "true"], "depends_on": ["broken"]}
        }
    }));
    let root = directory.path();
    let summary = root.join("summary.md");
    let run = || {
        isolated_command(env!("CARGO_BIN_EXE_quality"))
            .arg("--root")
            .arg(root)
            .arg("check")
            .env("GITHUB_ACTIONS", "true")
            .env("GITHUB_STEP_SUMMARY", &summary)
            .env_remove("QUALITY_CACHE_DIR")
            .output()
            .unwrap()
    };
    run();
    let first = fs::read_to_string(&summary).unwrap();
    assert!(
        first.contains("| Adapter | Result | Findings | Duration |"),
        "{first}"
    );
    let rows: Vec<_> = first
        .lines()
        .filter(|line| line.starts_with("| "))
        .collect();
    assert!(rows[2].starts_with("| slow |"), "slowest first: {first}");
    assert!(
        first.contains("⏭️ Skipped: dependency `broken` did not pass"),
        "{first}"
    );
    assert!(first.contains("Time: "), "{first}");

    fs::remove_file(&summary).unwrap();
    run();
    let second = fs::read_to_string(&summary).unwrap();
    assert!(second.contains("| slow | ♻️ Cached |"), "{second}");
    assert!(second.contains("(1 cached)"), "{second}");

    // A summary path alone, outside Actions, does not make Quality write one.
    fs::remove_file(&summary).unwrap();
    let local = quality_command(root)
        .env("GITHUB_STEP_SUMMARY", &summary)
        .arg("check")
        .output()
        .unwrap();
    assert_eq!(local.status.code(), Some(1));
    assert!(!summary.exists(), "no summary outside GitHub Actions");
}

#[test]
fn eslint_uses_a_content_cache_only_when_the_repository_opts_in() {
    let plan = |tool: Value, args: &[&str]| {
        let directory = repository(json!({"version": 1, "tools": {"eslint": tool}}));
        let mut arguments = vec!["check", "--dry-run"];
        arguments.extend(args);
        let output = quality(directory.path(), &arguments);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };

    // Off by default: a per-file cache is unsound for type-aware rules.
    let default = plan(json!({"enabled": true}), &[]);
    assert!(default.contains("RUN eslint"), "{default}");
    assert!(!default.contains("--cache"), "{default}");

    let cached = plan(json!({"enabled": true, "cache": true}), &[]);
    assert!(
        cached.contains("Command: eslint --cache --cache-location "),
        "{cached}"
    );
    assert!(cached.contains(".quality/cache/eslint/"), "{cached}");
    assert!(
        cached.contains("/ --cache-strategy content . --format json\n"),
        "{cached}"
    );

    for (tool, args) in [
        (json!({"enabled": true, "cache": true}), vec!["--no-cache"]),
        (json!({"enabled": true, "cache": false}), vec![]),
        (
            json!({"enabled": true, "cache": true, "check_args": ["run", "lint"], "command": "pnpm"}),
            vec![],
        ),
    ] {
        let plain = plan(tool, &args);
        assert!(!plain.contains("--cache"), "{plain}");
    }

    let directory = repository(json!({
        "version": 1,
        "cache": {"enabled": false},
        "tools": {"eslint": {"enabled": true, "cache": true}},
        "tasks": {"lint": counting("lint.log", json!({"inputs": ["src/"]}))}
    }));
    let disabled = quality(directory.path(), &["check", "--dry-run", "--explain"]);
    let text = String::from_utf8_lossy(&disabled.stdout);
    assert!(!text.contains("--cache"), "{text}");
    assert!(text.contains("Cache: disabled for this run"), "{text}");

    // An explicit opt-out is not mistaken for a task without inputs.
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "opted-out": counting("opted-out.log", json!({"inputs": ["src/"], "cache": false})),
            "unlisted": counting("unlisted.log", json!({}))
        }
    }));
    let explained = quality(directory.path(), &["check", "--dry-run", "--explain"]);
    let text = String::from_utf8_lossy(&explained.stdout);
    assert!(
        text.contains("Cache: never cached (`cache: false`)"),
        "{text}"
    );
    assert!(
        text.contains("Cache: never cached (no declared inputs)"),
        "{text}"
    );
}

#[test]
fn tilde_keeps_its_results_in_the_quality_cache_unless_turned_off() {
    let plan = |config: Value, args: &[&str]| {
        let directory = repository(config);
        fs::write(directory.path().join("tilde.toml"), "words = []\n").unwrap();
        let mut arguments = vec!["check", "--dry-run"];
        arguments.extend(args);
        let output = quality(directory.path(), &arguments);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let tilde = |tool: Value| json!({"version": 1, "tools": {"tilde": tool}});

    // On by default: Tilde reports the same findings with or without its cache.
    let cached = plan(tilde(json!({"enabled": true})), &[]);
    assert!(
        cached.contains("Command: tilde check --cache-location "),
        "{cached}"
    );
    assert!(
        cached.contains(".quality/cache/tilde/ --format json\n"),
        "{cached}"
    );

    for (config, args) in [
        (tilde(json!({"enabled": true})), vec!["--no-cache"]),
        (tilde(json!({"enabled": true, "cache": false})), vec![]),
        (
            tilde(json!({"enabled": true, "check_args": ["check", "--format", "json"]})),
            vec![],
        ),
        (
            json!({"version": 1, "cache": {"enabled": false}, "tools": {"tilde": {"enabled": true}}}),
            vec![],
        ),
    ] {
        let plain = plan(config, &args);
        assert!(plain.contains("RUN tilde"), "{plain}");
        assert!(!plain.contains("--cache"), "{plain}");
    }
}

#[test]
fn tasks_import_previews_then_writes_an_equivalent_ordered_gate() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::write(
        root.join("package.json"),
        json!({
            "packageManager": "npm@11.0.0",
            "scripts": {
                "verify": "npm run build && npm run test",
                "build": "touch built.txt",
                "test": "test -f built.txt"
            }
        })
        .to_string(),
    )
    .unwrap();
    // A configuration written by an earlier release: the gate is one opaque task.
    fs::write(
        root.join("quality.yml"),
        "# yaml-language-server: $schema=https://quality.santi020k.com/quality.schema.json\nversion: 1\ntasks:\n  repository-check:\n    command: npm\n    args: [run, verify]\n",
    )
    .unwrap();
    let before = fs::read_to_string(root.join("quality.yml")).unwrap();
    assert!(before.contains("repository-check"), "{before}");

    let preview = quality(root, &["tasks", "import", "--dry-run"]);
    let text = String::from_utf8_lossy(&preview.stdout);
    assert!(preview.status.success(), "{preview:?}");
    assert!(
        text.contains("Import plan for `npm run verify`: 2 tasks"),
        "{text}"
    );
    assert!(
        text.contains("Replaces the single-process task `repository-check`"),
        "{text}"
    );
    assert!(text.contains("depends_on:"), "{text}");
    assert_eq!(
        fs::read_to_string(root.join("quality.yml")).unwrap(),
        before
    );

    let refused = quality(root, &["tasks", "import", "--independent", "nope"]);
    assert_eq!(refused.status.code(), Some(2));
    assert_eq!(
        fs::read_to_string(root.join("quality.yml")).unwrap(),
        before
    );

    let written = quality(root, &["tasks", "import"]);
    assert!(written.status.success(), "{written:?}");
    let after = fs::read_to_string(root.join("quality.yml")).unwrap();
    assert!(!after.contains("repository-check"), "{after}");
    assert!(after.starts_with("# yaml-language-server"), "{after}");

    let plan = quality(root, &["check", "--dry-run"]);
    let text = String::from_utf8_lossy(&plan.stdout);
    assert!(text.contains("RUN test"), "{text}");
    assert!(text.contains("After: build"), "{text}");
}

#[test]
fn adapter_caches_written_by_fixes_stay_out_of_git_status() {
    let directory = repository(json!({
        "version": 1,
        "tools": {"eslint": {"enabled": true, "required": false, "reason": "The fixture fakes ESLint.", "command": "sh", "cache": true}}
    }));
    let root = directory.path();
    let output = quality(root, &["fix", "--format", "json"]);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let command = report["results"][0]["command"].as_str().unwrap();
    assert!(command.contains("--cache-location"), "{command}");
    assert_eq!(
        fs::read_to_string(root.join(".quality/cache/.gitignore")).unwrap(),
        "*\n"
    );
    let status = isolated_command("git")
        .args(["status", "--porcelain", "--", ".quality"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(status.stdout.is_empty(), "{status:?}");
}

#[test]
fn fixes_do_not_create_an_eslint_cache_by_default() {
    let directory = repository(json!({
        "version": 1,
        "tools": {"eslint": {"enabled": true, "required": false, "reason": "The fixture fakes ESLint.", "command": "sh"}}
    }));
    let root = directory.path();
    let output = quality(root, &["fix", "--format", "json"]);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let command = report["results"][0]["command"].as_str().unwrap();
    assert!(!command.contains("--cache"), "{command}");
    assert!(!root.join(".quality").exists());
}

fn commit_all(root: &Path) {
    git(root, &["add", "."]);
    git(
        root,
        &[
            "-c",
            "user.name=Quality",
            "-c",
            "user.email=quality@example.com",
            "commit",
            "--quiet",
            "-m",
            "snapshot",
        ],
    );
}

#[test]
fn linked_working_directories_cannot_reuse_a_pass_after_retargeting() {
    let directory = repository(json!({"version": 1, "tasks": {
        "check-api": {
            "command": "grep", "args": ["-q", "good", "flag"],
            "working_directory": "current/app", "inputs": ["releases/"]
        }
    }}));
    let root = directory.path();
    for (name, contents) in [("a", "good"), ("b", "broken")] {
        let app = root.join("releases").join(name).join("app");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("flag"), contents).unwrap();
    }
    std::os::unix::fs::symlink("releases/a", root.join("current")).unwrap();
    commit_all(root);
    assert_eq!(report(root, &[]).0, Some(0));
    fs::remove_file(root.join("current")).unwrap();
    std::os::unix::fs::symlink("releases/b", root.join("current")).unwrap();
    let (code, actual) = report(root, &["--changed"]);
    assert_eq!(code, Some(1), "{actual}");
    assert_eq!(result(&actual, "check-api")["status"], "failed");
}

#[test]
fn changed_runs_select_extension_checks_in_linked_working_directories() {
    let directory = repository(json!({"version": 1, "tasks": {
        "types": {
            "command": "grep", "args": ["-q", "good", "index.ts"],
            "working_directory": "current/app", "extensions": ["ts"]
        },
        "other": {"command": "true", "working_directory": "src", "extensions": ["ts"]},
        "local": {
            "command": "grep", "args": ["-q", "good", "index.ts"],
            "working_directory": "current/app", "extensions": ["ts"], "file_mode": "append"
        }
    }, "tools": {
        "eslint": {
            "enabled": true, "command": "grep", "check_args": ["-q", "good", "index.ts"],
            "working_directory": "current/app"
        }
    }}));
    let root = directory.path();
    for (name, contents) in [("a", "good"), ("b", "broken")] {
        let app = root.join(name).join("app");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("index.ts"), contents).unwrap();
    }
    std::os::unix::fs::symlink("a", root.join("current")).unwrap();
    commit_all(root);
    assert_eq!(report(root, &[]).0, Some(0));
    let verify = || {
        let (code, actual) = report(root, &["--changed"]);
        assert_eq!(code, Some(1), "{actual}");
        assert_eq!(actual["scope"]["files"], 1);
        for tool in ["types", "local", "eslint@current/app"] {
            assert_eq!(result(&actual, tool)["status"], "failed");
        }
        assert_eq!(actual["summary"]["tools"], 3, "{actual}");
    };
    fs::remove_file(root.join("current")).unwrap();
    std::os::unix::fs::symlink("b", root.join("current")).unwrap();
    verify();
    commit_all(root);
    fs::write(root.join("b/app/index.ts"), "still broken").unwrap();
    verify();
}

#[test]
fn linked_inputs_inside_dirty_submodules_select_their_tasks() {
    let module = repository(json!({"version": 1}));
    commit_all(module.path());
    let directory = repository(json!({"version": 1, "tasks": {
        "check-api": {"command": "grep", "args": ["-q", "const", "api.ts"], "inputs": ["api.ts"]},
        "other": {"command": "true", "inputs": ["src/"]}
    }}));
    let root = directory.path();
    git(
        root,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--quiet",
            module.path().to_str().unwrap(),
            "vendor",
        ],
    );
    std::os::unix::fs::symlink("vendor/src/a.ts", root.join("api.ts")).unwrap();
    commit_all(root);
    fs::write(root.join("vendor/src/a.ts"), "broken").unwrap();
    let (code, actual) = report(root, &["--changed"]);
    assert_eq!(code, Some(1), "{actual}");
    assert_eq!(actual["scope"]["files"], 1);
    assert_eq!(result(&actual, "check-api")["status"], "failed");
    assert_eq!(actual["unchanged"][0]["tool"], "other");
}

#[test]
fn changed_runs_keep_tasks_reading_removed_or_replaced_symlinks() {
    let directory = repository(json!({"version": 1, "tasks": {
        "check-api": {"command": "test", "args": ["-f", "vendor/a.ts"], "inputs": ["vendor/**/*.ts"]},
        "other": counting("other.log", json!({"inputs": ["docs/"]}))
    }}));
    let root = directory.path();
    std::os::unix::fs::symlink("src", root.join("vendor")).unwrap();
    commit_all(root);
    fs::remove_file(root.join("vendor")).unwrap();
    let check = |base: &str| {
        let (code, actual) = report(root, &["--changed", base, "--require-checks"]);
        assert_eq!(code, Some(1), "{actual}");
        assert_eq!(result(&actual, "check-api")["status"], "failed");
        assert_eq!(actual["unchanged"][0]["tool"], "other");
        assert_eq!(runs(root, "other.log"), 0);
    };
    check("HEAD");
    fs::write(root.join("vendor"), "replacement").unwrap();
    check("HEAD");
    commit_all(root);
    check("HEAD~1");
}

#[test]
fn changed_runs_follow_intermediate_links_when_their_target_changes() {
    let directory = repository(json!({"version": 1, "tasks": {
        "via-link": {"command": "test", "args": ["-f", "vendor/a.ts"], "inputs": ["vendor/a.ts"]},
        "other": counting("other.log", json!({"inputs": ["other/a.ts"]}))
    }}));
    let root = directory.path();
    fs::create_dir(root.join("empty")).unwrap();
    for (target, link) in [("current", "vendor"), ("src", "other")] {
        std::os::unix::fs::symlink(target, root.join(link)).unwrap();
    }
    commit_all(root);
    // A new untracked link makes the previously dangling input readable.
    std::os::unix::fs::symlink("src", root.join("current")).unwrap();
    let (code, actual) = report(root, &["--changed"]);
    assert_eq!(code, Some(0), "{actual}");
    assert_eq!(result(&actual, "via-link")["status"], "passed");
    assert_eq!(actual["unchanged"][0]["tool"], "other");
    commit_all(root);
    fs::remove_file(root.join("current")).unwrap();
    std::os::unix::fs::symlink("empty", root.join("current")).unwrap();
    let (code, actual) = report(root, &["--changed"]);
    assert_eq!(code, Some(1), "{actual}");
    assert_eq!(result(&actual, "via-link")["status"], "failed");
    assert_eq!(actual["unchanged"][0]["tool"], "other");
}

#[test]
fn changed_runs_follow_in_tree_targets_without_changing_the_file_count() {
    let directory = repository(json!({"version": 1, "tasks": {
        "via-dir": {"command": "grep", "args": ["-q", "const", "vendor/a.ts"], "inputs": ["vendor/**/*.ts"]},
        "via-file": {"command": "grep", "args": ["-q", "const", "api.ts"], "inputs": ["api.ts"]},
        "via-parent": {"command": "grep", "args": ["-q", "const", "lib/linked/a.ts"], "inputs": ["lib/linked/a.ts"]}
    }}));
    let root = directory.path();
    fs::create_dir(root.join("wrapped")).unwrap();
    for (target, link) in [
        ("src", "vendor"),
        ("src/a.ts", "api.ts"),
        ("../src", "wrapped/linked"),
        ("wrapped", "lib"),
    ] {
        std::os::unix::fs::symlink(target, root.join(link)).unwrap();
    }
    commit_all(root);
    fs::write(root.join("notes.txt"), "unrelated").unwrap();
    let (code, unrelated) = report(root, &["--changed"]);
    assert_eq!(code, Some(0), "{unrelated}");
    assert_eq!(unrelated["summary"]["tools"], 0);
    fs::remove_file(root.join("notes.txt")).unwrap();
    fs::write(root.join("src/a.ts"), "broken").unwrap();
    let verify = || {
        let (code, actual) = report(root, &["--changed"]);
        assert_eq!(code, Some(1), "{actual}");
        assert_eq!(actual["scope"]["files"], 1, "{actual}");
        assert_eq!(actual["summary"]["failed"], 3, "{actual}");
        let preview = quality(root, &["check", "--changed", "--dry-run"]);
        let text = String::from_utf8_lossy(&preview.stdout);
        for task in ["via-dir", "via-file", "via-parent"] {
            assert!(text.contains(&format!("RUN {task}")), "{text}");
        }
    };
    verify();
    fs::remove_file(root.join("src/a.ts")).unwrap();
    verify();
}

#[test]
fn changed_runs_follow_linked_configuration_without_adding_adapter_arguments() {
    for inputs in [json!([]), json!(["src/"])] {
        let directory = repository(json!({"version": 1, "tasks": {
            "app": {
                "command": "grep", "args": ["-q", "good", "tsconfig.json"],
                "config_files": ["tsconfig.json"], "inputs": inputs
            },
            "workspace": {
                "command": "grep", "args": ["-q", "good", "configs/base.json"],
                "working_directory": "app", "config_files": ["./configs/base.json"], "inputs": inputs
            },
            "other": counting("other.log", json!({"config_files": ["other.json"]})),
            "configured": {
                "command": "sh", "args": ["-c", "test \"$#\" = 0", "configured"],
                "config_files": ["tsconfig.json"], "file_mode": "append"
            },
            "files": {
                "command": "sh", "args": ["-c", "test \"$#\" = 1 && test \"$1\" = shared/base.json", "files"],
                "file_mode": "append"
            }
        }}));
        let root = directory.path();
        fs::create_dir(root.join("app")).unwrap();
        fs::create_dir(root.join("shared")).unwrap();
        fs::write(root.join("shared/base.json"), "good").unwrap();
        std::os::unix::fs::symlink("shared/base.json", root.join("tsconfig.json")).unwrap();
        std::os::unix::fs::symlink("../shared", root.join("app/configs")).unwrap();
        commit_all(root);
        assert_eq!(report(root, &["--only", "app,workspace"]).0, Some(0));
        fs::write(root.join("shared/base.json"), "broken").unwrap();
        let (code, actual) = report(root, &["--changed"]);
        assert_eq!(code, Some(1), "{actual}");
        assert_eq!(actual["scope"]["files"], 1, "{actual}");
        assert_eq!(result(&actual, "app")["status"], "failed");
        assert_eq!(result(&actual, "workspace")["status"], "failed");
        assert_eq!(result(&actual, "configured")["status"], "passed");
        assert_eq!(result(&actual, "files")["status"], "passed");
        assert_eq!(runs(root, "other.log"), 0);
    }
}

#[test]
fn changed_runs_follow_linked_runtime_pins_in_their_own_workspace() {
    let directory = repository(json!({"version": 1, "tasks": {
        "app": {
            "command": "grep", "args": ["-q", "24", ".node-version"],
            "working_directory": "app", "inputs": ["src/"]
        },
        "other": {"command": "true", "inputs": ["docs/"]}
    }}));
    let root = directory.path();
    fs::create_dir(root.join("app")).unwrap();
    fs::write(root.join("runtime"), "24").unwrap();
    std::os::unix::fs::symlink("../runtime", root.join("app/.node-version")).unwrap();
    commit_all(root);
    assert_eq!(report(root, &[]).0, Some(0));
    fs::write(root.join("runtime"), "22").unwrap();
    let (code, actual) = report(root, &["--changed"]);
    assert_eq!(code, Some(1), "{actual}");
    assert_eq!(result(&actual, "app")["status"], "failed");
    assert_eq!(actual["unchanged"][0]["tool"], "other");

    std::os::unix::fs::symlink("runtime", root.join(".node-version")).unwrap();
    commit_all(root);
    fs::write(root.join("runtime"), "24").unwrap();
    let (code, actual) = report(root, &["--changed"]);
    assert_eq!(code, Some(0), "{actual}");
    assert_eq!(result(&actual, "other")["status"], "passed");
}

#[test]
fn changed_runs_follow_the_linked_quality_policy() {
    let directory = repository(json!({"version": 1, "tasks": {
        "app": {"command": "true", "inputs": ["src/"]},
        "other": {"command": "true", "extensions": ["rs"]}
    }, "tools": {
        "eslint": {"enabled": true, "command": "true"}
    }}));
    let root = directory.path();
    fs::rename(root.join("quality.yml"), root.join("policy")).unwrap();
    std::os::unix::fs::symlink("policy", root.join("quality.yml")).unwrap();
    commit_all(root);
    assert_eq!(report(root, &["--only", "app"]).0, Some(0));
    let contents = fs::read_to_string(root.join("policy")).unwrap();
    fs::write(root.join("policy"), format!("{contents}\n")).unwrap();
    let preview = quality(root, &["check", "--changed", "--dry-run"]);
    let text = String::from_utf8_lossy(&preview.stdout);
    for task in ["app", "other", "eslint"] {
        assert!(text.contains(&format!("RUN {task}")), "{text}");
    }
    let (code, actual) = report(root, &["--changed", "--only", "app,other"]);
    assert_eq!(code, Some(0), "{actual}");
    assert_eq!(actual["summary"]["passed"], 2);
    assert!(result(&actual, "app").get("cached").is_none());
}

#[test]
fn changed_runs_select_tasks_by_their_declared_inputs() {
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "app": counting("app.log", json!({"inputs": ["src/"]})),
            "docs": counting("docs.log", json!({"inputs": ["docs/**/*.md"]})),
            "build": counting("build.log", json!({"inputs": ["lib/"]})),
            "e2e": counting("e2e.log", json!({"inputs": ["e2e/"], "depends_on": ["build"]})),
            "audit": counting("audit.log", json!({}))
        }
    }));
    let root = directory.path();
    fs::write(root.join(".gitignore"), "*.log\n.quality/\n").unwrap();
    for path in [
        "docs/guide.md",
        "lib/index.ts",
        "e2e/home.spec.ts",
        "pnpm-lock.yaml",
    ] {
        fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        fs::write(root.join(path), "one\n").unwrap();
    }
    commit_all(root);
    let unchanged = |report: &Value| -> Vec<String> {
        report
            .get("unchanged")
            .and_then(Value::as_array)
            .map(|tasks| {
                tasks
                    .iter()
                    .map(|task| task["tool"].as_str().unwrap().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    let ran = |report: &Value| -> Vec<String> {
        report["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|result| result["tool"].as_str().unwrap().to_owned())
            .collect()
    };

    // Only `src/` changed: tasks without inputs still run, the rest are unchanged.
    fs::write(root.join("src/a.ts"), "export const a = 5;\n").unwrap();
    let (code, first) = report(root, &["--changed", "--no-cache"]);
    assert_eq!(code, Some(0), "{first}");
    assert_eq!(ran(&first), ["app", "audit"]);
    assert_eq!(unchanged(&first), ["build", "docs", "e2e"]);
    assert_eq!(
        first["unchanged"][0]["reason"],
        "none of its declared inputs changed"
    );
    assert!(first.get("skipped").is_none(), "unchanged is not skipped");
    assert!(result(&first, "app").get("cached").is_none());

    let pretty = quality(root, &["check", "--changed", "--no-cache"]);
    let text = String::from_utf8_lossy(&pretty.stdout);
    assert!(pretty.status.success(), "{text}");
    assert!(
        text.contains("unchanged (none of its declared inputs changed)"),
        "{text}"
    );
    commit_all(root);

    // A selected task keeps the dependency it needs, even when that one is unchanged.
    fs::write(root.join("e2e/home.spec.ts"), "two\n").unwrap();
    let (_, dependent) = report(root, &["--changed", "--no-cache"]);
    assert_eq!(ran(&dependent), ["audit", "build", "e2e"]);
    assert_eq!(unchanged(&dependent), ["app", "docs"]);
    commit_all(root);

    // A changed dependency runs the tasks built on it, even with their own inputs unchanged.
    fs::write(root.join("lib/index.ts"), "two\n").unwrap();
    let (_, upstream) = report(root, &["--changed", "--no-cache"]);
    assert_eq!(ran(&upstream), ["audit", "build", "e2e"]);
    assert_eq!(unchanged(&upstream), ["app", "docs"]);
    // The preview selects the same tasks the run does.
    let preview = quality(root, &["check", "--changed", "--dry-run"]);
    let text = String::from_utf8_lossy(&preview.stdout);
    assert!(text.contains("RUN e2e"), "{text}");
    assert!(!text.contains("SKIP e2e"), "{text}");
    commit_all(root);

    // Globs follow Git: a deleted Markdown file selects `docs`, a text file does not.
    fs::write(root.join("docs/notes.txt"), "ignored by the glob\n").unwrap();
    let (_, text_only) = report(root, &["--changed", "--no-cache"]);
    assert_eq!(ran(&text_only), ["audit"]);
    fs::remove_file(root.join("docs/guide.md")).unwrap();
    let (_, deleted) = report(root, &["--changed", "--no-cache"]);
    assert_eq!(ran(&deleted), ["audit", "docs"]);
    commit_all(root);

    // Lockfiles and quality.yml select every task, as they change every cache key.
    fs::write(root.join("pnpm-lock.yaml"), "two\n").unwrap();
    let (_, lockfile) = report(root, &["--changed", "--no-cache"]);
    assert_eq!(ran(&lockfile), ["app", "audit", "build", "docs", "e2e"]);
    assert!(unchanged(&lockfile).is_empty());
    commit_all(root);
    let config = fs::read_to_string(root.join("quality.yml")).unwrap();
    fs::write(root.join("quality.yml"), format!("{config}\n")).unwrap();
    let (_, policy) = report(root, &["--changed", "--no-cache"]);
    assert_eq!(ran(&policy).len(), 5);

    // Full runs and explicit exclusions never report unchanged tasks.
    let (_, full) = report(root, &["--no-cache"]);
    assert!(unchanged(&full).is_empty());
    commit_all(root);
    fs::write(root.join("src/a.ts"), "export const a = 6;\n").unwrap();
    let (_, excluded) = report(root, &["--changed", "--no-cache", "--exclude", "docs"]);
    assert_eq!(unchanged(&excluded), ["build", "e2e"]);
}

#[test]
fn cache_commands_report_prune_and_clear_the_result_cache() {
    let directory = repository(json!({
        "version": 1,
        "cache": {"directory": ".cache/quality"},
        "tasks": {"lint": counting("lint.log", json!({"inputs": ["src/"]}))}
    }));
    let root = directory.path();
    fs::write(root.join(".gitignore"), "*.log\n").unwrap();
    assert_eq!(report(root, &[]).0, Some(0));

    let located = quality(root, &["cache", "dir"]);
    let location = String::from_utf8_lossy(&located.stdout);
    assert!(location.trim().ends_with(".cache/quality"), "{location}");

    let preview = quality(root, &["cache", "prune", "--max-entries", "0", "--dry-run"]);
    let text = String::from_utf8_lossy(&preview.stdout);
    assert!(
        text.contains("Would remove 1 cached results; 0 kept"),
        "{text}"
    );
    assert_eq!(result(&report(root, &[]).1, "lint")["cached"], true);

    let kept = quality(root, &["cache", "prune"]);
    let text = String::from_utf8_lossy(&kept.stdout);
    assert!(text.contains("Removed 0 cached results; 1 kept"), "{text}");

    let pruned = quality(root, &["cache", "prune", "--max-entries", "0"]);
    assert!(pruned.status.success(), "{pruned:?}");
    assert!(result(&report(root, &[]).1, "lint").get("cached").is_none());
    assert_eq!(runs(root, "lint.log"), 2);

    let cleared = quality(root, &["cache", "clear"]);
    let text = String::from_utf8_lossy(&cleared.stdout);
    assert!(text.contains("Removed "), "{text}");
    assert!(!root.join(".cache/quality/tasks").exists());
    assert_eq!(runs(root, "lint.log"), 2);
    let again = quality(root, &["cache", "clear"]);
    assert!(String::from_utf8_lossy(&again.stdout).contains("already empty"));
    assert!(result(&report(root, &[]).1, "lint").get("cached").is_none());
}

#[test]
fn linked_inputs_never_reuse_a_pass_after_external_content_changes() {
    for directory_link in [false, true] {
        let external = tempfile::tempdir().unwrap();
        fs::write(external.path().join("config.txt"), "good\n").unwrap();
        let input = if directory_link {
            "linked/**/*.txt"
        } else {
            "config.txt"
        };
        let read = if directory_link {
            "linked/config.txt"
        } else {
            "config.txt"
        };
        let directory = repository(json!({"version": 1, "tasks": {
            "lint": {"command": "sh", "args": ["-c", format!("test \"$(cat {read})\" = good")],
                "inputs": [input], "cache": true}
        }}));
        let root = directory.path();
        if directory_link {
            std::os::unix::fs::symlink(external.path(), root.join("linked")).unwrap();
        } else {
            std::os::unix::fs::symlink(external.path().join("config.txt"), root.join("config.txt"))
                .unwrap();
        }
        let (code, first) = report(root, &[]);
        assert_eq!(code, Some(0), "{first}");
        assert!(result(&first, "lint").get("cached").is_none());
        fs::write(external.path().join("config.txt"), "bad\n").unwrap();
        let (code, changed) = report(root, &[]);
        assert_eq!(code, Some(1), "{changed}");
        assert!(result(&changed, "lint").get("cached").is_none());
    }
}

#[test]
fn cache_cleanup_preserves_repository_tasks_and_unowned_adapter_files() {
    let directory = repository(json!({"version": 1, "cache": {"directory": "."}}));
    let root = directory.path();
    fs::create_dir(root.join("tasks")).unwrap();
    fs::create_dir(root.join("eslint")).unwrap();
    for path in [
        "tasks/release.json",
        "tasks/publish.sh",
        "eslint/.cache_legacy",
    ] {
        fs::write(root.join(path), "user-owned content\n").unwrap();
    }
    let cleared = quality(root, &["cache", "clear"]);
    assert!(cleared.status.success(), "{cleared:?}");
    let pruned = quality(
        root,
        &[
            "cache",
            "prune",
            "--max-age-days",
            "0",
            "--max-entries",
            "0",
        ],
    );
    assert!(pruned.status.success(), "{pruned:?}");
    for path in [
        "tasks/release.json",
        "tasks/publish.sh",
        "eslint/.cache_legacy",
    ] {
        assert_eq!(
            fs::read_to_string(root.join(path)).unwrap(),
            "user-owned content\n"
        );
    }
}

#[test]
fn cache_cleanup_refuses_symlinked_task_directories() {
    let external = tempfile::tempdir().unwrap();
    let directory = repository(json!({"version": 1, "cache": {"directory": "."}}));
    fs::write(external.path().join("keep.txt"), "mine").unwrap();
    std::os::unix::fs::symlink(external.path(), directory.path().join("tasks")).unwrap();
    for arguments in [
        vec!["cache", "clear"],
        vec!["cache", "prune", "--max-entries", "0"],
    ] {
        let output = quality(directory.path(), &arguments);
        assert!(!output.status.success(), "{output:?}");
        assert_eq!(
            fs::read_to_string(external.path().join("keep.txt")).unwrap(),
            "mine"
        );
    }
}

#[test]
fn a_baseline_covers_ordered_tasks_whose_prerequisites_have_findings() {
    let annotation = |title: &str, message: &str| {
        json!({
            "command": "sh",
            "args": ["-c", format!(
                "echo run >> {title}.log; echo '::error file=a.txt,line=1,title={title}::{message}'; exit 1"
            )],
            "parser": "github-annotations"
        })
    };
    // `post` runs after `pre`; each reports one finding on a.txt.
    let configure = |root: &Path, pre_message: &str| {
        let mut post = annotation("post", "hidden finding");
        post["depends_on"] = json!(["pre"]);
        let config = json!({
            "version": 1,
            "tasks": {"pre": annotation("pre", pre_message), "post": post}
        });
        fs::write(root.join("quality.yml"), config.to_string()).unwrap();
    };
    let directory = repository(json!({"version": 1}));
    let root = directory.path();
    configure(root, "old finding");
    fs::write(root.join("a.txt"), "a\n").unwrap();

    // The prerequisite's findings are recordable, so its dependent still runs
    // and the baseline holds both tasks' findings.
    let created = quality(root, &["baseline", "create"]);
    assert!(created.status.success(), "{created:?}");
    assert!(
        String::from_utf8_lossy(&created.stdout).contains("2 findings"),
        "{created:?}"
    );
    assert_eq!(runs(root, "post.log"), 1);

    let (code, checked) = report(root, &[]);
    assert_eq!(code, Some(0), "{checked}");
    assert_eq!(result(&checked, "pre")["status"], "passed");
    assert_eq!(result(&checked, "post")["status"], "passed");
    assert_eq!(checked["suppressed"], 2);
    assert_eq!(runs(root, "post.log"), 2);

    // A finding the baseline does not cover, or a known finding followed by
    // an incomplete annotation, still blocks the dependent.
    for message in ["new finding", "old finding\n::error file=b.txt,line=2"] {
        configure(root, message);
        let (code, blocked) = report(root, &[]);
        assert_eq!(code, Some(1), "{message:?}: {blocked}");
        assert_eq!(
            blocked["skipped"][0]["tool"], "post",
            "{message:?}: {blocked}"
        );
        assert_eq!(runs(root, "post.log"), 2, "{message:?}");
    }
}

#[test]
fn baseline_creation_refuses_tasks_a_failure_kept_from_running() {
    let directory = repository(json!({
        "version": 1,
        "tasks": {
            "broken": {"command": "sh", "args": ["-c", "echo 'no findings here'; exit 1"]},
            "after": {"command": "sh", "args": ["-c", "true"], "depends_on": ["broken"]}
        }
    }));
    let root = directory.path();
    let output = quality(root, &["baseline", "create"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(!root.join(".quality-baseline.json").exists());
}

#[test]
fn generated_files_link_adapters_and_invalidate_cached_builds() {
    let dir = repository(json!({"version":1,
      "tasks":{"build":{"command":"sh","args":["-c","echo build >> log && touch generated"],"inputs":["src"],"outputs":["generated"]}},
      "tools":{"actionlint":{"enabled":true,"command":"sh","check_args":["-c","test -f generated"],"requires_files":["generated"]}}
    }));
    let root = dir.path();
    let (_, plan) = report(root, &["--dry-run"]);
    let check = plan["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "actionlint")
        .unwrap();
    assert_eq!(check["depends_on"], json!(["build"]));
    assert_eq!(check["missing_files"], json!(["generated"]));
    assert_eq!(report(root, &[]).0, Some(0));
    fs::remove_file(root.join("generated")).unwrap();
    assert_eq!(report(root, &["--only", "build"]).0, Some(0));
    assert_eq!(runs(root, "log"), 2);
    fs::remove_file(root.join("generated")).unwrap();
    let (status, report) = report(root, &["--only", "actionlint"]);
    assert_ne!(status, Some(0));
    assert!(
        result(&report, "actionlint")["output"]
            .as_str()
            .unwrap()
            .contains("generated")
    );
}

#[test]
fn output_contract_rejects_false_success_and_cycles() {
    let dir = repository(
        json!({"version":1,"tasks":{"build":{"command":"true","outputs":["missing"]},
        "lint":{"command":"true","requires_files":["missing"]}}}),
    );
    let (status, data) = report(dir.path(), &[]);
    assert_ne!(status, Some(0));
    assert_eq!(data["skipped"][0]["tool"], "lint");
    for file in ["../unsafe", "/absolute", "cycle"] {
        let dir = repository(
            json!({"version":1,"tasks":{"build":{"command":"true","requires_files":[file],"outputs":["cycle"]}}}),
        );
        assert!(
            !quality(dir.path(), &["check", "--dry-run"])
                .status
                .success()
        );
    }
}

/// Runs Quality with a private worker pool of `machine` slots in `slots`, without
/// any limit inherited from the process that runs the tests.
fn budgeted(root: &Path, slots: &Path, machine: &str) -> Command {
    let mut command = quality_command(root);
    for variable in [
        "QUALITY_ACTIVE_INVOCATIONS",
        "QUALITY_JOB_BUDGET",
        "CARGO_BUILD_JOBS",
        "TURBO_CONCURRENCY",
        "VITEST_MAX_WORKERS",
    ] {
        command.env_remove(variable);
    }
    command
        .env("QUALITY_RESOURCE_DIR", slots)
        .env("QUALITY_MACHINE_JOBS", machine);
    command
}

fn parsed(mut command: Command, args: &[&str]) -> (Option<i32>, Value) {
    let output = command
        .args(["check", "--format", "json"])
        .args(args)
        .output()
        .unwrap();
    let report = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {output:?}"));
    (output.status.code(), report)
}

fn budgeted_report(
    root: &Path,
    slots: &Path,
    machine: &str,
    args: &[&str],
) -> (Option<i32>, Value) {
    parsed(budgeted(root, slots, machine), args)
}

const PRINT_LIMITS: &str =
    "echo $CARGO_BUILD_JOBS $TURBO_CONCURRENCY $VITEST_MAX_WORKERS $QUALITY_JOB_BUDGET > limits";

#[test]
fn nested_workers_share_explicit_budget_and_keep_tighter_limits() {
    let dir = repository(json!({"version":1,"tasks":{
        "one":{"command":"sh","args":["-c",PRINT_LIMITS],"env":{"VITEST_MAX_WORKERS":"1","CARGO_BUILD_JOBS":"12","TURBO_CONCURRENCY":"3"}},
        "two":{"command":"true"}
    }}));
    let slots = tempfile::tempdir().unwrap();
    let flags = ["--jobs", "2", "--job-budget", "4"];
    let (code, data) = budgeted_report(dir.path(), slots.path(), "8", &flags);
    assert_eq!(code, Some(0), "{data}");
    assert_eq!(
        fs::read_to_string(dir.path().join("limits")).unwrap(),
        "2 2 1 2\n"
    );
}

#[test]
fn checks_share_the_machine_without_an_explicit_budget() {
    let dir = repository(json!({"version":1,"tasks":{
        "one":{"command":"sh","args":["-c",PRINT_LIMITS]},
        "two":{"command":"true"},
        "three":{"command":"true"}
    }}));
    let slots = tempfile::tempdir().unwrap();
    let (code, data) = budgeted_report(dir.path(), slots.path(), "6", &["--jobs", "3"]);
    assert_eq!(code, Some(0), "{data}");
    assert_eq!(
        fs::read_to_string(dir.path().join("limits")).unwrap(),
        "2 2 2 2\n"
    );
    // A stricter budget from the caller wins over the machine and caps --jobs.
    let mut command = budgeted(dir.path(), slots.path(), "6");
    command.env("QUALITY_JOB_BUDGET", "1");
    let (code, data) = parsed(command, &["--jobs", "3"]);
    assert_eq!(code, Some(0), "{data}");
    assert_eq!(
        fs::read_to_string(dir.path().join("limits")).unwrap(),
        "1 1 1 1\n"
    );
}

#[test]
fn concurrent_quality_runs_split_the_machine() {
    let holder = repository(json!({"version":1,"tasks":{
        "hold":{"command":"sh","args":["-c","touch held; while test ! -f release; do sleep 0.02; done"],"timeout_seconds":30}
    }}));
    let waiter = repository(json!({"version":1,"tasks":{
        "one":{"command":"sh","args":["-c",PRINT_LIMITS]}
    }}));
    let slots = tempfile::tempdir().unwrap();
    let mut running = budgeted(holder.path(), slots.path(), "4")
        .args(["check", "--format", "json"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    while !holder.path().join("held").exists() {
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // The holder leased all four workers, so this run starts at once with one.
    let (code, data) = budgeted_report(waiter.path(), slots.path(), "4", &[]);
    fs::write(holder.path().join("release"), "").unwrap();
    assert_eq!(code, Some(0), "{data}");
    assert_eq!(
        fs::read_to_string(waiter.path().join("limits")).unwrap(),
        "1 1 1 1\n"
    );
    assert!(running.wait().unwrap().success());
    // The lease ends with the run that held it.
    assert_eq!(
        budgeted_report(waiter.path(), slots.path(), "4", &[]).0,
        Some(0)
    );
    assert_eq!(
        fs::read_to_string(waiter.path().join("limits")).unwrap(),
        "4 4 4 4\n"
    );
}

#[test]
fn a_nested_run_uses_the_lease_of_its_parent() {
    let inner = repository(json!({"version":1,"tasks":{
        "one":{"command":"sh","args":["-c",PRINT_LIMITS]}
    }}));
    let outer = repository(json!({"version":1,"tasks":{
        "outer":{
            "command":"sh",
            "args":["-c","exec \"$1\" --root \"$2\" check --jobs 8 --format json > /dev/null","wrapper",env!("CARGO_BIN_EXE_quality"),inner.path()]
        }
    }}));
    let slots = tempfile::tempdir().unwrap();
    // The parent leases both workers of the machine. A nested run that leased again
    // would find none left and fall back to one worker.
    let (code, data) = budgeted_report(outer.path(), slots.path(), "2", &[]);
    assert_eq!(code, Some(0), "{data}");
    assert_eq!(
        fs::read_to_string(inner.path().join("limits")).unwrap(),
        "2 2 2 2\n"
    );
}

#[test]
fn worker_limits_do_not_change_cache_keys() {
    let dir = repository(json!({"version":1,"tasks":{
        "lint": counting("lint.log", json!({"inputs": ["src/"]}))
    }}));
    let root = dir.path();
    fs::write(root.join(".gitignore"), "*.log\n").unwrap();
    let slots = tempfile::tempdir().unwrap();
    let (code, first) = budgeted_report(root, slots.path(), "8", &["--job-budget", "2"]);
    assert_eq!(code, Some(0), "{first}");
    let (code, second) = budgeted_report(root, slots.path(), "3", &["--job-budget", "6"]);
    assert_eq!(code, Some(0), "{second}");
    assert_eq!(result(&second, "lint")["cached"], true, "{second}");
    assert_eq!(runs(root, "lint.log"), 1);
}

#[test]
fn strict_gate_catches_a_warning_from_a_successful_task() {
    let dir = repository(json!({"version":1,"tasks":{
        "audit":{"command":"echo","args":["::warning file=src/a.ts,line=1::stale icon"],"parser":"github-annotations"},
        "post":counting("post.log",json!({"depends_on":["audit"]}))
    }}));
    assert_eq!(report(dir.path(), &["--fail-level", "error"]).0, Some(0));
    assert_eq!(runs(dir.path(), "post.log"), 1);
    for flags in [
        &["--strict"][..],
        &["--strict", "--fail-fast", "--jobs", "1"],
    ] {
        let (status, data) = report(dir.path(), flags);
        assert_eq!(status, Some(1), "{data}");
        assert_eq!(data["summary"]["warnings"], 1);
        assert_eq!(data["skipped"][0]["tool"], "post");
        assert_eq!(runs(dir.path(), "post.log"), 1);
    }
}

#[test]
fn findings_at_the_fail_level_fail_a_successful_task_and_skip_its_dependents() {
    let dir = repository(json!({"version":1,"tasks":{
        "audit":{"command":"echo","args":["::warning file=src/a.ts,line=1::stale icon"],"parser":"github-annotations"},
        "post":counting("post.log",json!({"depends_on":["audit"]}))
    }}));
    let root = dir.path();
    // The default level, warning, fails the warning despite the successful exit.
    for flags in [
        &["--fail-level", "warning"][..],
        &[],
        &["--fail-fast", "--jobs", "1"],
    ] {
        let (status, data) = report(root, flags);
        assert_eq!(status, Some(1), "{flags:?}: {data}");
        assert_eq!(result(&data, "audit")["status"], "failed", "{data}");
        assert_eq!(result(&data, "audit")["failure_kind"], "code", "{data}");
        assert_eq!(data["skipped"][0]["tool"], "post", "{data}");
    }
    assert_eq!(runs(root, "post.log"), 0);

    // Below the level, the warning is reported and the dependent runs.
    let (status, data) = report(root, &["--fail-level", "error"]);
    assert_eq!(status, Some(0), "{data}");
    assert_eq!(result(&data, "audit")["status"], "passed", "{data}");
    assert_eq!(data["summary"]["warnings"], 1);
    assert!(data.get("skipped").is_none(), "{data}");
    assert_eq!(runs(root, "post.log"), 1);
}

#[test]
fn a_baseline_settles_findings_at_the_fail_level_from_a_successful_task() {
    let configure = |root: &Path, annotations: &str| {
        let config = json!({"version":1,"tasks":{
            "audit":{"command":"printf","args":[annotations],"parser":"github-annotations"},
            "post":counting("post.log",json!({"depends_on":["audit"]}))
        }});
        fs::write(root.join("quality.yml"), config.to_string()).unwrap();
    };
    let directory = repository(json!({"version": 1}));
    let root = directory.path();
    configure(root, "::warning file=src/a.ts,line=1::stale icon\n");
    let created = quality(root, &["baseline", "create"]);
    assert!(created.status.success(), "{created:?}");
    assert_eq!(
        runs(root, "post.log"),
        1,
        "baseline creation runs dependents"
    );

    // The baselined warning no longer holds back the dependent, and a new
    // finding below the fail level does not fail the run either.
    configure(
        root,
        "::warning file=src/a.ts,line=1::stale icon\n::notice file=src/a.ts,line=2::new note\n",
    );
    let (status, data) = report(root, &["--fail-level", "warning"]);
    assert_eq!(status, Some(0), "{data}");
    assert!(data.get("skipped").is_none(), "{data}");
    assert_eq!(data["suppressed"], 1, "{data}");
    assert_eq!(data["summary"]["info"], 1, "{data}");
    assert_eq!(runs(root, "post.log"), 2);

    // A new finding at the fail level still fails and holds back the dependent.
    configure(
        root,
        "::warning file=src/a.ts,line=1::stale icon\n::warning file=src/a.ts,line=2::new warning\n",
    );
    let (status, data) = report(root, &["--fail-level", "warning"]);
    assert_eq!(status, Some(1), "{data}");
    assert_eq!(data["skipped"][0]["tool"], "post", "{data}");
    assert_eq!(runs(root, "post.log"), 2);
}
