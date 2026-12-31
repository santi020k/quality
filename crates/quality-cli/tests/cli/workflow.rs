use std::fs;
use std::path::Path;

use crate::support::quality;

/// The `with` inputs of the generated shared workflow.
fn shared_inputs(root: &Path) -> serde_json::Value {
    let text = fs::read_to_string(root.join(".github/workflows/quality.yml")).unwrap();
    let workflow: serde_json::Value = yaml_serde::from_str(&text).unwrap();
    workflow["jobs"]["ci"]["with"].clone()
}

fn pnpm_fixture() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("pnpm-lock.yaml"),
        "lockfileVersion: '9.0'\n",
    )
    .unwrap();
    temp
}

#[test]
fn shared_ci_needs_no_flags_and_caches_on_the_default_branch() {
    let temp = pnpm_fixture();
    let root = temp.path();
    let output = quality(root, &["ci", "github"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let inputs = shared_inputs(root);
    assert_eq!(inputs["command"], "quality check --full --require-checks");
    assert_eq!(
        inputs["pull-request-command"],
        r#"quality check --changed "$QUALITY_BASE_REF" --require-checks"#
    );
    assert_eq!(inputs["fetch-depth"], 0);
    assert_eq!(inputs["quality-cache"], true);
    assert_eq!(inputs["quality-cache-save"], "default-branch");
    assert_eq!(inputs["cache-save"], "default-branch");
    // No Turbo config at the root, so no task cache.
    assert!(inputs.get("task-cache-path").is_none(), "{inputs}");

    // A root Turbo config is detected without --turbo-cache.
    fs::write(root.join("turbo.json"), "{}").unwrap();
    let args = ["ci", "github", "--shared-ref", "v6.0.0", "--force"];
    assert!(quality(root, &args).status.success());
    let inputs = shared_inputs(root);
    assert_eq!(inputs["task-cache-path"], ".turbo/cache");
    assert_eq!(inputs["task-cache-config-path"], "turbo.json");
    assert_eq!(inputs["task-cache-save"], "default-branch");

    // A Turbo config inside a package is not the root config.
    fs::remove_file(root.join("turbo.json")).unwrap();
    fs::create_dir_all(root.join("packages/app")).unwrap();
    fs::write(root.join("packages/app/turbo.jsonc"), "{}").unwrap();
    assert!(quality(root, &args).status.success());
    assert!(shared_inputs(root).get("task-cache-path").is_none());
}

#[test]
fn v6_shared_ci_keeps_explicit_commands_and_turbo_validation() {
    let temp = pnpm_fixture();
    let root = temp.path();
    let base = ["ci", "github", "--shared-ref", "v6.0.0", "--force"];

    // An explicit command is not paired with the default pull-request command.
    let mut args = base.to_vec();
    args.extend(["--command", "pnpm run verify"]);
    assert!(quality(root, &args).status.success());
    let inputs = shared_inputs(root);
    assert_eq!(inputs["command"], "pnpm run verify");
    assert!(inputs.get("pull-request-command").is_none(), "{inputs}");
    assert_eq!(inputs["quality-cache"], true);
    assert_eq!(inputs["cache-save"], "default-branch");

    // An explicit pull-request command keeps the default command for other events.
    let mut args = base.to_vec();
    args.extend(["--pull-request-command", "pnpm run check:changed"]);
    assert!(quality(root, &args).status.success());
    let inputs = shared_inputs(root);
    assert_eq!(inputs["command"], "quality check --full --require-checks");
    assert_eq!(inputs["pull-request-command"], "pnpm run check:changed");

    // --turbo-cache still requires a root config instead of quietly skipping the cache.
    let mut args = base.to_vec();
    args.push("--turbo-cache");
    let output = quality(root, &args);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("--turbo-cache requires turbo.json or turbo.jsonc"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::write(root.join("turbo.jsonc"), "{}").unwrap();
    assert!(quality(root, &args).status.success());
    assert_eq!(shared_inputs(root)["task-cache-config-path"], "turbo.jsonc");
}

#[test]
fn ci_generates_a_workflow_without_overwriting_by_default() {
    let temp = tempfile::tempdir().unwrap();
    let install = "cargo install --git https://github.com/acme/quality --tag v0.1.0 --locked";
    let first = quality(temp.path(), &["ci", "github", "--install", install]);
    assert!(first.status.success());
    let workflow = temp.path().join(".github/workflows/quality.yml");
    assert!(workflow.exists());
    let workflow_text = fs::read_to_string(&workflow).unwrap();
    assert!(workflow_text.contains("quality check --format github --sarif quality.sarif"));
    assert!(workflow_text.contains("upload-sarif"));
    assert!(workflow_text.contains(install));
    assert!(workflow_text.contains("runs-on: ubuntu-latest"));
    assert!(workflow_text.contains("dtolnay/rust-toolchain"));
    assert!(!workflow_text.contains("__QUALITY_INSTALL_COMMAND__"));
    assert!(!workflow_text.contains("__QUALITY_RUNNER__"));
    assert!(!workflow_text.contains("__QUALITY_PROJECT_SETUP__"));
    let generated: serde_json::Value = yaml_serde::from_str(&workflow_text).unwrap();
    assert!(
        generated["run-name"]
            .as_str()
            .unwrap()
            .starts_with("Check code quality")
    );
    for step in generated["jobs"]["quality"]["steps"].as_array().unwrap() {
        if step.get("uses").is_some() {
            assert!(
                step["name"]
                    .as_str()
                    .is_some_and(|name| !name.trim().is_empty()),
                "{step}"
            );
        }
    }

    let second = quality(temp.path(), &["ci", "github", "--install", install]);
    assert_eq!(second.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&second.stderr).contains("--force"));
}

#[test]
fn ci_generates_pnpm_setup_and_dependency_installation() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("package.json"), "{}\n").unwrap();
    fs::write(
        temp.path().join("pnpm-lock.yaml"),
        "lockfileVersion: '9.0'\n",
    )
    .unwrap();

    let output = quality(
        temp.path(),
        &[
            "ci",
            "github",
            "--install",
            "curl -fsSL https://example.test/install | sh",
        ],
    );

    assert!(output.status.success());
    let workflow = fs::read_to_string(temp.path().join(".github/workflows/quality.yml")).unwrap();
    assert!(workflow.contains("pnpm/action-setup"));
    assert!(workflow.contains("cache: pnpm"));
    assert!(workflow.contains("pnpm install --frozen-lockfile"));
    assert!(!workflow.contains("dtolnay/rust-toolchain"));
    let _: yaml_serde::Value = yaml_serde::from_str(&workflow).unwrap();
}

