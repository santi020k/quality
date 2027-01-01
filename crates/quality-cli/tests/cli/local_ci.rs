use std::fs;

#[cfg(unix)]
use crate::support::initialize_git;
use crate::support::{assert_matches_published_schema, isolated_command, quality};

#[test]
fn local_ci_blocks_recursive_process_invocations() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\nhooks:\n  pre-push:\n    steps:\n      - command: git\n        args: [--version]\n",
    )
    .unwrap();

    let output = isolated_command(env!("CARGO_BIN_EXE_quality"))
        .arg("--root")
        .arg(temp.path())
        .args(["ci", "local"])
        .env("QUALITY_LOCAL_CI", "1")
        .output()
        .expect("quality should execute");

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("recursive local CI invocation blocked")
    );
}

#[test]
fn ci_plan_classifies_pull_request_workflow_coverage() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join(".github/workflows")).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\nhooks:\n  pre-push:\n    steps:\n      - name: Check project\n        command: pnpm\n        args: [run, validate]\n        covers: [pnpm run check]\n",
    )
    .unwrap();
    fs::write(
        temp.path().join(".github/workflows/ci.yml"),
        "name: CI\non: [pull_request]\njobs:\n  test:\n    steps:\n      - uses: actions/checkout@v4\n      - name: Check project\n        run: pnpm run check\n      - name: Missing locally\n        if: true\n        run: pnpm run test\n      - name: GitHub context\n        if: github.actor != 'dependabot[bot]'\n        run: pnpm changeset status --since=origin/main\n",
    )
    .unwrap();

    let output = quality(
        temp.path(),
        &["ci", "plan", "--hook", "pre-push", "--format", "json"],
    );

    assert!(output.status.success());
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["schema_version"], 2);
    assert_eq!(plan["summary"]["local_steps"], 1);
    assert_eq!(plan["summary"]["covered"], 1);
    assert_eq!(plan["summary"]["github_only"], 2);
    assert_eq!(plan["summary"]["uncovered"], 1);
    assert_matches_published_schema(
        &plan,
        include_str!("../../../../apps/site/public/quality-ci-plan.schema.json"),
    );

    let strict = quality(temp.path(), &["ci", "plan", "--strict"]);
    assert_eq!(strict.status.code(), Some(1));
}

#[test]
fn ci_plan_rejects_invalid_covered_commands() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\nhooks:\n  pre-push:\n    steps:\n      - command: pnpm\n        args: [run, validate]\n        covers:\n          - |\n            pnpm run check\n            pnpm test\n",
    )
    .unwrap();

    let output = quality(temp.path(), &["ci", "plan"]);

    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("must be one non-empty line"));
}

#[test]
fn ci_plan_does_not_equate_literal_arguments_with_shell_expansion() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join(".github/workflows")).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\nhooks:\n  pre-push:\n    steps:\n      - command: test\n        args: [-n, '$TOKEN']\n",
    )
    .unwrap();
    fs::write(
        temp.path().join(".github/workflows/ci.yml"),
        "name: CI\non: [pull_request]\njobs:\n  test:\n    steps:\n      - run: 'test -n \"$TOKEN\"'\n",
    )
    .unwrap();

    let output = quality(temp.path(), &["ci", "plan", "--format", "json"]);

    assert!(output.status.success());
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["summary"]["covered"], 0);
    assert_eq!(plan["summary"]["uncovered"], 1);
}

