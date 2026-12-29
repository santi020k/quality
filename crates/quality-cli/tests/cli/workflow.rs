use std::fs;

use crate::support::quality;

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
    assert!(workflow.contains("pnpm-version: \"11.22.0\""));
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
    assert!(workflow.contains("node-version: \"24\""));
    assert!(!workflow.contains("node-version-file:"));
    assert!(!workflow.contains("pnpm-version:"));
}

#[test]
fn ci_shared_workflow_requires_pnpm_and_a_command() {
    let temp = tempfile::tempdir().unwrap();
    let missing_command = quality(temp.path(), &["ci", "github", "--shared-ref", "v1.1.0"]);
    assert_eq!(missing_command.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&missing_command.stderr)
            .contains("--command is required with --shared-ref")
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