#[test]
fn ci_uses_macos_and_installs_configured_swift_tools() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("Package.swift"),
        "// swift-tools-version: 6.0\n",
    )
    .unwrap();
    fs::write(temp.path().join("Sources.swift"), "struct App {}\n").unwrap();
    fs::write(temp.path().join(".swiftlint.yml"), "\n").unwrap();
    fs::write(temp.path().join(".swiftformat"), "\n").unwrap();

    let output = quality(
        temp.path(),
        &["ci", "github", "--install", "./install-quality"],
    );

    assert!(output.status.success());
    let workflow = fs::read_to_string(temp.path().join(".github/workflows/quality.yml")).unwrap();
    assert!(workflow.contains("runs-on: macos-latest"));
    assert!(workflow.contains("brew install swiftlint"));
    assert!(workflow.contains("brew install swiftformat"));
}

#[test]
fn ci_keeps_incidental_swift_sources_on_linux() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("NativeBridge.swift"),
        "struct NativeBridge {}\n",
    )
    .unwrap();

    let output = quality(
        temp.path(),
        &["ci", "github", "--install", "./install-quality"],
    );

    assert!(output.status.success());
    let workflow = fs::read_to_string(temp.path().join(".github/workflows/quality.yml")).unwrap();
    assert!(workflow.contains("runs-on: ubuntu-latest"));
}

#[test]
fn ci_installs_actionlint_when_the_repository_uses_it() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join(".github/workflows")).unwrap();
    fs::write(
        temp.path().join(".github/workflows/actionlint.yml"),
        "name: actionlint\n",
    )
    .unwrap();

    let output = quality(
        temp.path(),
        &["ci", "github", "--install", "./install-quality"],
    );

    assert!(output.status.success());
    let workflow = fs::read_to_string(temp.path().join(".github/workflows/quality.yml")).unwrap();
    assert!(workflow.contains("go install github.com/rhysd/actionlint/cmd/actionlint@v1.7.12"));
}