#[test]
fn ci_plan_resolves_inherited_directories_without_ignoring_env_or_shell() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join(".github/workflows")).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\nhooks:\n  pre-push:\n    steps:\n      - command: pnpm\n        args: [run, check]\n        working_directory: packages/app\n",
    )
    .unwrap();
    fs::write(
        temp.path().join(".github/workflows/context.yml"),
        "name: Context\non: [pull_request]\njobs:\n  inherited-directory:\n    defaults:\n      run:\n        working-directory: packages/app\n    steps:\n      - run: pnpm run check\n  static-env:\n    env:\n      MODE: strict\n    steps:\n      - run: pnpm run check\n  expression-env:\n    env:\n      TOKEN: ${{ github.token }}\n    steps:\n      - run: pnpm run check\n  custom-shell:\n    defaults:\n      run:\n        shell: bash\n    steps:\n      - run: pnpm run check\n",
    )
    .unwrap();
    fs::write(
        temp.path().join(".github/workflows/workflow-default.yml"),
        "name: Workflow default\non: [pull_request]\ndefaults:\n  run:\n    working-directory: packages/app\njobs:\n  inherited-directory:\n    steps:\n      - run: pnpm run check\n",
    )
    .unwrap();

    let output = quality(temp.path(), &["ci", "plan", "--format", "json"]);

    assert!(output.status.success());
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["summary"]["covered"], 2);
    assert_eq!(plan["summary"]["uncovered"], 2);
    assert_eq!(plan["summary"]["github_only"], 1);
    assert!(
        plan["workflow_steps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|step| {
                step["detail"] == "workflow environment is not represented by the local hook"
            })
    );
    assert!(
        plan["workflow_steps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|step| {
                step["detail"] == "workflow shell is not represented by the local hook"
            })
    );
}

#[cfg(unix)]
#[test]
fn ci_local_reports_failure_timing_and_supports_a_focused_rerun() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    let failure = temp.path().join("fail-check");
    let success = temp.path().join("pass-check");
    fs::write(
        &failure,
        "#!/bin/sh\necho 'src/app.ts:4:5: error: broken check (local-rule)' >&2\nexit 7\n",
    )
    .unwrap();
    fs::write(&success, "#!/bin/sh\nprintf 'ran\\n' > focused-rerun.txt\n").unwrap();
    fs::set_permissions(&failure, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&success, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\nhooks:\n  pre-push:\n    steps:\n      - name: Failing check\n        command: ./fail-check\n        parser: generic\n      - name: Passing check\n        command: ./pass-check\n",
    )
    .unwrap();

    let failed = quality(
        temp.path(),
        &["ci", "local", "--json", "local-ci.json", "--no-history"],
    );

    assert_eq!(failed.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&failed.stdout);
    assert!(stdout.contains("command exited with code 7"));
    assert!(stdout.contains("src/app.ts:4:5 error: broken check [local-rule]"));
    assert!(stdout.contains("quality ci local --hook pre-push --step 1"));
    assert!(stdout.contains("Stopped at step 1/2 (Failing check) with exit code 7 after "));
    assert!(stdout.contains(". One later step did not run.\nRetry only this step: "));
    assert!(
        stdout
            .trim_end()
            .lines()
            .last()
            .unwrap()
            .contains("wall time")
    );
    assert!(!temp.path().join("focused-rerun.txt").exists());
    let report: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(temp.path().join("local-ci.json")).unwrap())
            .unwrap();
    assert_eq!(report["status"], "failed");
    assert_eq!(report["steps"][0]["exit_code"], 7);
    assert_eq!(report["steps"][0]["diagnostics"][0]["path"], "src/app.ts");
    assert_eq!(report["steps"][0]["diagnostics"][0]["line"], 4);
    assert_eq!(report["steps"][0]["diagnostics"][0]["column"], 5);
    assert_eq!(report["steps"][0]["diagnostics"][0]["rule"], "local-rule");
    assert_eq!(report["steps"][1]["status"], "skipped");
    assert_matches_published_schema(
        &report,
        include_str!("../../../../apps/site/public/quality-local-ci.schema.json"),
    );

    let retained_failure = quality(temp.path(), &["ci", "local", "--format", "json"]);
    assert_eq!(retained_failure.status.code(), Some(1));
    let retained = quality(temp.path(), &["ci", "show", "latest", "--format", "json"]);
    assert!(retained.status.success());
    let retained: serde_json::Value = serde_json::from_slice(&retained.stdout).unwrap();
    assert!(retained["steps"][0].get("output").is_none());
    assert!(retained["steps"][0].get("diagnostics").is_none());

    let bounded = quality(
        temp.path(),
        &[
            "ci",
            "local",
            "--format",
            "json",
            "--max-output-bytes",
            "8",
            "--no-history",
        ],
    );
    assert_eq!(bounded.status.code(), Some(1));
    let bounded_report: serde_json::Value = serde_json::from_slice(&bounded.stdout).unwrap();
    assert_eq!(bounded_report["steps"][0]["output_truncated"], true);
    assert!(bounded_report["steps"][0]["output"].as_str().unwrap().len() <= 8);

    let focused = quality(temp.path(), &["ci", "local", "--step", "2", "--no-history"]);
    assert!(focused.status.success());
    assert_eq!(
        fs::read_to_string(temp.path().join("focused-rerun.txt")).unwrap(),
        "ran\n"
    );
}

