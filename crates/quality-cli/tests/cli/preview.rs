use std::fs;

use crate::support::{git, initialize_git, quality};

#[test]
fn check_preview_does_not_execute_repository_tasks() {
    let temp = tempfile::tempdir().unwrap();
    let config = format!(
        "version: 1\ntools: {{}}\ntasks:\n  mutate:\n    command: {:?}\n    args: [init, --force]\n",
        env!("CARGO_BIN_EXE_quality")
    );
    fs::write(temp.path().join("quality.yml"), &config).unwrap();
    let output = quality(temp.path(), &["check", "--dry-run", "--explain"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("RUN mutate"));
    assert!(text.contains(" init --force\n  Directory: .\n"), "{text}");
    assert!(text.contains("full configured scope"));
    assert_eq!(
        fs::read_to_string(temp.path().join("quality.yml")).unwrap(),
        config
    );
    assert!(!temp.path().join(".quality-baseline.json").exists());
}

#[test]
fn check_preview_explains_selection_and_configuration() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("quality.yml"), "version: 1\ntools:\n  eslint:\n    enabled: false\n    reason: The selected task lints instead.\n  cargo-fmt:\n    enabled: true\n    check: false\n    reason: The fixture formats only.\ntasks:\n  selected:\n    command: missing-check\n  excluded:\n    command: missing-check\n  other:\n    command: missing-check\n  disabled:\n    command: missing-check\n    file_mode: append\n    enabled: false\n    reason: Kept to show a disabled task.\n").unwrap();
    let output = quality(
        temp.path(),
        &[
            "check",
            "--dry-run",
            "--explain",
            "--only",
            "selected,excluded",
            "--exclude",
            "excluded",
            "--require-checks",
        ],
    );
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("RUN selected"));
    assert!(text.contains("SKIP excluded\n  Reason: Excluded by --exclude."));
    assert!(text.contains("SKIP other\n  Reason: Not selected by --only."));
    assert!(text.contains("SKIP eslint\n  Reason: Disabled in configuration."));
    assert!(text.contains("SKIP cargo-fmt\n  Reason: Check disabled"));
    assert!(text.contains("SKIP disabled\n  Reason: Disabled in configuration."));
}

#[test]
fn check_preview_tracks_changed_inputs_and_configuration_changes() {
    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    fs::write(temp.path().join("quality.yml"), "version: 1\ntools:\n  eslint:\n    enabled: true\n    command: missing-eslint\ntasks:\n  rust:\n    command: missing-rust\n    extensions: [rs]\n").unwrap();
    fs::write(temp.path().join("index.ts"), "export {};\n").unwrap();
    fs::write(
        temp.path().join("eslint.config.mjs"),
        "export default [];\n",
    )
    .unwrap();
    git(temp.path(), &["add", "."]);
    git(temp.path(), &["commit", "--quiet", "-m", "Initial fixture"]);
    fs::write(temp.path().join("index.ts"), "export const value = 1;\n").unwrap();
    let output = quality(
        temp.path(),
        &["check", "--dry-run", "--explain", "--changed"],
    );
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Changed-file scope"));
    assert!(text.contains("SKIP rust\n  Reason: No applicable changed inputs"));
    assert!(text.contains("index.ts"));
    fs::remove_file(temp.path().join("index.ts")).unwrap();
    let output = quality(
        temp.path(),
        &["check", "--dry-run", "--explain", "--changed"],
    );
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("(deleted)"));
    assert!(text.contains("SKIP eslint"));
    fs::remove_file(temp.path().join("eslint.config.mjs")).unwrap();
    let output = quality(
        temp.path(),
        &["check", "--dry-run", "--explain", "--changed"],
    );
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("RUN eslint"));
    assert!(text.contains("full configured scope (project analyzer"));
    assert!(!text.contains("--format json index.ts"), "{text}");
}

#[test]
fn check_preview_validates_flags_selection_and_empty_policy() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("quality.yml"), "version: 1\ntools: {}\n").unwrap();
    for args in [
        vec!["check", "--github-output"],
        vec!["check", "--dry-run", "--format", "sarif"],
        vec!["check", "--explain", "--format", "json"],
        vec!["check", "--dry-run", "--sarif", "preview.sarif"],
        vec!["check", "--dry-run", "--only", "unknown"],
        vec!["check", "--dry-run", "--require-checks"],
    ] {
        let output = quality(temp.path(), &args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
    }
    let output = quality(temp.path(), &["check", "--dry-run"]);
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("0 check commands planned")
    );
    assert!(!temp.path().join("preview.sarif").exists());
}

#[test]
fn check_preview_preserves_workspace_and_custom_arguments() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join("apps/api")).unwrap();
    fs::write(temp.path().join("apps/api/input.ts"), "export {};\n").unwrap();
    fs::write(temp.path().join("quality.yml"), "version: 1\ntools:\n  eslint:\n    enabled: true\n    working_directory: apps/api\n    command: missing-eslint\n    check_args: [scan, 'argument with spaces']\ntasks:\n  api-lint:\n    command: missing-custom\n    working_directory: apps/api\n    extensions: [ts]\n    args: [scan]\n    file_mode: append\n").unwrap();
    initialize_git(temp.path());
    git(temp.path(), &["add", "."]);
    git(temp.path(), &["commit", "--quiet", "-m", "Initial fixture"]);
    fs::write(
        temp.path().join("apps/api/input.ts"),
        "export const value = 1;\n",
    )
    .unwrap();
    let output = quality(
        temp.path(),
        &[
            "check",
            "--dry-run",
            "--explain",
            "--changed",
            "--require-checks",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("RUN eslint@apps/api") || text.contains("RUN eslint@apps\\api"));
    assert!(text.contains("RUN api-lint"));
    assert!(
        text.contains("Command: missing-eslint scan 'argument with spaces'"),
        "{text}"
    );
    assert!(
        text.contains("Command: missing-custom scan input.ts"),
        "{text}"
    );
    git(temp.path(), &["add", "."]);
    git(temp.path(), &["commit", "--quiet", "-m", "Update fixture"]);
    let output = quality(
        temp.path(),
        &["check", "--dry-run", "--changed", "--require-checks"],
    );
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("0 check commands planned")
    );
}

