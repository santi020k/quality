use std::fs;
use std::path::Path;
use std::process::Command;

fn cli(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quality"));
    command
        .arg("--root")
        .arg(root)
        .args(["ci", "incremental"])
        .env_remove("GITHUB_EVENT_PATH")
        .env_remove("GITHUB_STEP_SUMMARY")
        .env_remove("GITHUB_OUTPUT")
        .env_remove("GITHUB_TOKEN")
        .env_remove("GH_TOKEN")
        .env_remove("INCREMENTAL_CI_NEEDS");
    command
}

#[test]
fn packaged_examples_run_without_a_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let output = cli(dir.path()).arg("test").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("4 passed, 0 failed"));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn local_scenarios_detect_drift_and_invalid_fixtures() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("ci.json"),
        r#"{"workflow":"ci.yml","jobs":{"web":{"paths":["web/**"]}}}"#,
    )
    .unwrap();
    let run = |expected: &str| {
        let fixtures = format!(
            r#"{{"scenarios":[{{"name":"web","changed":["web/index.html"],"run":{expected}}}]}}"#
        );
        fs::write(root.join("cases.json"), fixtures).unwrap();
        cli(root)
            .args(["test", "--config", "ci.json", "--fixtures", "cases.json"])
            .output()
            .unwrap()
            .status
            .code()
    };
    assert_eq!(run(r#"["web"]"#), Some(0));
    assert_eq!(run("[]"), Some(1));
    assert_eq!(run(r#"["stale"]"#), Some(2));
}

#[test]
fn plan_and_gate_share_the_same_output_contract() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("ci.json"),
        r#"{"workflow":"ci.yml","jobs":{"web":{"paths":["web/**"]}}}"#,
    )
    .unwrap();
    let path = root.join("outputs");
    let output = cli(root)
        .args(["plan", "--config", "ci.json", "--full"])
        .env("GITHUB_OUTPUT", &path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let outputs = fs::read_to_string(path).unwrap();
    assert!(outputs.lines().any(|line| line == "full=true"));
    let jobs = outputs
        .lines()
        .find_map(|line| line.strip_prefix("jobs="))
        .unwrap();
    assert_eq!(jobs, r#"{"web":true}"#);
    let gate = |result: &str| {
        let needs = serde_json::json!({"plan":{"result":"success","outputs":{"jobs":jobs}},"web":{"result":result}});
        cli(root)
            .arg("gate")
            .env("INCREMENTAL_CI_NEEDS", needs.to_string())
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(gate("success"));
    assert!(!gate("skipped"));
    assert!(!gate("failure"));
    assert!(!cli(root).arg("gate").output().unwrap().status.success());
}
