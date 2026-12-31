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
fn optional_jobs_warn_with_commands_and_only_block_through_required_jobs() {
    let (dir, head) = repo();
    let root = dir.path();
    let mut optional = policy();
    optional["jobs"] = json!([
        {"name":"Check","rerun":["pnpm","test"]},
        {"name":"Lint","rerun":["pnpm","lint"],"required":false},
        {"name":"Smoke","hosted_only":true,"required":false},
        {"name":"Gate","hosted_only":true,"needs":["Check","Lint"]}
    ]);
    fs::write(root.join("quality-readiness.json"), optional.to_string()).unwrap();
    let path = root.join(".git/evidence.json");
    let mut run = json!({"schema_version":1,"workflow":policy()["workflow"],"revision":head,"created_at":now(root),
        "jobs":[{"name":"Check","status":"success"},{"name":"Lint","status":"failure","failing_step":"ESLint"},
                {"name":"Gate","status":"success"}],
        "tools":{"quality":env!("CARGO_PKG_VERSION")}});
    fs::write(&path, run.to_string()).unwrap();
    let args = |command: &'static str| {
        let mut args = vec![command];
        args.push(if command == "release" {
            "doctor"
        } else {
            "diagnose"
        });
        args.extend(["--evidence", ".git/evidence.json"]);
        args
    };
    let release = |command, code| report(execute(root, &args(command)), code);
    let doctor = release("release", 0);
    let ci = &doctor["workflows"][".github/workflows/ci.yml"];
    let lint = ci["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|finding| finding["code"] == "optional-job-failed")
        .expect("the optional failure is reported");
    assert_eq!(lint["severity"], "warning");
    assert_eq!(lint["subject"], "Lint");
    assert_eq!(lint["reproduce"], json!(["pnpm", "lint"]));

    run["jobs"][2]["status"] = json!("skipped");
    fs::write(&path, run.to_string()).unwrap();
    assert_eq!(release("release", 1)["ok"], false);
    let diagnosed = release("ci", 1);
    let ci = &diagnosed["workflows"][".github/workflows/ci.yml"];
    assert_eq!(ci["diagnosis"]["upstream"][0]["name"], "Lint");
    assert_eq!(ci["diagnosis"]["upstream"][0]["required"], false);
    assert_eq!(
        ci["diagnosis"]["upstream"][0]["reproduce"],
        json!(["pnpm", "lint"])
    );
    assert_eq!(ci["diagnosis"]["downstream"][0]["name"], "Gate");
    assert_eq!(ci["diagnosis"]["downstream"][0]["required"], true);
    assert_eq!(ci["findings"][0]["code"], "job-blocked");
    assert_eq!(ci["findings"][0]["severity"], "error");
    assert_eq!(ci["findings"][0]["subject"], "Gate");
    assert!(
        ci["findings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|finding| finding["subject"] != "Smoke"),
        "an absent optional job adds no finding"
    );

    // A policy whose every job opts out has no gate and is refused.
    for job in optional["jobs"].as_array_mut().unwrap() {
        job["required"] = json!(false);
    }
    fs::write(root.join("quality-readiness.json"), optional.to_string()).unwrap();
    let output = execute(root, &args("release"));
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("at least one required job"));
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

const CI_WORKFLOW: &str = r#"name: CI
on:
  pull_request:
jobs:
  test:
    strategy:
      matrix:
        os: [ubuntu-latest, macos-latest]
    runs-on: ${{ matrix.os }}
    steps:
      - uses: actions/checkout@v6
      - run: cargo test --locked
  dynamic:
    name: Deploy ${{ github.ref_name }}
    needs: test
    runs-on: ubuntu-latest
    steps: [{ run: make deploy }]
  gate:
    needs: [dynamic]
    runs-on: ubuntu-latest
    steps: [{ run: "true" }]
"#;

const RELEASE_WORKFLOW: &str = r#"name: Release
on:
  push:
    tags: ["v*"]
jobs:
  publish:
    runs-on: ubuntu-latest
    steps: [{ uses: actions/checkout@v6 }]
"#;

fn workflows() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let directory = dir.path().join(".github/workflows");
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("ci.yml"), CI_WORKFLOW).unwrap();
    fs::write(directory.join("release.yml"), RELEASE_WORKFLOW).unwrap();
    dir
}