#[test]
fn check_preview_keeps_forced_analyzers_without_workspace_markers() {
    for adapter in [
        "cargo-clippy",
        "cargo-fmt",
        "swiftlint",
        "detekt",
        "astro-check",
        "santi-og",
        "android-lint",
    ] {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("quality.yml"),
            format!("version: 1\ntools:\n  {adapter}:\n    enabled: true\n"),
        )
        .unwrap();

        let output = quality(
            temp.path(),
            &[
                "check",
                "--dry-run",
                "--explain",
                "--only",
                adapter,
                "--require-checks",
            ],
        );

        assert!(
            output.status.success(),
            "{adapter}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(
            text.contains(&format!("RUN {adapter}\n")),
            "{adapter}: {text}"
        );
        assert!(
            text.contains("1 check command planned"),
            "{adapter}: {text}"
        );
    }
}

#[test]
fn check_preview_explains_tasks_that_run_on_every_change() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\ntools: {}\ntasks:\n  policy:\n    command: policy-check\n    args: [--all, 'two words']\n  scoped:\n    command: scoped-check\n    extensions: [ts]\n",
    )
    .unwrap();
    fs::write(temp.path().join("notes.md"), "Initial\n").unwrap();
    initialize_git(temp.path());
    git(temp.path(), &["add", "."]);
    git(temp.path(), &["commit", "--quiet", "-m", "Initial fixture"]);
    fs::write(temp.path().join("notes.md"), "Changed\n").unwrap();

    let output = quality(
        temp.path(),
        &["check", "--dry-run", "--explain", "--changed"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("  notes.md\n"), "{text}");
    assert!(
        text.contains("RUN policy\n  Command: policy-check --all 'two words'\n  Directory: .\n"),
        "{text}"
    );
    assert!(
        text.contains("Reason: Runs on every change: the task declares no `inputs`"),
        "{text}"
    );
    assert!(text.contains("SKIP scoped"), "{text}");
    assert!(text.contains("\n1 check command planned."), "{text}");
}

#[test]
fn check_preview_writes_json_and_github_outputs() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\ntools: {}\ntasks:\n  web:\n    command: pnpm\n    args: [run, test]\n    extensions: [ts]\n  lint:\n    command: pnpm\n    args: [run, lint]\n    depends_on: [web]\n",
    )
    .unwrap();
    let output = quality(temp.path(), &["check", "--dry-run", "--format", "json"]);
    assert!(output.status.success(), "{output:?}");
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["selected"], serde_json::json!(["lint", "web"]));
    assert_eq!(plan["checks"][0]["depends_on"], serde_json::json!(["web"]));
    assert_eq!(
        plan["checks"][1]["args"],
        serde_json::json!(["run", "test"])
    );
    assert_eq!(plan["checks"][1]["working_directory"], ".");

    // `--explain` alone previews the plan.
    let explained = quality(temp.path(), &["check", "--explain"]);
    assert!(explained.status.success(), "{explained:?}");
    assert!(String::from_utf8_lossy(&explained.stdout).contains("RUN web"));

    let github_output = temp.path().join("github-output");
    let output = crate::support::isolated_command(env!("CARGO_BIN_EXE_quality"))
        .arg("--root")
        .arg(temp.path())
        .args(["check", "--dry-run", "--github-output", "--only", "web"])
        .env("GITHUB_OUTPUT", &github_output)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let written = fs::read_to_string(&github_output).unwrap();
    assert!(
        written.contains("any=true\nchecks=[\"web\"]\n"),
        "{written}"
    );
    assert!(written.contains("lint=false\n"), "{written}");
    assert!(written.contains("web=true\n"), "{written}");

    // A task named like a summary output would overwrite it.
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\ntools: {}\ntasks:\n  checks:\n    command: pnpm\n    args: [run, test]\n",
    )
    .unwrap();
    let colliding = temp.path().join("colliding-output");
    let output = crate::support::isolated_command(env!("CARGO_BIN_EXE_quality"))
        .arg("--root")
        .arg(temp.path())
        .args(["check", "--dry-run", "--github-output"])
        .env("GITHUB_OUTPUT", &colliding)
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("the check ID `checks` would overwrite the `checks` output"),
        "{output:?}"
    );
    assert!(!colliding.exists());
}

#[test]
fn skip_reasons_mention_deletions_only_when_there_are_some() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\ntools: {}\ntasks:\n  web:\n    command: pnpm\n    extensions: [ts]\n",
    )
    .unwrap();
    fs::write(temp.path().join("README.md"), "hello\n").unwrap();
    initialize_git(temp.path());
    git(temp.path(), &["add", "."]);
    git(temp.path(), &["commit", "--quiet", "-m", "Initial fixture"]);
    fs::write(temp.path().join("README.md"), "changed\n").unwrap();
    let output = quality(temp.path(), &["check", "--explain", "--changed"]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("Reason: No applicable changed inputs.\n"),
        "{text}"
    );
    assert!(!text.contains("deleted source files"), "{text}");
}
