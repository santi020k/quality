use std::fs;

use crate::support::{git, initialize_git, quality};

#[cfg(unix)]
#[test]
fn fail_fast_continues_after_an_optional_missing_tool() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let recorder = temp.path().join("record-success");
    fs::write(&recorder, "#!/bin/sh\nprintf 'ran\\n' > continued.txt\n").unwrap();
    fs::set_permissions(&recorder, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\ntasks:\n  a-optional:\n    command: missing-optional-command\n    required: false\n    reason: The fixture tool is optional.\n  b-required:\n    command: ./record-success\n",
    )
    .unwrap();

    let output = quality(temp.path(), &["check", "--fail-fast"]);

    assert!(output.status.success());
    assert_eq!(
        fs::read_to_string(temp.path().join("continued.txt")).unwrap(),
        "ran\n"
    );
}

#[test]
fn require_checks_rejects_an_empty_policy() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("quality.yml"), "version: 1\ntools: {}\n").unwrap();

    let output = quality(temp.path(), &["check", "--require-checks"]);

    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("no configured adapters"));
}

#[test]
fn require_checks_allows_a_changed_scope_with_no_relevant_work() {
    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    fs::write(temp.path().join("README.md"), "initial\n").unwrap();
    fs::write(temp.path().join("App.swift"), "struct App {}\n").unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\ntools:\n  swiftlint:\n    enabled: true\n    required: false\n    reason: The fixture tool is optional.\n    command: missing-optional-command\n",
    )
    .unwrap();
    git(temp.path(), &["add", "."]);
    git(temp.path(), &["commit", "--quiet", "-m", "initial"]);
    fs::write(temp.path().join("README.md"), "documentation only\n").unwrap();

    let output = quality(
        temp.path(),
        &["check", "--changed", "--require-checks", "--format", "json"],
    );

    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["summary"]["tools"], 0);
}

#[cfg(unix)]
#[test]
fn jobs_one_runs_tasks_sequentially() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let recorder = temp.path().join("record-order");
    fs::write(
        &recorder,
        "#!/bin/sh\nprintf '%s-start\\n' \"$1\" >> order.txt\nsleep 0.1\nprintf '%s-end\\n' \"$1\" >> order.txt\n",
    )
    .unwrap();
    fs::set_permissions(&recorder, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\ntasks:\n  a:\n    command: ./record-order\n    args: [a]\n  b:\n    command: ./record-order\n    args: [b]\n",
    )
    .unwrap();

    let output = quality(temp.path(), &["check", "--jobs", "1"]);

    assert!(output.status.success());
    assert_eq!(
        fs::read_to_string(temp.path().join("order.txt")).unwrap(),
        "a-start\na-end\nb-start\nb-end\n"
    );
}

#[cfg(unix)]
#[test]
fn configured_timeout_stops_a_long_running_task() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\ntasks:\n  slow:\n    command: sleep\n    args: [5]\n    timeout_seconds: 1\n",
    )
    .unwrap();

    let output = quality(temp.path(), &["check", "--format", "json"]);

    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["results"][0]["diagnostics"][0]["rule"],
        "tool-timeout"
    );
}

#[cfg(unix)]
#[test]
fn command_line_timeout_overrides_adapter_configuration() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\ntasks:\n  slow:\n    command: sleep\n    args: [5]\n    timeout_seconds: 30\n",
    )
    .unwrap();

    let output = quality(
        temp.path(),
        &["check", "--format", "json", "--timeout-seconds", "1"],
    );

    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["results"][0]["diagnostics"][0]["message"],
        "tool exceeded its 1-second timeout"
    );
}

#[cfg(unix)]
#[test]
fn analyzer_output_is_capped_and_reported_as_truncated() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let noisy = temp.path().join("noisy");
    fs::write(&noisy, "#!/bin/sh\nprintf 'abcdefghijklmnopqrstuvwxyz'\n").unwrap();
    fs::set_permissions(&noisy, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\ntasks:\n  noisy:\n    command: ./noisy\n",
    )
    .unwrap();

    let output = quality(
        temp.path(),
        &["check", "--format", "json", "--max-output-bytes", "16"],
    );

    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["results"][0]["output_truncated"], true);
    assert!(
        report["results"][0]["output"]
            .as_str()
            .unwrap()
            .contains("output truncated after 16 bytes")
    );
}