/// The reusable workflow does not install actionlint, so a pnpm project that requires linting its
/// workflows keeps the native setup unless a flag chooses the shared workflow.
#[test]
fn automatic_shared_ci_keeps_actionlint_setup_for_other_workflows() {
    let shared = "reusable-pnpm-ci.yml";
    let actionlint = "go install github.com/rhysd/actionlint/cmd/actionlint@v1.7.12";
    let workflow = |root: &Path| fs::read_to_string(root.join(".github/workflows/quality.yml"));

    // Regenerating only the generated workflow keeps the shared workflow.
    let temp = pnpm_fixture();
    let root = temp.path();
    for _ in 0..2 {
        assert!(quality(root, &["ci", "github", "--force"]).status.success());
        assert!(workflow(root).unwrap().contains(shared));
    }

    // A workflow running actionlint or an actionlint configuration needs native setup.
    for (name, contents) in [
        (
            ".github/workflows/release.yaml",
            "steps:\n  - run: actionlint\n",
        ),
        (
            ".github/actionlint.yaml",
            "self-hosted-runner:\n  labels: []\n",
        ),
    ] {
        let temp = pnpm_fixture();
        let root = temp.path();
        fs::create_dir_all(root.join(".github/workflows")).unwrap();
        fs::write(root.join(name), contents).unwrap();
        assert!(quality(root, &["ci", "github"]).status.success());
        let text = workflow(root).unwrap();
        assert!(!text.contains(shared), "{name}: {text}");
        assert!(text.contains(actionlint), "{name}: {text}");

        // An explicit reference still chooses the shared workflow.
        let args = ["ci", "github", "--shared-ref", "v6.0.0", "--force"];
        assert!(quality(root, &args).status.success());
        assert!(workflow(root).unwrap().contains(shared), "{name}");
    }
}

#[test]
fn ci_rejects_multiline_install_commands() {
    let temp = tempfile::tempdir().unwrap();
    let output = quality(
        temp.path(),
        &["ci", "github", "--install", "first line\nsecond line"],
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("one non-empty command line"));
    assert!(!temp.path().join(".github/workflows/quality.yml").exists());
}

#[test]
fn ci_generates_a_thin_shared_pnpm_workflow() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("pnpm-lock.yaml"),
        "lockfileVersion: '9.0'\n",
    )
    .unwrap();
    fs::write(temp.path().join(".node-version"), "22.23.1\n").unwrap();
    let reference = "0123456789abcdef0123456789abcdef01234567";
    let output = quality(
        temp.path(),
        &[
            "ci",
            "github",
            "--shared-ref",
            reference,
            "--command",
            "pnpm run verify",
        ],
    );

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let workflow = fs::read_to_string(temp.path().join(".github/workflows/quality.yml")).unwrap();
    assert!(workflow.contains(&format!(
        "uses: santi020k/quality/.github/workflows/reusable-pnpm-ci.yml@{reference} # v{}",
        env!("CARGO_PKG_VERSION")
    )));
    assert!(workflow.contains("run-name: Check code quality"));
    // Without a version, the reusable workflow would not install Quality.
    assert!(workflow.contains(&format!("version: \"v{}\"", env!("CARGO_PKG_VERSION"))));
    assert!(workflow.contains("node-version-file: .node-version"));
    assert!(workflow.contains("pnpm-version: \"12.31.0\""));
    assert!(workflow.contains("command: \"pnpm run verify\""));
    yaml_serde::from_str::<yaml_serde::Value>(&workflow).expect("generated workflow must be YAML");
}