#[test]
fn readiness_generation_prints_the_policy_for_pull_request_workflows() {
    let dir = workflows();
    let root = dir.path();
    let printed = report(execute(root, &["ci", "readiness"]), 0);
    assert_eq!(printed["written"], Value::Null);
    let policy = &printed["policy"];
    assert_eq!(
        policy["workflow"],
        json!({"name":"CI","path":".github/workflows/ci.yml","event":"pull_request"})
    );
    let names: Vec<_> = policy["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|job| job["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["test (ubuntu-latest)", "test (macos-latest)", "gate"]
    );
    assert_eq!(
        policy["jobs"][0]["rerun"],
        json!(["cargo", "test", "--locked"])
    );
    assert_eq!(
        policy["jobs"][2]["needs"],
        json!(["test (ubuntu-latest)", "test (macos-latest)"])
    );
    let kinds: Vec<_> = printed["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| (note["kind"].as_str().unwrap(), note["job"].as_str()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("job-omitted", Some("dynamic")),
            ("needs-inherited", Some("gate"))
        ]
    );
    assert!(!root.join("quality-readiness.json").exists());

    let pretty = Command::new(env!("CARGO_BIN_EXE_quality"))
        .arg("--root")
        .arg(root)
        .args(["ci", "readiness"])
        .output()
        .unwrap();
    assert_eq!(pretty.status.code(), Some(0), "{pretty:?}");
    let printed_policy: Value = serde_json::from_slice(&pretty.stdout).unwrap();
    assert_eq!(&printed_policy, policy);
    let stderr = String::from_utf8_lossy(&pretty.stderr);
    assert!(stderr.contains("note[job-omitted] .github/workflows/ci.yml dynamic:"));
}

#[test]
fn readiness_generation_writes_once_and_feeds_the_existing_commands() {
    let dir = workflows();
    let root = dir.path();
    let written = report(execute(root, &["ci", "readiness", "--write"]), 0);
    assert_eq!(written["written"], "quality-readiness.json");
    let saved: Value =
        serde_json::from_slice(&fs::read(root.join("quality-readiness.json")).unwrap()).unwrap();
    assert_eq!(saved, written["policy"]);

    let again = execute(root, &["ci", "readiness", "--write"]);
    assert_eq!(again.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&again.stderr).contains("--force"));

    let both = report(
        execute(
            root,
            &[
                "ci",
                "readiness",
                "--write",
                "--force",
                "--workflow",
                ".github/workflows/ci.yml",
                "--workflow",
                "./.github/workflows/release.yml",
            ],
        ),
        0,
    );
    assert_eq!(both["policy"].as_array().map(Vec::len), Some(2));
    assert_eq!(both["policy"][1]["jobs"][0]["hosted_only"], true);
    assert_eq!(both["policy"][1]["workflow"]["event"], "push");

    let parity = execute(root, &["ci", "parity"]);
    assert!(matches!(parity.status.code(), Some(0 | 1)), "{parity:?}");
    let parity: Value = serde_json::from_slice(&parity.stdout).unwrap();
    assert!(parity["workflows"][".github/workflows/release.yml"].is_object());
}

