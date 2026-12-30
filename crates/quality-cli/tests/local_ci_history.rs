use std::fs;
use std::path::Path;
use std::process::{Command, Output};

struct Repository {
    directory: tempfile::TempDir,
}

impl Repository {
    fn new(name: &str, hook: &str) -> Self {
        let repository = Self {
            directory: tempfile::tempdir().expect("create test repository"),
        };
        let output = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(repository.root())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .output()
            .expect("initialize test repository");
        assert_success(&output);
        fs::write(
            repository.root().join("quality.yml"),
            format!(
                "version: 1\nhooks:\n  {hook}:\n    steps:\n      - name: {name}\n        command: git\n        args: [--version]\n"
            ),
        )
        .expect("write hook configuration");
        repository
    }

    fn root(&self) -> &Path {
        self.directory.path()
    }

    fn quality(&self, args: &[&str], inherited_repository: Option<&Self>) -> Output {
        let output = self.quality_output(args, inherited_repository);
        assert_success(&output);
        output
    }

    /// Retains a run with exact timings, so budget boundaries do not depend on the machine.
    fn retain(&self, id: &str, hook: &str, status: &str, steps: &[(&str, &str, u128)]) {
        let directory = self.root().join(".git/quality/local-ci");
        fs::create_dir_all(&directory).unwrap();
        let started_at: u128 = id.trim_start_matches("run-").parse().unwrap();
        let report = serde_json::json!({
            "schema_version": 1,
            "hook": hook,
            "started_at_unix_ms": started_at,
            "duration_ms": steps.iter().map(|(_, _, duration)| duration).sum::<u128>(),
            "status": status,
            "steps": steps
                .iter()
                .enumerate()
                .map(|(index, (name, status, duration))| serde_json::json!({
                    "number": index + 1,
                    "name": name,
                    "status": status,
                    "duration_ms": duration,
                    "command": name.to_ascii_lowercase(),
                }))
                .collect::<Vec<_>>(),
        });
        fs::write(
            directory.join(format!("{id}.json")),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
    }

    fn quality_output(&self, args: &[&str], inherited_repository: Option<&Self>) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quality"));
        command
            .env("QUALITY_AGENT", "0")
            .arg("--root")
            .arg(self.root())
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES");
        if let Some(inherited) = inherited_repository {
            command
                .env("GIT_DIR", inherited.root().join(".git"))
                .env("GIT_WORK_TREE", inherited.root())
                .env("GIT_COMMON_DIR", inherited.root().join(".git"));
        }
        command.output().expect("run Quality")
    }
}

fn budget_fixture() -> Repository {
    let repository = Repository::new("Build", "pre-push");
    repository.retain(
        "run-1",
        "pre-push",
        "passed",
        &[("Build", "passed", 300_000), ("Test", "passed", 600_000)],
    );
    repository.retain(
        "run-2",
        "pre-push",
        "passed",
        &[("Build", "passed", 299_000), ("Test", "passed", 600_000)],
    );
    repository.retain(
        "run-3",
        "pre-push",
        "failed",
        &[("Build", "failed", 100_000), ("Test", "skipped", 0)],
    );
    repository.retain(
        "run-4",
        "pre-push",
        "passed",
        &[("Build", "skipped", 0), ("Test", "passed", 50_000)],
    );
    repository.retain(
        "run-5",
        "pre-commit",
        "passed",
        &[("Format", "passed", 2_000_000)],
    );
    repository
}