#[cfg(unix)]
#[test]
fn ci_history_shows_and_compares_metadata_only_runs() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    let command = temp.path().join("timed-check");
    fs::write(
        &command,
        "#!/bin/sh\nsleep 0.01\necho 'private command output'\n",
    )
    .unwrap();
    fs::set_permissions(&command, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\nhooks:\n  pre-push:\n    steps:\n      - name: Timed check\n        command: ./timed-check\n",
    )
    .unwrap();

    assert!(quality(temp.path(), &["ci", "local"]).status.success());
    let output = isolated_command(env!("CARGO_BIN_EXE_quality"))
        .arg("--root")
        .arg(temp.path())
        .args(["ci", "local"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");

    let history = quality(
        temp.path(),
        &["ci", "history", "--format", "json", "--limit", "2"],
    );
    assert!(
        history.status.success(),
        "{}",
        String::from_utf8_lossy(&history.stderr)
    );
    let entries: serde_json::Value = serde_json::from_slice(&history.stdout).unwrap();
    assert_eq!(entries["schema_version"], 1);
    assert_eq!(entries["runs"].as_array().unwrap().len(), 2);
    assert_eq!(entries["runs"][0]["hook"], "pre-push");
    assert_matches_published_schema(
        &entries,
        include_str!("../../../../apps/site/public/quality-local-ci-history.schema.json"),
    );

    let directory = temp.path().join(".git/quality/local-ci");
    let id = entries["runs"][0]["id"].as_str().unwrap();
    let retained: serde_json::Value =
        serde_json::from_slice(&fs::read(directory.join(format!("{id}.json"))).unwrap()).unwrap();
    // Every new run is written in report schema 2; Quality 6 never writes schema 1.
    let previous = entries["runs"][1]["id"].as_str().unwrap();
    let previous: serde_json::Value =
        serde_json::from_slice(&fs::read(directory.join(format!("{previous}.json"))).unwrap())
            .unwrap();
    assert_eq!(previous["schema_version"], 2);
    assert_eq!(previous["ok"], true);
    assert_eq!(retained["schema_version"], 2);
    assert_eq!(retained["ok"], true);
    assert!(!retained.to_string().contains("private command output"));
    let latest: serde_json::Value =
        serde_json::from_slice(&fs::read(directory.join("latest.json")).unwrap()).unwrap();
    assert_eq!(latest, retained);
    assert_eq!(latest["schema_version"], 2);
    assert_eq!(latest["ok"], true);

    let shown = quality(temp.path(), &["ci", "show", "latest", "--format", "json"]);
    assert!(shown.status.success());
    let report: serde_json::Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert_eq!(report["schema_version"], 2);
    assert_eq!(report["ok"], true);
    assert!(report["steps"][0].get("output").is_none());
    assert!(report["steps"][0].get("diagnostics").is_none());

    let compared = quality(temp.path(), &["ci", "compare", "--format", "json"]);
    assert!(compared.status.success());
    let comparison: serde_json::Value = serde_json::from_slice(&compared.stdout).unwrap();
    assert_eq!(comparison["schema_version"], 1);
    assert_ne!(comparison["base"]["id"], comparison["head"]["id"]);
    assert_eq!(comparison["steps"][0]["name"], "Timed check");
    assert!(comparison["duration_delta_ms"].is_number());
    assert_matches_published_schema(
        &comparison,
        include_str!("../../../../apps/site/public/quality-local-ci-comparison.schema.json"),
    );

    // A run that Quality 5 retained in report schema 1 is still read and shown as schema 2,
    // and the file on disk is left as it was.
    let legacy = r#"{"schema_version":1,"hook":"pre-push","started_at_unix_ms":1,"duration_ms":4,"status":"passed","steps":[]}"#;
    fs::write(directory.join("run-1.json"), legacy).unwrap();
    let shown = quality(temp.path(), &["ci", "show", "run-1", "--format", "json"]);
    assert!(
        shown.status.success(),
        "{}",
        String::from_utf8_lossy(&shown.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert_eq!(report["schema_version"], 2);
    assert_eq!(report["ok"], true);
    assert_eq!(
        fs::read_to_string(directory.join("run-1.json")).unwrap(),
        legacy
    );
}

#[cfg(unix)]
#[test]
fn ci_local_stops_waiting_when_a_descendant_keeps_output_pipes_open() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    let temp = tempfile::tempdir().unwrap();
    let command = temp.path().join("spawn-background");
    fs::write(
        &command,
        "#!/bin/sh\nprintf 'direct child done\\n'\nsleep 3 &\n",
    )
    .unwrap();
    fs::set_permissions(&command, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\nhooks:\n  pre-push:\n    steps:\n      - command: ./spawn-background\n",
    )
    .unwrap();

    let started = Instant::now();
    let output = quality(
        temp.path(),
        &["ci", "local", "--format", "json", "--no-history"],
    );

    assert!(output.status.success());
    assert!(started.elapsed() < Duration::from_secs(2));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        report["steps"][0]["output"]
            .as_str()
            .unwrap()
            .contains("direct child done")
    );
    assert_eq!(report["steps"][0]["output_truncated"], true);
}

#[cfg(unix)]
#[test]
fn staged_local_pass_serves_both_hooks_until_source_changes() {
    use crate::support::git;
    use std::os::unix::fs::PermissionsExt as _;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    initialize_git(root);
    let bin = root.join(".git/bin");
    fs::create_dir(&bin).unwrap();
    let go = bin.join("go");
    fs::write(&go, "#!/bin/sh\necho ran >> .git/runs\n").unwrap();
    fs::set_permissions(&go, fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let step = "{run: [go, test, ./...], inputs: [main.go, go.mod]}";
    fs::write(
        root.join("quality.yml"),
        format!("version: 1\nhooks:\n  pre-commit: [{step}]\n  pre-push: [{step}]\n"),
    )
    .unwrap();
    fs::write(root.join("go.mod"), "module example.test/app\n").unwrap();
    fs::write(root.join("main.go"), "package main\n").unwrap();
    git(root, &["add", "."]);
    let run = |event: Option<&str>, count: usize| {
        let mut command = isolated_command(env!("CARGO_BIN_EXE_quality"));
        command
            .current_dir(root)
            .env("PATH", &path)
            .env_remove("CI")
            .env_remove("GITHUB_ACTIONS")
            .env("GOENV", "off")
            .env("GOWORK", "off")
            .env_remove("GOFLAGS");
        if let Some(name) = event {
            command
                .env("QUALITY_HOOK", name)
                .args(["hooks", "run", name]);
            if name == "pre-commit" {
                command
                    .env("GIT_AUTHOR_DATE", "@1234567890 +0000")
                    .env("GIT_EDITOR", ":");
            }
        } else {
            command.args(["ci", "local", "--hook", "pre-commit"]);
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            fs::read_to_string(root.join(".git/runs"))
                .unwrap()
                .lines()
                .count(),
            count,
            "{output:?}"
        );
    };
    run(None, 1);
    run(Some("pre-commit"), 1);
    git(root, &["commit", "-qm", "initial"]);
    run(Some("pre-push"), 1);
    fs::write(root.join("main.go"), "package main\nfunc main() {}\n").unwrap();
    git(root, &["add", "main.go"]);
    run(Some("pre-commit"), 2);
}
