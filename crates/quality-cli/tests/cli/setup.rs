//! `quality init --dry-run` previews and `quality init --setup` applies the reviewed setup.

use std::fs;
use std::path::Path;
use std::process::Output;

use crate::support::{initialize_git, isolated_command};

/// A run that ignores the developer's global and system Git configuration, such as a
/// global `core.hooksPath`.
fn quality(root: &Path, args: &[&str]) -> Output {
    let global = root.join(".test-gitconfig");
    if !global.exists() {
        fs::write(&global, "").unwrap();
    }
    isolated_command(env!("CARGO_BIN_EXE_quality"))
        .arg("--root")
        .arg(root)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", &global)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("quality should execute")
}

fn repository() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    temp
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn dry_run_previews_every_setup_part_without_writing() {
    let temp = repository();
    let root = temp.path();

    let output = quality(root, &["init", "--dry-run"]);

    assert!(output.status.success(), "{}", text(&output.stderr));
    let details = text(&output.stderr);
    assert!(details.contains("Setup preview"), "{details}");
    assert!(details.contains("create quality.yml"), "{details}");
    assert!(
        details.contains(&format!(
            "create .quality-version ({})",
            env!("CARGO_PKG_VERSION")
        )),
        "{details}"
    );
    assert!(details.contains("create AGENTS.md"), "{details}");
    assert!(details.contains("install pre-commit"), "{details}");
    for file in [
        "quality.yml",
        ".quality-version",
        "AGENTS.md",
        ".git/hooks/pre-commit",
    ] {
        assert!(!root.join(file).exists(), "{file} was written by a preview");
    }
}

#[test]
fn plain_init_keeps_writing_only_the_policy() {
    let temp = repository();
    let root = temp.path();

    let output = quality(root, &["init"]);

    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(root.join("quality.yml").is_file());
    for file in [".quality-version", "AGENTS.md", ".git/hooks/pre-commit"] {
        assert!(
            !root.join(file).exists(),
            "{file} was written without --setup"
        );
    }
    assert!(text(&output.stdout).contains("quality init --setup"));
}

#[test]
fn setup_applies_every_part_and_is_idempotent() {
    let temp = repository();
    let root = temp.path();

    let output = quality(root, &["init", "--setup"]);

    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(root.join("quality.yml").is_file());
    assert_eq!(
        fs::read_to_string(root.join(".quality-version")).unwrap(),
        format!("{}\n", env!("CARGO_PKG_VERSION"))
    );
    let agents = fs::read_to_string(root.join("AGENTS.md")).unwrap();
    assert!(agents.contains("<!-- quality-instructions:start -->"));
    assert!(agents.contains("## Handoff"));
    for event in ["pre-commit", "pre-push"] {
        let launcher = fs::read_to_string(root.join(".git/hooks").join(event)).unwrap();
        assert!(launcher.contains("Managed by quality"), "{event}");
    }

    let policy = fs::read(root.join("quality.yml")).unwrap();
    let again = quality(root, &["init", "--setup"]);
    assert!(again.status.success(), "{}", text(&again.stderr));
    assert!(text(&again.stdout).contains("Unchanged"));
    assert_eq!(fs::read(root.join("quality.yml")).unwrap(), policy);
    assert_eq!(fs::read_to_string(root.join("AGENTS.md")).unwrap(), agents);
}

#[test]
fn setup_keeps_an_existing_policy() {
    let temp = repository();
    let root = temp.path();
    let policy = "version: 1\n";
    fs::write(root.join("quality.yml"), policy).unwrap();

    let output = quality(root, &["init", "--setup", "--skip", "hooks"]);

    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        fs::read_to_string(root.join("quality.yml")).unwrap(),
        policy
    );
    assert!(root.join(".quality-version").is_file());
    assert!(!root.join(".git/hooks/pre-commit").exists());
}

#[test]
fn conflicts_stop_the_setup_before_anything_is_written() {
    let temp = repository();
    let root = temp.path();
    let guidance = "# Project\n\n## Code quality\n\n- Our own rules.\n";
    fs::write(root.join("AGENTS.md"), guidance).unwrap();
    let hook = root.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\necho mine\n").unwrap();

    let preview = quality(root, &["init", "--dry-run"]);
    assert!(preview.status.success(), "{}", text(&preview.stderr));
    let details = text(&preview.stderr);
    assert!(
        details.contains("conflict: AGENTS.md already has unmanaged"),
        "{details}"
    );
    assert!(details.contains("not managed by quality"), "{details}");

    let output = quality(root, &["init", "--setup"]);
    assert!(!output.status.success());
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("setup stopped before writing anything"),
        "{stderr}"
    );
    assert!(stderr.contains("instructions:"), "{stderr}");
    assert!(stderr.contains("hooks:"), "{stderr}");
    assert!(!root.join("quality.yml").exists());
    assert!(!root.join(".quality-version").exists());
    assert_eq!(
        fs::read_to_string(root.join("AGENTS.md")).unwrap(),
        guidance
    );
    assert_eq!(fs::read_to_string(&hook).unwrap(), "#!/bin/sh\necho mine\n");

    let skipped = quality(root, &["init", "--setup", "--skip", "instructions,hooks"]);
    assert!(skipped.status.success(), "{}", text(&skipped.stderr));
    assert!(root.join("quality.yml").is_file());
    assert!(root.join(".quality-version").is_file());
    assert_eq!(
        fs::read_to_string(root.join("AGENTS.md")).unwrap(),
        guidance
    );
    assert_eq!(fs::read_to_string(&hook).unwrap(), "#!/bin/sh\necho mine\n");
}

#[test]
fn setup_outside_git_reports_the_hooks_conflict() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    let output = quality(root, &["init", "--setup"]);

    assert!(!output.status.success());
    assert!(text(&output.stderr).contains("is not a Git repository"));
    assert!(!root.join("quality.yml").exists());
    assert!(
        quality(root, &["init", "--setup", "--skip", "hooks"])
            .status
            .success()
    );
}

#[test]
fn skip_requires_the_setup_or_its_preview() {
    let temp = repository();

    let output = quality(temp.path(), &["init", "--skip", "pin"]);

    assert!(!output.status.success());
    assert!(text(&output.stderr).contains("--skip selects setup parts"));
    assert!(!temp.path().join("quality.yml").exists());
}
