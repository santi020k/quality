use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn execute(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quality"))
        .arg("--root")
        .arg(root)
        .args(args)
        .args(["--format", "json"])
        .output()
        .unwrap()
}

fn report(output: Output, code: i32) -> Value {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn repo() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    git(&["init", "-q"]);
    fs::write(
        dir.path().join("quality-readiness.json"),
        policy().to_string(),
    )
    .unwrap();
    git(&["add", "quality-readiness.json"]);
    git(&[
        "-c",
        "user.name=Quality",
        "-c",
        "user.email=test@example.org",
        "commit",
        "-qm",
        "fixture",
    ]);
    let head = git(&["rev-parse", "HEAD"]);
    (dir, head)
}

#[test]
fn pr_and_local_inputs_are_exclusive() {
    let temp = tempfile::tempdir().unwrap();
    let output = execute(
        temp.path(),
        &["ci", "diagnose", "--pr", "1", "--evidence", "jobs.json"],
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot be used"));
}

fn policy() -> Value {
    json!({
        "schema_version":1,
        "workflow":{"name":"CI","path":".github/workflows/ci.yml","event":"pull_request"},
        "jobs":[{"name":"Check","rerun":["pnpm","test"]},{"name":"Gate","hosted_only":true,"needs":["Check"]}],
        "tools":[{"name":"quality","version":env!("CARGO_PKG_VERSION"),"compare":"exact"}]
    })
}

fn now(root: &Path) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .args(["log", "-1", "--format=%cI"])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn evidence_must_be_complete_current_and_successful() {
    let (dir, head) = repo();
    let root = dir.path();
    let path = root.join(".git/evidence.json");
    let check = |code| {
        report(
            execute(
                root,
                &["release", "doctor", "--evidence", ".git/evidence.json"],
            ),
            code,
        )
    };
    let mut run = json!({"schema_version":1,"workflow":policy()["workflow"],"revision":head,"created_at":now(root),
        "jobs":[{"name":"Check","status":"success"},{"name":"Gate","status":"success"}],
        "tools":{"quality":env!("CARGO_PKG_VERSION")}});
    let save = |data: &Value| fs::write(&path, data.to_string()).unwrap();
    save(&run);
    assert_eq!(check(0)["ok"], true);
    for (key, value) in [
        ("revision", json!("0".repeat(40))),
        ("created_at", json!("2000-01-01T00:00:00Z")),
        ("jobs", json!([])),
    ] {
        let mut invalid = run.clone();
        invalid[key] = value;
        save(&invalid);
        assert_eq!(check(1)["ok"], false);
    }
    run["jobs"][0] = json!({"name":"Check","status":"failure","failing_step":"Compile"});
    run["jobs"][1]["status"] = json!("skipped");
    save(&run);
    assert_eq!(check(1)["ok"], false);
    let diagnostic = report(
        execute(
            root,
            &["ci", "diagnose", "--evidence", ".git/evidence.json"],
        ),
        1,
    );
    let diagnosis = &diagnostic["workflows"][".github/workflows/ci.yml"]["diagnosis"];
    assert_eq!(diagnosis["upstream"][0]["name"], "Check");
    assert_eq!(diagnosis["downstream"][0]["name"], "Gate");
    assert_eq!(
        diagnosis["upstream"][0]["reproduce"],
        json!(["pnpm", "test"])
    );
}

#[test]
fn parity_respects_exact_versions_and_never_runs_policy_commands() {
    let (dir, _) = repo();
    let root = dir.path();
    let parity = |code| report(execute(root, &["ci", "parity"]), code);
    assert_eq!(parity(0)["ok"], true);
    let mut changed = policy();
    changed["tools"][0]["version"] = json!("0.0.1");
    changed["jobs"][0]["rerun"] = json!(["git", "init", "unexpected"]);
    fs::write(root.join("quality-readiness.json"), changed.to_string()).unwrap();
    assert_eq!(parity(1)["ok"], false);
    assert!(!root.join("unexpected").exists());
}

#[cfg(unix)]
#[test]
fn hosted_results_are_scoped_to_pr_base_head_and_latest_run() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, head) = repo();
    let root = dir.path();
    let gh = root.join(".git/gh");
    let fake = r#"#!/bin/sh
case "$2" in
    repos/team/repo/pulls/12) echo '{"head":"HEAD_SHA","base":"base"}';;
    repos/team/repo/actions/runs\?*)
        echo '[
          {"id":22,"head_sha":"HEAD_SHA","path":".github/workflows/ci.yml","name":"CI","html_url":"https://github.com/team/repo/actions/runs/22","created_at":"TIME","pull_requests":[{"number":12,"head":{"sha":"HEAD_SHA"},"base":{"sha":"base"}}]},
          {"id":23,"head_sha":"HEAD_SHA","path":".github/workflows/ci.yml","name":"CI","html_url":"https://github.com/team/repo/actions/runs/23","created_at":"TIME","pull_requests":[{"number":12,"head":{"sha":"HEAD_SHA"},"base":{"sha":"other"}}]}
        ]';;
    repos/team/repo/actions/runs/22/jobs\?*)
        echo '[{"name":"Check","head_sha":"HEAD_SHA","conclusion":"failure","step":"Compile","html_url":"https://github.com/team/repo/actions/runs/22/job/1"},{"name":"Gate","head_sha":"HEAD_SHA","conclusion":"skipped","html_url":"https://github.com/team/repo/actions/runs/22/job/2"}]';;
    *) exit 1;;
esac
"#;
    fs::write(
        &gh,
        fake.replace("HEAD_SHA", &head).replace("TIME", &now(root)),
    )
    .unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_quality"))
        .env("GITHUB_REPOSITORY", "team/repo")
        .env("PATH", root.join(".git"))
        .current_dir(root)
        .args(["ci", "diagnose", "--pr", "12", "--format", "json"])
        .output()
        .unwrap();
    let result = report(output, 1);
    let ci = &result["workflows"][".github/workflows/ci.yml"];
    assert_eq!(ci["evidence"]["run_id"], "22");
    assert_eq!(ci["diagnosis"]["upstream"][0]["failing_step"], "Compile");
}