fn stdout_lines(output: &Output) -> Vec<String> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn history_budget_is_strict_per_hook_and_never_counts_failed_or_incomplete_runs() {
    let repository = budget_fixture();

    let output = repository.quality(
        &[
            "ci",
            "history",
            "--hook",
            "pre-push",
            "--budget-seconds",
            "900",
        ],
        None,
    );

    let lines = stdout_lines(&output);
    assert_eq!(lines[0], "Local CI history (pre-push, budget 900s)");
    let row = |id: &str, status: &str, seconds: f64, note: &str| {
        format!(
            "  {id:<22} {:<12} {status:<8} {seconds:>8.2}s  2 steps  {note}",
            "pre-push"
        )
    };
    assert_eq!(
        &lines[2..6],
        [
            row(
                "run-4",
                "passed",
                50.0,
                "not counted (incomplete), 850.00s left"
            ),
            row(
                "run-3",
                "failed",
                100.0,
                "not counted (failed), 800.00s left"
            ),
            row("run-2", "passed", 899.0, "under budget, 1.00s left"),
            // Exactly the limit is a miss, shown as `at budget` rather than `0.00s over`.
            row(
                "run-1",
                "passed",
                900.0,
                "at budget, slowest Test 600.00s (67%)"
            ),
        ]
    );
    assert_eq!(
        lines[7],
        "  1 under budget, 1 at or over, 2 not counted (failed, skipped or incomplete)"
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("pre-commit"));
}

#[test]
fn history_without_a_budget_keeps_its_pretty_and_json_output() {
    let repository = budget_fixture();

    let output = repository.quality(
        &["ci", "history", "--hook", "pre-push", "--limit", "1"],
        None,
    );
    assert_eq!(
        stdout_lines(&output),
        [
            "Local CI history".to_owned(),
            String::new(),
            format!(
                "  {:<22} {:<12} {:<8} {:>8.2}s  2 steps",
                "run-4", "pre-push", "passed", 50.0
            ),
        ]
    );

    let output = repository.quality(&["ci", "history", "--format", "json"], None);
    let history: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(history["schema_version"], 1);
    let runs = history["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 5);
    let mut keys = runs[0]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    keys.sort();
    assert_eq!(
        keys,
        [
            "duration_ms",
            "hook",
            "id",
            "started_at_unix_ms",
            "status",
            "steps"
        ]
    );
}

#[test]
fn history_budget_rejects_json_missing_hooks_and_zero() {
    let repository = budget_fixture();

    for (args, expected) in [
        (
            &[
                "ci",
                "history",
                "--hook",
                "pre-push",
                "--budget-seconds",
                "900",
                "--format",
                "json",
            ][..],
            "--format json",
        ),
        (&["ci", "history", "--budget-seconds", "900"][..], "--hook"),
        (
            &[
                "ci",
                "history",
                "--hook",
                "pre-push",
                "--budget-seconds",
                "0",
            ][..],
            "--budget-seconds",
        ),
    ] {
        let output = repository.quality_output(args, None);
        assert!(!output.status.success(), "{args:?} should be rejected");
        assert!(output.stdout.is_empty(), "{args:?} printed a report");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn retains_history_in_explicit_root_despite_inherited_git_repository() {
    let inherited = Repository::new("Inherited repository", "pre-commit");
    let target = Repository::new("Target repository", "pre-push");
    inherited.quality(&["ci", "local", "--hook", "pre-commit"], None);
    let inherited_history = inherited.root().join(".git/quality/local-ci");
    let previous_latest = fs::read(inherited_history.join("latest.json")).unwrap();

    target.quality(&["ci", "local", "--format", "json"], Some(&inherited));

    let latest = fs::read(target.root().join(".git/quality/local-ci/latest.json"))
        .expect("retain the target repository's history in its own Git directory");
    let report: serde_json::Value = serde_json::from_slice(&latest).unwrap();
    assert_eq!(report["hook"], "pre-push");
    assert_eq!(report["steps"][0]["name"], "Target repository");
    assert_eq!(
        fs::read(inherited_history.join("latest.json")).unwrap(),
        previous_latest
    );
    assert_eq!(fs::read_dir(inherited_history).unwrap().count(), 2);
}

#[test]
fn queries_history_in_explicit_root_despite_inherited_git_repository() {
    let inherited = Repository::new("Inherited repository", "pre-commit");
    let target = Repository::new("Target repository", "pre-push");
    inherited.quality(&["ci", "local", "--hook", "pre-commit"], None);
    target.quality(&["ci", "local"], None);

    let output = target.quality(&["ci", "history", "--format", "json"], Some(&inherited));
    let history: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let runs = history["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["hook"], "pre-push");

    let output = target.quality(
        &["ci", "show", "latest", "--format", "json"],
        Some(&inherited),
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["steps"][0]["name"], "Target repository");
}