#[test]
fn shared_ci_generates_turbo_cache_and_an_event_specific_command_on_request() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("pnpm-lock.yaml"), "").unwrap();
    let pr_command = r#"pnpm run check:root && pnpm exec turbo run test --affected"#;
    let args = [
        "ci",
        "github",
        "--shared-ref",
        "v3.0.0",
        "--command",
        "pnpm run verify",
        "--pull-request-command",
        pr_command,
        "--turbo-cache",
    ];
    assert_eq!(quality(root, &args).status.code(), Some(2));
    let path = root.join(".github/workflows/quality.yml");
    assert!(!path.exists());
    fs::write(root.join("turbo.jsonc"), "{}").unwrap();
    assert!(quality(root, &args).status.success());
    let workflow: serde_json::Value = yaml_serde::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(workflow["on"].get("merge_group").is_some());
    // An approving review must rerun the gate so a reviewed Pawl policy change can pass.
    assert_eq!(
        workflow["on"]["pull_request_review"]["types"],
        serde_json::json!(["submitted"])
    );
    let inputs = &workflow["jobs"]["ci"]["with"];
    assert_eq!(inputs["command"], "pnpm run verify");
    assert_eq!(inputs["pull-request-command"], pr_command);
    assert_eq!(inputs["fetch-depth"], 0);
    assert_eq!(inputs["task-cache-path"], ".turbo/cache");
    assert_eq!(inputs["task-cache-config-path"], "turbo.jsonc");
    assert_eq!(inputs["task-cache-save"], "default-branch");

    // The project's pin decides the version, and a tag needs no comment.
    let current = env!("CARGO_PKG_VERSION");
    fs::write(root.join(".quality-version"), format!("{current}\n")).unwrap();
    let mut forced = args.to_vec();
    forced.push("--force");
    assert!(quality(root, &forced).status.success());
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("reusable-pnpm-ci.yml@v3.0.0\n"), "{text}");
    let workflow: serde_json::Value = yaml_serde::from_str(&text).unwrap();
    assert_eq!(
        workflow["jobs"]["ci"]["with"]["version"],
        format!("v{current}").as_str()
    );

    // A prerelease pin installs its own release tag, even when it differs from the running
    // release. It precedes the running stable release within the same major, so it is accepted.
    let prerelease = concat!(
        env!("CARGO_PKG_VERSION_MAJOR"),
        ".",
        env!("CARGO_PKG_VERSION_MINOR"),
        ".",
        env!("CARGO_PKG_VERSION_PATCH"),
        "-rc.1"
    );
    assert_ne!(prerelease, current);
    fs::write(root.join(".quality-version"), format!("{prerelease}\n")).unwrap();
    assert!(quality(root, &forced).status.success());
    let workflow: serde_json::Value = yaml_serde::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        workflow["jobs"]["ci"]["with"]["version"],
        format!("v{prerelease}").as_str()
    );

    // A pin that names no release fails before it reaches CI.
    fs::write(root.join(".quality-version"), "4.3\n").unwrap();
    let output = quality(root, &forced);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("invalid version `4.3` in .quality-version"),
        "{stderr}"
    );
}

#[test]
fn ci_shared_workflow_uses_only_root_markers_and_repository_pnpm() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join("packages/app")).unwrap();
    fs::write(
        temp.path().join("packages/app/pnpm-lock.yaml"),
        "lockfileVersion: '9.0'\n",
    )
    .unwrap();
    fs::write(temp.path().join("packages/app/.node-version"), "22.23.1\n").unwrap();

    let missing_root_lock = quality(
        temp.path(),
        &[
            "ci",
            "github",
            "--shared-ref",
            "v1.1.0",
            "--command",
            "pnpm run verify",
        ],
    );
    assert_eq!(missing_root_lock.status.code(), Some(2));

    fs::write(
        temp.path().join("pnpm-lock.yaml"),
        "lockfileVersion: '9.0'\n",
    )
    .unwrap();
    fs::write(
        temp.path().join("package.json"),
        r#"{"packageManager":"pnpm@10.28.1"}"#,
    )
    .unwrap();
    let output = quality(
        temp.path(),
        &[
            "ci",
            "github",
            "--shared-ref",
            "v1.1.0",
            "--command",
            "pnpm run verify",
        ],
    );
    assert!(output.status.success());
    let workflow = fs::read_to_string(temp.path().join(".github/workflows/quality.yml")).unwrap();
    assert!(workflow.contains("node-version: \"26\""));
    assert!(!workflow.contains("node-version-file:"));
    assert!(!workflow.contains("pnpm-version:"));
}