#[cfg(unix)]
#[test]
fn a_task_output_limit_raises_the_run_limit_for_that_task_only() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let noisy = temp.path().join("noisy");
    fs::write(&noisy, "#!/bin/sh\nprintf 'abcdefghijklmnopqrstuvwxyz'\n").unwrap();
    fs::set_permissions(&noisy, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        concat!(
            "version: 1\ntasks:\n",
            "  roomy:\n    command: ./noisy\n    max_output_bytes: 64\n",
            "  capped:\n    command: ./noisy\n",
            "  small:\n    command: ./noisy\n    max_output_bytes: 8\n",
        ),
    )
    .unwrap();

    let output = quality(
        temp.path(),
        &["check", "--format", "json", "--max-output-bytes", "16"],
    );

    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let result = |tool: &str| {
        report["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|result| result["tool"] == tool)
            .unwrap()
            .clone()
    };
    // The report leaves out `output_truncated` when the output is whole.
    assert!(result("roomy").get("output_truncated").is_none());
    assert!(
        result("roomy")["output"]
            .as_str()
            .unwrap()
            .contains("abcdefghijklmnopqrstuvwxyz")
    );
    assert_eq!(result("capped")["output_truncated"], true);
    // A smaller limit on a task never lowers the run's limit.
    assert_eq!(result("small")["output_truncated"], true);
    assert!(
        result("small")["output"]
            .as_str()
            .unwrap()
            .contains("output truncated after 16 bytes")
    );
}

#[cfg(unix)]
#[test]
fn tasks_and_hook_steps_receive_their_environment() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    crate::support::initialize_git(temp.path());
    let script = temp.path().join("print-env");
    // A failed command reports its output, which shows what it received.
    fs::write(
        &script,
        "#!/bin/sh\necho \"value=$TASK_VALUE color=$NO_COLOR\"\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        concat!(
            "version: 1\ntasks:\n",
            "  plain:\n    command: ./print-env\n    env:\n      TASK_VALUE: from task\n",
            "  colored:\n    command: ./print-env\n    env:\n      NO_COLOR: \"\"\n",
            "hooks:\n  pre-commit:\n    steps:\n      - command: ./print-env\n        env:\n          TASK_VALUE: from hook\n",
        ),
    )
    .unwrap();

    let output = quality(temp.path(), &["check", "--format", "json"]);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let result = |tool: &str| {
        report["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|result| result["tool"] == tool)
            .unwrap()["output"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(
        result("plain").contains("value=from task color=1"),
        "{report}"
    );
    // A task's `env` wins over the `NO_COLOR` that Quality sets.
    assert!(result("colored").contains("value= color="), "{report}");

    let hook = quality(temp.path(), &["hooks", "run", "pre-commit"]);
    assert!(!hook.status.success());
    assert!(
        String::from_utf8_lossy(&hook.stdout).contains("value=from hook"),
        "{hook:?}"
    );
}

#[test]
fn a_task_replaces_a_disabled_adapter_with_the_same_id() {
    let temp = tempfile::tempdir().unwrap();
    let task = "tasks:\n  knip:\n    command: sh\n    args: [-c, 'echo replaced']\n";
    fs::write(
        temp.path().join("quality.yml"),
        format!("version: 1\ntools: {{}}\n{task}"),
    )
    .unwrap();
    let refused = quality(temp.path(), &["check"]);
    assert_eq!(refused.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&refused.stderr)
            .contains("set `tools.knip: { enabled: false, reason: \"…\" }`"),
        "{refused:?}"
    );

    fs::write(
        temp.path().join("quality.yml"),
        format!(
            "version: 1\ntools:\n  knip:\n    enabled: false\n    reason: The knip task replaces the adapter.\n{task}"
        ),
    )
    .unwrap();
    let output = quality(temp.path(), &["check", "--format", "json"]);
    assert!(output.status.success(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["results"][0]["output"], "replaced\n");
    let plan = quality(temp.path(), &["check", "--explain"]);
    assert!(
        !String::from_utf8_lossy(&plan.stdout).contains("SKIP knip"),
        "{plan:?}"
    );
}