#[cfg(unix)]
#[test]
fn readiness_generation_never_writes_through_a_symbolic_link() {
    let dir = workflows();
    let root = dir.path();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("victim.json");
    fs::write(&target, "keep me\n").unwrap();
    std::os::unix::fs::symlink(&target, root.join("quality-readiness.json")).unwrap();
    for args in [
        &["ci", "readiness", "--write"][..],
        &["ci", "readiness", "--write", "--force"],
    ] {
        let output = execute(root, args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("symbolic link"),
            "{args:?}: {output:?}"
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "keep me\n");
        assert!(root.join("quality-readiness.json").is_symlink());
    }

    // A linked folder inside the checkout is refused as well, with or without --force.
    std::os::unix::fs::symlink(outside.path(), root.join("linked")).unwrap();
    for force in [false, true] {
        let mut args = vec![
            "ci",
            "readiness",
            "--write",
            "--policy",
            "linked/policy.json",
        ];
        if force {
            args.push("--force");
        }
        let output = execute(root, &args);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("symbolic link"));
        assert!(!outside.path().join("policy.json").exists());
    }

    // A dangling link is never created through either.
    let dangling = outside.path().join("missing.json");
    std::os::unix::fs::symlink(&dangling, root.join("dangling.json")).unwrap();
    let output = execute(
        root,
        &[
            "ci",
            "readiness",
            "--write",
            "--force",
            "--policy",
            "dangling.json",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(!dangling.exists());
}

#[test]
fn readiness_generation_replaces_atomically_and_keeps_no_clobber() {
    let dir = workflows();
    let root = dir.path();
    let policy = root.join("quality-readiness.json");
    fs::write(&policy, "existing\n").unwrap();
    let original = root.join("original.json");
    fs::hard_link(&policy, &original).unwrap();
    let again = execute(root, &["ci", "readiness", "--write"]);
    assert_eq!(again.status.code(), Some(2), "{again:?}");
    assert!(String::from_utf8_lossy(&again.stderr).contains("--force"));
    assert_eq!(fs::read_to_string(&policy).unwrap(), "existing\n");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&policy, fs::Permissions::from_mode(0o640)).unwrap();
    }
    let written = report(execute(root, &["ci", "readiness", "--write", "--force"]), 0);
    let saved: Value = serde_json::from_slice(&fs::read(&policy).unwrap()).unwrap();
    assert_eq!(saved, written["policy"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&policy).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
    }
    // Atomic replacement must leave other links to the original inode intact.
    assert_eq!(fs::read_to_string(original).unwrap(), "existing\n");

    // A folder at the policy path is not a file to replace.
    let output = execute(
        root,
        &[
            "ci",
            "readiness",
            "--write",
            "--force",
            "--policy",
            ".github",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("not a regular file"));
    assert!(root.join(".github/workflows/ci.yml").is_file());
}