#[test]
fn ci_shared_workflow_requires_pnpm() {
    let temp = tempfile::tempdir().unwrap();
    let defaulted = quality(temp.path(), &["ci", "github", "--shared-ref", "v6.0.0"]);
    assert_eq!(defaulted.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&defaulted.stderr)
            .contains("--shared-ref requires a pnpm-lock.yaml repository")
    );

    let missing_pnpm = quality(
        temp.path(),
        &[
            "ci",
            "github",
            "--shared-ref",
            "v1.1.0",
            "--command",
            "pnpm run verify",
        ],
    );
    assert_eq!(missing_pnpm.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&missing_pnpm.stderr)
            .contains("--shared-ref requires a pnpm-lock.yaml repository")
    );
}

#[test]
fn ci_requires_a_subcommand_before_workflow_options() {
    let temp = tempfile::tempdir().unwrap();
    for args in [
        &["ci"][..],
        &["ci", "--install", "./install-quality"],
        &["ci", "--shared-ref", "v3.0.0", "--command", "pnpm test"],
        &["ci", "--force", "github", "--install", "./install-quality"],
    ] {
        let output = quality(temp.path(), args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(!temp.path().join(".github").exists());
    }
}

fn push_to(root: &Path, destination: &str) -> std::process::Output {
    use crate::support::isolated_command;
    use std::io::Write;
    use std::process::Stdio;

    let revision = isolated_command("git")
        .current_dir(root)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert!(revision.status.success());
    let head = String::from_utf8(revision.stdout).unwrap();
    let head = head.trim();
    let mut child = isolated_command(env!("CARGO_BIN_EXE_quality"))
        .current_dir(root)
        .args(["hooks", "run", "pre-push"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        child.stdin.take().unwrap(),
        "HEAD {head} refs/heads/{destination} {}",
        "0".repeat(head.len())
    )
    .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn generated_ci_owns_the_suite_without_repository_configuration() {
    use crate::support::{git, initialize_git};
    for pnpm in [false, true] {
        let temp = if pnpm {
            pnpm_fixture()
        } else {
            tempfile::tempdir().unwrap()
        };
        let root = temp.path();
        initialize_git(root);
        let generated = quality(root, &["ci", "github"]);
        assert!(generated.status.success(), "{generated:?}");
        let file = root.join(".github/workflows/quality.yml");
        let text = fs::read_to_string(&file).unwrap();
        assert!(!text.contains("__QUALITY_"));
        assert!(text.contains(&format!("@v{}", env!("CARGO_PKG_VERSION"))));
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "Enable hosted checks"]);
        let push = push_to(root, "main");
        assert!(push.status.success(), "{push:?}");
        assert!(
            String::from_utf8_lossy(&push.stderr).contains("CI runs `quality check --full`"),
            "{push:?}"
        );
        assert!(!root.join("quality.yml").exists());
        fs::write(
            root.join("quality.yml"),
            "version: 1\ntasks:\n  required: [missing-fixture-check]\n",
        )
        .unwrap();
        git(root, &["add", "quality.yml"]);
        git(root, &["commit", "-qm", "Require a local check"]);
        let feature = push_to(root, "feature/topic");
        assert!(!feature.status.success(), "{feature:?}");
        assert!(
            !String::from_utf8_lossy(&feature.stderr).contains("CI runs"),
            "{feature:?}"
        );
        assert!(push_to(root, "main").status.success());
        fs::write(root.join(".github/workflows/deploy.yml"),
                  "on: push\njobs:\n  publish:\n    steps:\n      - run: npm test\n      - run: npm publish\n").unwrap();
        let rejected = quality(root, &["hooks", "run", "pre-push"]);
        assert!(!rejected.status.success());
        assert!(
            String::from_utf8_lossy(&rejected.stderr).contains("deployment policy failed"),
            "{rejected:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn pushes_to_local_mirrors_and_other_hosts_run_steps_that_github_ci_owns() {
    use crate::support::{git, initialize_git, isolated_command};
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    initialize_git(root);
    fs::create_dir_all(root.join(".github/workflows")).unwrap();
    fs::write(
        root.join(".github/workflows/build.yml"),
        format!("on: push\njobs:\n  validate:\n    runs-on: ubuntu-latest\n    steps:\n{CHECKOUT}      - run: pnpm test\n"),
    )
    .unwrap();
    fs::write(
        root.join("quality.yml"),
        "version: 1\nhooks:\n  pre-push:\n    - run: [pnpm, test]\n",
    )
    .unwrap();
    let bin = tempfile::tempdir().unwrap();
    let calls = bin.path().join("calls");
    // A failing suite: a push that defers it to CI succeeds, one that runs it is blocked.
    fs::write(
        bin.path().join("pnpm"),
        format!("#!/bin/sh\necho \"$*\" >> '{}'\nexit 1\n", calls.display()),
    )
    .unwrap();
    fs::set_permissions(bin.path().join("pnpm"), fs::Permissions::from_mode(0o755)).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "Add CI"]);
    let head = isolated_command("git")
        .current_dir(root)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    let head = String::from_utf8(head.stdout).unwrap();
    let head = head.trim();
    let path = std::env::join_paths(std::iter::once(bin.path().to_path_buf()).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .unwrap();
    let push = |args: &[&str], launcher: &[(&str, &str)], record: bool| {
        let _ = fs::remove_file(&calls);
        let mut command = isolated_command(env!("CARGO_BIN_EXE_quality"));
        command
            .current_dir(root)
            .args(["hooks", "run", "pre-push"])
            .args(args)
            .env("PATH", &path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in launcher {
            command.env(name, value);
        }
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        if record {
            writeln!(
                stdin,
                "HEAD {head} refs/heads/main {}",
                "0".repeat(head.len())
            )
            .unwrap();
        }
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        let ran = fs::read_to_string(&calls).unwrap_or_default();
        (output, ran)
    };
    let hook = [("QUALITY_HOOK", "pre-push")];
    let mirror = root.parent().unwrap().join("mirror.git");
    let mirror = mirror.to_str().unwrap();
    type PushCase<'a> = (&'a [&'a str], &'a [(&'a str, &'a str)]);
    let real_pushes: [PushCase; 9] = [
        (&["mirror", mirror], &hook),
        (&[mirror, mirror], &hook),
        (&["mirror", "file:///srv/github.com/owner/name.git"], &hook),
        (&["mirror", "/srv/github.com/owner/name.git"], &hook),
        (&["lab", "git@gitlab.com:owner/name.git"], &hook),
        (
            &["enterprise", "https://github.company.com/owner/name.git"],
            &hook,
        ),
        // A real push without a remote URL, or from a launcher without `QUALITY_HOOK`.
        (&[], &hook),
        (
            &["mirror", mirror],
            &[("GIT_EXEC_PATH", "/usr/libexec/git-core")],
        ),
        (&["mirror", mirror], &[]),
    ];
    for (args, launcher) in real_pushes {
        for record in [true, false] {
            let (output, ran) = push(args, launcher, record);
            assert!(
                !output.status.success(),
                "{args:?} {launcher:?}: {output:?}"
            );
            assert_eq!(ran, "test\n", "{args:?} {launcher:?}: {output:?}");
            assert!(
                !String::from_utf8_lossy(&output.stderr).contains("CI runs"),
                "{args:?} {launcher:?}: {output:?}"
            );
        }
    }
    for url in [
        "git@github.com:owner/name.git",
        "https://github.com/owner/name.git",
    ] {
        let (output, ran) = push(&["origin", url], &hook, true);
        assert!(output.status.success(), "{url}: {output:?}");
        assert_eq!(ran, "", "{url}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("CI runs `pnpm test`"),
            "{url}: {output:?}"
        );
    }
    // Manual previews keep assuming coverage from the hosted workflow.
    for record in [true, false] {
        let (output, ran) = push(&[], &[], record);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(ran, "", "{output:?}");
    }
}

#[cfg(unix)]
#[test]
fn only_unconditional_matching_ci_steps_take_over_local_validation() {
    use crate::support::{git, initialize_git, quality_with_path};
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    initialize_git(root);
    fs::create_dir_all(root.join(".github/workflows")).unwrap();
    let workflow = root.join(".github/workflows/build.yml");
    let file = &format!(
        "on: push\njobs:\n  validate:\n    runs-on: ubuntu-latest\n    steps:\n{CHECKOUT}      - run: pnpm test\n"
    );
    fs::write(&workflow, file).unwrap();
    fs::write(root.join("quality.yml"), "version: 1\nhooks:\n  pre-push:\n    - run: [pnpm, test]\n    - run: [pnpm, run, check:security]\n").unwrap();
    let tool = root.join("pnpm");
    fs::write(&tool, "#!/bin/sh\necho \"$*\" >> calls\n").unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    let run = |args: &[&str]| {
        let out = quality_with_path(root, args, root);
        assert!(out.status.success(), "{out:?}");
        let calls = fs::read_to_string(root.join("calls")).unwrap();
        fs::remove_file(root.join("calls")).unwrap();
        calls
    };
    let args = ["hooks", "run", "pre-push"];
    let full = "test\nrun check:security\n";
    assert_eq!(run(&args), full);
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "Add CI"]);
    assert_eq!(run(&args), "run check:security\n");
    assert_eq!(run(&["ci", "local"]), full);
    fs::write(&workflow, format!("{file}# local edit\n")).unwrap();
    assert_eq!(run(&args), full);
    let checkout = "        uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1\n";
    for replacement in [
        file.replace("on: push", "on: {push: {paths: ['src/**']}}"),
        file.replace("- run", "- if: false\n        run"),
        file.replace("- run", "- continue-on-error: true\n        run"),
        file.replace("- run", "- working-directory: frontend\n        run"),
        file.replace("pnpm test", "pnpm test:smoke"),
        // The pushed source is never proven to be in the workspace.
        file.replace(CHECKOUT, ""),
        file.replace(CHECKOUT, "").replace(
            "      - run: pnpm test\n",
            &format!("      - run: pnpm test\n{CHECKOUT}"),
        ),
        file.replace(
            checkout,
            &format!("        if: github.event_name == 'push'\n{checkout}"),
        ),
        file.replace(
            checkout,
            &format!("{checkout}        with: {{path: app}}\n"),
        ),
        file.replace(
            checkout,
            &format!("{checkout}        with: {{ref: main}}\n"),
        ),
        file.replace(
            checkout,
            &format!("{checkout}        with: {{ref: '${{{{ github.event.before }}}}'}}\n"),
        ),
        file.replace(
            checkout,
            &format!("{checkout}        with: {{repository: owner/other}}\n"),
        ),
        file.replace(
            checkout,
            &format!("{checkout}        with: {{sparse-checkout: src}}\n"),
        ),
        file.replace(
            "uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
            "uses: owner/checkout@v1",
        ),
        file.replace(
            "    steps:\n",
            "    defaults: {run: {working-directory: app}}\n    steps:\n",
        ),
        // A later replacement of the checked-out source.
        file.replace(
            "      - run: pnpm test\n",
            &format!("{CHECKOUT}        with: {{ref: main}}\n      - run: pnpm test\n"),
        ),
        file.replace(
            "      - run: pnpm test\n",
            "      - run: git checkout main\n      - run: pnpm test\n",
        ),
        file.replace(
            "      - run: pnpm test\n",
            "      - run: gh pr checkout 1\n      - run: pnpm test\n",
        ),
    ] {
        fs::write(&workflow, replacement).unwrap();
        git(root, &["commit", "-am", "Use a different gate"]);
        assert_eq!(run(&args), full);
    }
    // The pushed SHA, harmless checkout inputs and unrelated setup keep ownership.
    for accepted in [
        file.replace(checkout, &format!("{checkout}        with: {{ref: '${{{{ github.sha }}}}', fetch-depth: 0, persist-credentials: false}}\n")),
        file.replace(checkout, &format!("{checkout}        with: {{ref: '${{{{github.sha}}}}'}}\n")),
        file.replace("      - run: pnpm test\n", "      - uses: actions/setup-node@v4\n      - run: git log -1\n      - run: pnpm test\n"),
    ] {
        fs::write(&workflow, accepted).unwrap();
        git(root, &["commit", "-am", "Keep the gate"]);
        assert_eq!(run(&args), "run check:security\n");
    }
}

const CHECKOUT: &str = "      - name: Check out the repository\n        uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1\n";
