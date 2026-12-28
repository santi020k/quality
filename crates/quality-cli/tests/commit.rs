use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::Value;

fn quality(root: &Path, arguments: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quality"));
    command
        .env("QUALITY_AGENT", "0")
        .env_remove("GIT_EDITOR")
        .arg("--root")
        .arg(root)
        .args(arguments);
    command
}

fn check(root: &Path, message: &str) -> Output {
    quality(root, &["commit", "check", "--message", message])
        .output()
        .unwrap()
}

fn git(root: &Path, arguments: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(arguments)
        .current_dir(root)
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn checks_a_message_without_any_configuration() {
    let temp = tempfile::tempdir().unwrap();
    assert_eq!(check(temp.path(), "feat: add it").status.code(), Some(0));

    let rejected = check(temp.path(), "Add it.");
    assert_eq!(rejected.status.code(), Some(1));
    let output = text(&rejected.stdout);
    assert!(output.contains("type may not be empty"), "{output}");
    assert!(output.contains("(type-empty)"), "{output}");
}

#[test]
fn reads_rules_from_quality_yml() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\ncommit:\n  rules:\n    type-enum: [2, always, [add]]\n    header-max-length: [0]\n",
    )
    .unwrap();
    assert!(check(temp.path(), "add: a thing").status.success());
    assert!(!check(temp.path(), "feat: a thing").status.success());
}

#[test]
fn reads_commitlint_data_files() {
    for (name, contents) in [
        (
            ".commitlintrc.json",
            r#"{"extends":["@commitlint/config-conventional"],"rules":{"scope-empty":[2,"never"]}}"#,
        ),
        (
            ".commitlintrc.yml",
            "extends: '@commitlint/config-conventional'\nrules:\n  scope-empty: [2, never]\n",
        ),
        (
            "package.json",
            r#"{"commitlint":{"extends":["@commitlint/config-conventional"],"rules":{"scope-empty":[2,"never"]}}}"#,
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join(name), contents).unwrap();
        assert!(
            check(temp.path(), "feat(cli): x").status.success(),
            "{name}"
        );
        assert!(!check(temp.path(), "feat: x").status.success(), "{name}");
    }
}

#[test]
fn refuses_rules_that_it_cannot_run() {
    for (name, contents) in [
        ("commitlint.config.js", "export default {}"),
        (".commitlintrc.json", r#"{"plugins":["local"]}"#),
        (
            ".commitlintrc.json",
            r#"{"extends":["@acme/commitlint-config"]}"#,
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join(name), contents).unwrap();
        let output = check(temp.path(), "feat: x");
        assert_eq!(output.status.code(), Some(2), "{name}");
        let error = text(&output.stderr);
        assert!(
            error.contains(name) && error.contains("Commitprompt"),
            "{error}"
        );
    }
}

#[test]
fn refuses_two_sources_of_rules() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\ncommit:\n  rules: {}\n",
    )
    .unwrap();
    fs::write(temp.path().join(".commitlintrc.json"), "{}").unwrap();
    let output = check(temp.path(), "feat: x");
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("keep one of them"));
}