#[test]
fn readiness_generation_rejects_unsafe_input() {
    let dir = workflows();
    let root = dir.path();
    for args in [
        &["ci", "readiness", "--force"][..],
        &["ci", "readiness", "--workflow", "ci.yml"],
        &[
            "ci",
            "readiness",
            "--workflow",
            ".github/workflows/../ci.yml",
        ],
        &[
            "ci",
            "readiness",
            "--workflow",
            ".github/workflows/missing.yml",
        ],
        &[
            "ci",
            "readiness",
            "--workflow",
            ".github/workflows/ci.yml",
            "--workflow",
            ".github/workflows/ci.yml",
        ],
    ] {
        let output = execute(root, args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
    }
    let empty = tempfile::tempdir().unwrap();
    let output = execute(empty.path(), &["ci", "readiness"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--workflow"));
}

// The shape of this repository's dependency-review.yml and the workflow it calls.
const DEPENDENCY_REVIEW: &str = r#"name: Dependency Review
on:
  pull_request:
    branches: [main]
    paths: ["Cargo.lock"]
permissions: {}
jobs:
  review:
    permissions:
      contents: read
    uses: ./.github/workflows/reusable-dependency-review.yml
"#;

const REUSABLE_DEPENDENCY_REVIEW: &str = r#"name: Reusable dependency review
on:
  workflow_call:
    inputs:
      fail-on-severity: { type: string, default: moderate }
permissions: {}
jobs:
  review:
    name: Review dependency changes
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v6
      - uses: actions/dependency-review-action@v5
        with:
          fail-on-severity: ${{ inputs.fail-on-severity }}
"#;

const DYNAMIC_WORKFLOW: &str = r#"name: Dynamic
on: pull_request
jobs:
  deploy:
    name: Deploy ${{ github.ref_name }}
    runs-on: ubuntu-latest
    steps: [{ run: make deploy }]
"#;

fn add_workflow(root: &Path, name: &str, text: &str) {
    fs::write(root.join(".github/workflows").join(name), text).unwrap();
}

fn pretty(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quality"))
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

fn note_kinds(printed: &Value) -> Vec<(String, String, Option<String>)> {
    printed["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| {
            (
                note["kind"].as_str().unwrap().to_owned(),
                note["workflow"].as_str().unwrap().to_owned(),
                note["job"].as_str().map(str::to_owned),
            )
        })
        .collect()
}

#[test]
fn readiness_generation_resolves_local_reusable_workflows() {
    let dir = workflows();
    let root = dir.path();
    add_workflow(root, "dependency-review.yml", DEPENDENCY_REVIEW);
    add_workflow(
        root,
        "reusable-dependency-review.yml",
        REUSABLE_DEPENDENCY_REVIEW,
    );
    let printed = report(execute(root, &["ci", "readiness"]), 0);
    assert_eq!(printed["omitted"], json!([]));
    let policies = printed["policy"].as_array().expect("two workflows");
    let paths: Vec<_> = policies
        .iter()
        .map(|policy| policy["workflow"]["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        [
            ".github/workflows/ci.yml",
            ".github/workflows/dependency-review.yml"
        ],
        "the called workflow runs only on workflow_call, so it is not a policy of its own"
    );
    assert_eq!(
        policies[1]["workflow"],
        json!({
            "name": "Dependency Review",
            "path": ".github/workflows/dependency-review.yml",
            "event": "pull_request"
        })
    );
    let jobs = policies[1]["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0]["name"], "review / Review dependency changes");
    assert_eq!(jobs[0]["hosted_only"], true);
    let review = note_kinds(&printed)
        .into_iter()
        .filter(|(_, workflow, _)| workflow == ".github/workflows/dependency-review.yml")
        .map(|(kind, _, job)| (kind, job))
        .collect::<Vec<_>>();
    assert_eq!(
        review,
        [
            ("path-filtered".to_owned(), None),
            ("rerun-missing".to_owned(), Some("review".to_owned()))
        ]
    );

    let written = report(execute(root, &["ci", "readiness", "--write"]), 0);
    assert_eq!(written["written"], "quality-readiness.json");
    let parity = execute(root, &["ci", "parity"]);
    assert!(matches!(parity.status.code(), Some(0 | 1)), "{parity:?}");
}

#[test]
fn readiness_discovery_reports_omitted_workflows_and_never_writes_them() {
    let dir = workflows();
    let root = dir.path();
    add_workflow(root, "dynamic.yml", DYNAMIC_WORKFLOW);
    let printed = report(execute(root, &["ci", "readiness"]), 0);
    assert_eq!(printed["omitted"], json!([".github/workflows/dynamic.yml"]));
    assert_eq!(
        printed["policy"]["workflow"]["path"], ".github/workflows/ci.yml",
        "the other workflow is still previewed"
    );
    let dynamic: Vec<_> = note_kinds(&printed)
        .into_iter()
        .filter(|(_, workflow, _)| workflow == ".github/workflows/dynamic.yml")
        .map(|(kind, _, job)| (kind, job))
        .collect();
    assert_eq!(
        dynamic,
        [
            ("job-omitted".to_owned(), Some("deploy".to_owned())),
            ("workflow-omitted".to_owned(), None)
        ]
    );

    let text = pretty(root, &["ci", "readiness"]);
    assert_eq!(text.status.code(), Some(0), "{text:?}");
    let previewed: Value = serde_json::from_slice(&text.stdout).unwrap();
    assert_eq!(previewed, printed["policy"]);
    let stderr = String::from_utf8_lossy(&text.stderr);
    assert!(
        stderr.contains("note[workflow-omitted] .github/workflows/dynamic.yml: left out because")
    );
    assert!(
        stderr.contains("Omitted 1 of 2 discovered workflows"),
        "{stderr}"
    );

    for args in [
        &["ci", "readiness", "--write"][..],
        &["ci", "readiness", "--write", "--force"],
    ] {
        let refused = execute(root, args);
        assert_eq!(refused.status.code(), Some(2), "{args:?}: {refused:?}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(stderr.contains("not writing"), "{stderr}");
        assert!(stderr.contains(".github/workflows/dynamic.yml"), "{stderr}");
        assert!(!root.join("quality-readiness.json").exists());
    }

    let explicit = execute(
        root,
        &[
            "ci",
            "readiness",
            "--workflow",
            ".github/workflows/dynamic.yml",
        ],
    );
    assert_eq!(explicit.status.code(), Some(2), "{explicit:?}");
    assert!(String::from_utf8_lossy(&explicit.stderr).contains("write the policy by hand"));

    let written = report(
        execute(
            root,
            &[
                "ci",
                "readiness",
                "--write",
                "--workflow",
                ".github/workflows/ci.yml",
            ],
        ),
        0,
    );
    assert_eq!(written["omitted"], json!([]));
    assert!(root.join("quality-readiness.json").exists());
}

#[test]
fn readiness_discovery_fails_when_every_workflow_is_omitted_or_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join(".github/workflows")).unwrap();
    add_workflow(root, "dynamic.yml", DYNAMIC_WORKFLOW);
    add_workflow(
        root,
        "remote.yml",
        "on: pull_request\njobs:\n  call:\n    uses: owner/repo/.github/workflows/x.yml@v1\n",
    );
    let output = execute(root, &["ci", "readiness"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("write the policy by hand"), "{stderr}");
    assert!(stderr.contains(".github/workflows/remote.yml"), "{stderr}");

    let dir = workflows();
    let root = dir.path();
    add_workflow(
        root,
        "broken.yml",
        "on: pull_request\njobs:\n  a: {needs: a}\n",
    );
    let output = execute(root, &["ci", "readiness"]);
    assert_eq!(
        output.status.code(),
        Some(2),
        "an invalid workflow is never omitted"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("needs itself"));
}

#[test]
fn readiness_reusable_calls_fail_closed() {
    let call = |uses: &str| {
        format!(
            "on: pull_request\njobs:\n  keep:\n    steps: [{{ run: make }}]\n  call:\n    uses: '{uses}'\n"
        )
    };
    for (uses, called, reason) in [
        (
            "./.github/workflows/../secret.yml",
            None,
            "not `./.github/workflows/<file>.yml`",
        ),
        ("./.github/workflows/missing.yml", None, "cannot be read"),
        (
            "./.github/workflows/called.yml",
            Some("on: push\njobs:\n  a: {}\n"),
            "does not run on workflow_call",
        ),
    ] {
        let dir = workflows();
        let root = dir.path();
        add_workflow(root, "caller.yml", &call(uses));
        if let Some(called) = called {
            add_workflow(root, "called.yml", called);
        }
        for args in [
            &["ci", "readiness"][..],
            &[
                "ci",
                "readiness",
                "--workflow",
                ".github/workflows/caller.yml",
            ],
        ] {
            let output = execute(root, args);
            assert_eq!(output.status.code(), Some(2), "{uses} {args:?}: {output:?}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains(reason), "{uses}: {stderr}");
        }
        assert!(!root.join("quality-readiness.json").exists());
    }
}

#[cfg(unix)]
#[test]
fn readiness_never_follows_called_workflows_out_of_the_checkout() {
    use std::os::unix::fs::symlink;
    let outside = tempfile::tempdir().unwrap();
    fs::write(
        outside.path().join("called.yml"),
        REUSABLE_DEPENDENCY_REVIEW,
    )
    .unwrap();

    let dir = workflows();
    let root = dir.path();
    add_workflow(
        root,
        "dependency-review.yml",
        &DEPENDENCY_REVIEW.replace("reusable-dependency-review.yml", "called.yml"),
    );
    symlink(
        outside.path().join("called.yml"),
        root.join(".github/workflows/called.yml"),
    )
    .unwrap();
    let output = execute(root, &["ci", "readiness"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("not a regular file"));

    // A workflow directory that is itself a link out of the repository.
    let linked = tempfile::tempdir().unwrap();
    let workflows_outside = outside.path().join("workflows");
    fs::create_dir_all(&workflows_outside).unwrap();
    fs::write(workflows_outside.join("ci.yml"), CI_WORKFLOW).unwrap();
    fs::write(
        workflows_outside.join("dependency-review.yml"),
        DEPENDENCY_REVIEW,
    )
    .unwrap();
    fs::write(
        workflows_outside.join("reusable-dependency-review.yml"),
        REUSABLE_DEPENDENCY_REVIEW,
    )
    .unwrap();
    fs::create_dir_all(linked.path().join(".github")).unwrap();
    symlink(&workflows_outside, linked.path().join(".github/workflows")).unwrap();
    let output = execute(linked.path(), &["ci", "readiness"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("outside the repository"),
        "{output:?}"
    );
}

/// Runs `quality <command> --pr 12` against a fake `gh` that answers the pull request, its runs
/// with `RUN_NAME`, the jobs of run 22 and the metadata of workflow 7 with `WORKFLOW`.
#[cfg(unix)]
fn hosted(command: &[&str], run_name: &str, workflow: &str) -> std::process::Output {
    use std::os::unix::fs::PermissionsExt;
    let (dir, head) = repo();
    let root = dir.path();
    let gh = root.join(".git/gh");
    let fake = r#"#!/bin/sh
case "$2" in
    repos/team/repo/pulls/12) echo '{"head":"HEAD_SHA","base":"base"}';;
    repos/team/repo/actions/runs\?*)
        echo '[
          {"id":22,"workflow_id":7,"head_sha":"HEAD_SHA","path":".github/workflows/ci.yml","name":"RUN_NAME","html_url":"https://github.com/team/repo/actions/runs/22","created_at":"TIME","pull_requests":[{"number":12,"head":{"sha":"HEAD_SHA"},"base":{"sha":"base"}}]},
          {"id":23,"workflow_id":7,"head_sha":"HEAD_SHA","path":".github/workflows/ci.yml","name":"RUN_NAME","html_url":"https://github.com/team/repo/actions/runs/23","created_at":"TIME","pull_requests":[{"number":12,"head":{"sha":"HEAD_SHA"},"base":{"sha":"other"}}]}
        ]';;
    repos/team/repo/actions/runs/22/jobs\?*)
        echo '[{"name":"Check","head_sha":"HEAD_SHA","conclusion":"failure","step":"Compile","html_url":"https://github.com/team/repo/actions/runs/22/job/1"},{"name":"Gate","head_sha":"HEAD_SHA","conclusion":"skipped","html_url":"https://github.com/team/repo/actions/runs/22/job/2"}]';;
    repos/team/repo/actions/workflows/7) echo 'WORKFLOW';;
    *) exit 1;;
esac
"#;
    fs::write(
        &gh,
        fake.replace("HEAD_SHA", &head)
            .replace("TIME", &now(root))
            .replace("RUN_NAME", run_name)
            .replace("WORKFLOW", workflow),
    )
    .unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
    Command::new(env!("CARGO_BIN_EXE_quality"))
        .env("GITHUB_REPOSITORY", "team/repo")
        .env("PATH", root.join(".git"))
        .current_dir(root)
        .args(command)
        .args(["--pr", "12", "--format", "json"])
        .output()
        .unwrap()
}

#[cfg(unix)]
#[test]
fn hosted_results_are_scoped_to_pr_base_head_and_latest_run() {
    // The run carries the workflow's name, so its metadata is not read.
    let result = report(hosted(&["ci", "diagnose"], "CI", "not json"), 1);
    let ci = &result["workflows"][".github/workflows/ci.yml"];
    assert_eq!(ci["evidence"]["run_id"], "22");
    assert_eq!(ci["diagnosis"]["upstream"][0]["failing_step"], "Compile");
}

#[cfg(unix)]
#[test]
fn hosted_runs_with_a_custom_run_name_use_the_workflow_name() {
    let run_name = "CI · PR 12 · base base";
    let ci_workflow = r#"{"name":"CI","path":".github/workflows/ci.yml"}"#;
    let result = report(hosted(&["release", "doctor"], run_name, ci_workflow), 1);
    let ci = &result["workflows"][".github/workflows/ci.yml"];
    assert_eq!(ci["evidence"]["workflow"], "CI");
    let codes: Vec<_> = ci["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|finding| finding["code"].as_str().unwrap())
        .collect();
    assert!(!codes.contains(&"workflow-mismatch"), "{codes:?}");
    assert!(codes.contains(&"job-failed"), "{codes:?}");

    // A workflow with another name is still a mismatch.
    let renamed = r#"{"name":"Other","path":".github/workflows/ci.yml"}"#;
    let result = report(hosted(&["release", "doctor"], run_name, renamed), 1);
    let ci = &result["workflows"][".github/workflows/ci.yml"];
    assert!(
        ci["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| finding["code"] == "workflow-mismatch"),
        "{ci}"
    );

    // Metadata for a different workflow file is refused.
    let elsewhere = r#"{"name":"CI","path":".github/workflows/other.yml"}"#;
    let output = hosted(&["release", "doctor"], run_name, elsewhere);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("different workflow file"),
        "{output:?}"
    );
}

#[test]
fn repository_policy_matches_the_required_release_workflows() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let config: Value = yaml_serde::from_str(include_str!("../../../quality.yml")).unwrap();
    let workflows: Vec<_> = config["release"]["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| format!(".github/workflows/{}", file.as_str().unwrap()))
        .collect();
    let mut args = vec!["ci", "readiness"];
    for file in &workflows {
        args.extend(["--workflow", file]);
    }
    let generated = report(execute(&root, &args), 0);
    let policy: Value =
        serde_json::from_str(include_str!("../../../quality-readiness.json")).unwrap();
    assert_eq!(
        policy, generated["policy"],
        "Review the required jobs and regenerate quality-readiness.json as described in RELEASING.md"
    );
}