#[test]
fn message_files_lose_their_git_comments_and_standard_input_does_not() {
    let temp = tempfile::tempdir().unwrap();
    git(temp.path(), &["init", "--quiet"]);
    let path = temp.path().join("message");
    let message = format!("feat: x\n\n# {}\n", "long ".repeat(40));
    fs::write(&path, &message).unwrap();
    let file = quality(temp.path(), &["commit", "check", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(file.status.success(), "{}", text(&file.stdout));

    let mut child = quality(temp.path(), &["commit", "check", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(message.as_bytes())
        .unwrap();
    assert_eq!(child.wait_with_output().unwrap().status.code(), Some(1));
}

#[test]
fn message_files_keep_what_git_keeps() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    git(root, &["init", "--quiet"]);
    git(root, &["symbolic-ref", "HEAD", "refs/heads/notes"]);
    let path = root.join("message");
    let long = "x".repeat(150);
    let authored = format!("feat: x\n\n#\n# {long}\n");
    let notes = format!("feat: x\n\n# {long}\n#\n# On branch notes\n");

    for (message, cleanup, editor, expected) in [
        (" feat: x\n", "default", "vim", "(header-trim)"),
        ("# only a comment\n", "default", "vim", "(message-empty)"),
        ("# not conventional\n", "default", ":", "(type-empty)"),
        (&authored, "default", "vim", ""),
        (&authored, "default", ":", "(body-max-line-length)"),
        (&authored, "strip", ":", ""),
        (&authored, "whitespace", "vim", "(body-max-line-length)"),
        (&authored, "verbatim", "vim", "(body-max-line-length)"),
        (&authored, "scissors", "vim", "(body-max-line-length)"),
        (&notes, "default", ":", ""),
    ] {
        git(root, &["config", "commit.cleanup", cleanup]);
        fs::write(&path, message).unwrap();
        let output = quality(root, &["commit", "check", path.to_str().unwrap()])
            .env("GIT_EDITOR", editor)
            .env("LC_ALL", "C")
            .output()
            .unwrap();
        let stdout = text(&output.stdout);
        let case = format!("{message:?} {cleanup} {editor}: {stdout}");
        assert_eq!(output.status.success(), expected.is_empty(), "{case}");
        assert!(stdout.contains(expected), "{case}");
    }
}

#[test]
fn checks_every_commit_since_a_revision() {
    let temp = tempfile::tempdir().unwrap();
    git(temp.path(), &["init", "--quiet"]);
    for message in ["not checked", "feat: good\n\nBody", "bad one"] {
        git(
            temp.path(),
            &["commit", "--quiet", "--allow-empty", "--message", message],
        );
    }
    let output = quality(
        temp.path(),
        &["commit", "check", "--since", "HEAD~2", "--format", "json"],
    )
    .output()
    .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["schema_version"], 2);
    assert_eq!(report["ok"], false);
    assert_eq!(report["passed"], false);
    assert_eq!(report["messages"].as_array().unwrap().len(), 2);
    assert_eq!(report["messages"][0]["valid"], true);
    assert_eq!(report["messages"][1]["header"], "bad one");

    let missing = quality(temp.path(), &["commit", "check", "--since", "nowhere"])
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(2));
    // A full clone has nothing more to fetch, so the error does not suggest it.
    let error = String::from_utf8_lossy(&missing.stderr);
    assert!(error.contains("`nowhere` in this repository"), "{error}");
    assert!(!error.contains("fetch-depth"), "{error}");
}

#[test]
fn init_uses_the_native_check_for_plain_commitlint_rules() {
    let temp = tempfile::tempdir().unwrap();
    let extends = r#"{"extends":["@commitlint/config-conventional"]}"#;
    fs::write(temp.path().join(".commitlintrc.json"), extends).unwrap();
    let hook = || {
        let output = quality(temp.path(), &["init", "--dry-run"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        let config: Value = yaml_serde::from_slice(&output.stdout).unwrap();
        config["hooks"]["commit-msg"]["steps"][0].clone()
    };
    let native = hook();
    assert_eq!(native["command"], "quality");
    assert_eq!(native["args"], serde_json::json!(["commit", "check"]));
    assert_eq!(native["pass_hook_args"], true);

    // An installed Commitprompt keeps its own validation.
    fs::write(
        temp.path().join("package.json"),
        r#"{"packageManager":"pnpm@11.0.0","devDependencies":{"@santi020k/commitprompt":"2.0.0"}}"#,
    )
    .unwrap();
    assert_eq!(hook()["command"], "pnpm");

    fs::remove_file(temp.path().join("package.json")).unwrap();
    fs::write(
        temp.path().join(".commitlintrc.json"),
        r#"{"plugins":["local"]}"#,
    )
    .unwrap();
    assert!(hook().is_null());
}

#[test]
fn a_hook_of_another_repository_does_not_change_which_commits_are_checked() {
    let temp = tempfile::tempdir().unwrap();
    for (name, message) in [("checked", "feat: good"), ("hook", "bad one")] {
        let root = temp.path().join(name);
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "--quiet"]);
        for message in ["feat: first", message] {
            git(
                &root,
                &["commit", "--quiet", "--allow-empty", "--message", message],
            );
        }
    }
    let output = quality(
        &temp.path().join("checked"),
        &["commit", "check", "--since", "HEAD~1", "--format", "json"],
    )
    .env("GIT_DIR", temp.path().join("hook/.git"))
    .output()
    .unwrap();
    assert!(output.status.success(), "{}", text(&output.stdout));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["messages"][0]["header"], "feat: good");
}
