use std::fs;

use crate::support::{git, initialize_git, isolated_command, quality};

#[test]
fn push_hook_replays_real_ref_updates_and_only_exports_a_verified_range() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("work");
    let remote = temp.path().join("remote.git");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&remote).unwrap();
    initialize_git(&root);
    git(&remote, &["init", "--bare"]);
    git(&root, &["checkout", "-b", "topic"]);
    git(
        &root,
        &["remote", "add", "destination", remote.to_str().unwrap()],
    );
    fs::write(
        root.join("quality.yml"),
        r#"version: 1
hooks:
  pre-push:
    expose_push_range: true
    steps:
      - command: git
        args: [-c, 'alias.capture=!sh capture.sh first', capture]
      - command: git
        args: [-c, 'alias.capture=!sh capture.sh second', capture]
"#,
    )
    .unwrap();
    fs::write(
        root.join("capture.sh"),
        r#"set -eu
cat > ".git/$1.refs"
printf '%s/%s' "${QUALITY_PUSH_BASE-}" "${QUALITY_PUSH_HEAD-}" > ".git/$1.range"
if test "$1" = first && test -f .git/dirty-after-first; then
    printf 'changed by the first step\n' > tracked.txt
fi
"#,
    )
    .unwrap();
    fs::write(root.join("tracked.txt"), "original\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "fixture"]);
    assert!(quality(&root, &["hooks", "install"]).status.success());
    let bin = std::path::Path::new(env!("CARGO_BIN_EXE_quality"))
        .parent()
        .unwrap();
    let path = std::env::join_paths(std::iter::once(bin.to_owned()).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    let push = |updates: &[&str]| {
        let pushed = isolated_command("git")
            .current_dir(&root)
            .args(["push", "destination"])
            .args(updates)
            .env("PATH", &path)
            .env("QUALITY_PUSH_BASE", "stale")
            .env("QUALITY_PUSH_HEAD", "stale")
            .output()
            .unwrap();
        assert!(
            pushed.status.success(),
            "{}",
            String::from_utf8_lossy(&pushed.stderr)
        );
        let refs = fs::read_to_string(root.join(".git/first.refs")).unwrap();
        assert!(!refs.is_empty());
        assert_eq!(
            refs,
            fs::read_to_string(root.join(".git/second.refs")).unwrap()
        );
        let ranges = ["first", "second"]
            .map(|step| fs::read_to_string(root.join(format!(".git/{step}.range"))).unwrap());
        (refs, ranges)
    };
    let head = || {
        let result = isolated_command("git")
            .current_dir(&root)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        assert!(result.status.success());
        String::from_utf8(result.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    };
    let target = "refs/heads/topic:refs/heads/release-test";
    let no_range = ["/", "/"];
    let base = head();
    assert_eq!(push(&[target]).1, no_range); // New remote branch.
    git(&root, &["commit", "--allow-empty", "-qm", "fast forward"]);
    let new_head = head();
    let (refs, ranges) = push(&[target]);
    assert_eq!(
        refs.trim_end(),
        format!("refs/heads/topic {new_head} refs/heads/release-test {base}")
    );
    let verified = format!("{base}/{new_head}");
    assert_eq!(ranges, [verified.as_str(); 2]);
    // A step may change inputs before the next check runs.
    git(&root, &["commit", "--allow-empty", "-qm", "step mutation"]);
    let next_head = head();
    let dirty_marker = root.join(".git/dirty-after-first");
    fs::write(&dirty_marker, "").unwrap();
    assert_eq!(
        push(&[target]).1,
        [format!("{new_head}/{next_head}").as_str(), "/"]
    );
    fs::remove_file(dirty_marker).unwrap();
    git(&root, &["restore", "--", "tracked.txt"]);
    // A clean commit range cannot describe unstaged or untracked inputs.
    git(&root, &["commit", "--allow-empty", "-qm", "more work"]);
    fs::write(root.join("untracked"), "").unwrap();
    assert_eq!(push(&[target]).1, no_range);
    fs::remove_file(root.join("untracked")).unwrap();
    // Index flags hide a tracked edit from `git status`, so no range is exported.
    for flag in ["assume-unchanged", "skip-worktree"] {
        git(&root, &["commit", "--allow-empty", "-qm", flag]);
        git(
            &root,
            &["update-index", &format!("--{flag}"), "tracked.txt"],
        );
        fs::write(root.join("tracked.txt"), "hidden edit\n").unwrap();
        assert_eq!(push(&[target]).1, no_range, "{flag}");
        git(
            &root,
            &["update-index", &format!("--no-{flag}"), "tracked.txt"],
        );
        git(&root, &["restore", "--", "tracked.txt"]);
    }
    git(
        &root,
        &["commit", "--allow-empty", "-qm", "multiple updates"],
    );
    let (refs, ranges) = push(&[target, "HEAD:refs/heads/other"]);
    assert_eq!(refs.lines().count(), 2);
    assert_eq!(ranges, no_range);
    assert_eq!(push(&[":refs/heads/other"]).1, no_range);
    git(&root, &["checkout", "-qb", "diverged", &base]);
    git(
        &root,
        &["commit", "--allow-empty", "-qm", "divergent history"],
    );
    assert_eq!(push(&["+HEAD:refs/heads/release-test"]).1, no_range);
    git(&root, &["checkout", "-q", "topic"]);
    git(&root, &["branch", "unpublished", "HEAD~1"]);
    // A valid fast-forward to a different local commit cannot narrow checks on this checkout.
    assert_eq!(push(&[&format!("{base}:refs/heads/side")]).1, no_range);
    assert_eq!(
        push(&["refs/heads/unpublished:refs/heads/side"]).1,
        no_range
    );

    // A local replay has no Git push context, even with stale values in the shell.
    let local = isolated_command(env!("CARGO_BIN_EXE_quality"))
        .current_dir(&root)
        .args(["ci", "local", "--step", "1"])
        .env("QUALITY_PUSH_BASE", &base)
        .env("QUALITY_PUSH_HEAD", &new_head)
        .output()
        .unwrap();
    assert!(local.status.success());
    assert_eq!(
        fs::read_to_string(root.join(".git/first.range")).unwrap(),
        "/"
    );
}

#[test]
fn pre_push_fans_out_large_binary_input_without_enabling_range_detection() {
    use std::io::Write;
    use std::process::Stdio;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    initialize_git(root);
    fs::write(
        root.join("quality.yml"),
        r#"version: 1
hooks:
  pre-push:
    steps:
      - command: git
        args: [-c, 'alias.capture=!cat > .git/first', capture]
      - command: git
        args: [-c, 'alias.capture=!cat > .git/second', capture]
"#,
    )
    .unwrap();
    let mut hook = isolated_command(env!("CARGO_BIN_EXE_quality"))
        .current_dir(root)
        .args(["hooks", "run", "pre-push", "origin", "fixture"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let input = [0xff, 0, b'\n', b' '].repeat(40_000);
    hook.stdin.take().unwrap().write_all(&input).unwrap();
    let output = hook.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(root.join(".git/first")).unwrap(), input);
    assert_eq!(fs::read(root.join(".git/second")).unwrap(), input);
}

#[test]
fn pull_checks_the_gate_before_fetching_and_forwards_git_arguments() {
    let temp = tempfile::tempdir().unwrap();
    let remote = temp.path().join("source repo");
    let checkout = temp.path().join("checkout");
    fs::create_dir(&remote).unwrap();
    fs::create_dir(&checkout).unwrap();
    initialize_git(&remote);
    initialize_git(&checkout);
    git(&remote, &["checkout", "-b", "source"]);
    fs::write(remote.join("incoming"), "change").unwrap();
    git(&remote, &["add", "incoming"]);
    git(&remote, &["commit", "-qm", "fixture"]);
    let args = [
        "pull",
        "--",
        "--ff-only",
        remote.to_str().unwrap(),
        "source",
    ];
    let unconfigured = quality(&checkout, &args);
    assert_eq!(unconfigured.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&unconfigured.stderr)
            .contains("add `hooks.pre-pull` or run `git pull`"),
        "{}",
        String::from_utf8_lossy(&unconfigured.stderr)
    );
    fs::write(checkout.join("quality.yml"), "version: 1\nhooks:\n  pre-pull:\n    steps:\n      - command: git\n        args: [config, --local, --get, quality.ready]\n").unwrap();
    // This gate also works in clones where another tool manages native hooks.
    git(&checkout, &["config", "core.hooksPath", ".custom-hooks"]);
    assert!(quality(&checkout, &["hooks", "install"]).status.success());
    let status = quality(&checkout, &["hooks", "status"]);
    assert!(status.status.success());
    assert!(String::from_utf8_lossy(&status.stdout).contains("quality pull"));
    assert!(!checkout.join(".custom-hooks/pre-pull").exists());
    assert_eq!(quality(&checkout, &args).status.code(), Some(1));
    assert!(!checkout.join(".git/FETCH_HEAD").exists());
    git(&checkout, &["config", "quality.ready", "true"]);
    let pulled = quality(&checkout, &args);
    assert!(
        pulled.status.success(),
        "{}",
        String::from_utf8_lossy(&pulled.stderr)
    );
    assert_eq!(
        fs::read_to_string(checkout.join("incoming")).unwrap(),
        "change"
    );
    // A passing gate must also propagate a failed pull.
    assert!(
        !quality(
            &checkout,
            &["pull", "--", remote.to_str().unwrap(), "missing"]
        )
        .status
        .success()
    );
}

#[cfg(unix)]
#[test]
fn hooks_install_run_status_and_uninstall_managed_launchers() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    let recorder = temp.path().join("record-hook");
    fs::write(
        &recorder,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > hook-arguments.txt\n",
    )
    .unwrap();
    fs::set_permissions(&recorder, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\nhooks:\n  commit-msg:\n    steps:\n      - name: Record arguments\n        command: ./record-hook\n        args: [configured]\n        pass_hook_args: true\n",
    )
    .unwrap();

    let installed = quality(temp.path(), &["hooks", "install"]);
    assert!(installed.status.success());
    let launcher = temp.path().join(".git/hooks/commit-msg");
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!quality(temp.path(), &["hooks", "status"]).status.success());
    assert!(quality(temp.path(), &["hooks", "install"]).status.success());
    let text = fs::read_to_string(&launcher).unwrap();
    assert!(text.contains("Managed by quality"));
    assert_ne!(
        fs::metadata(&launcher).unwrap().permissions().mode() & 0o111,
        0
    );

    let status = quality(temp.path(), &["hooks", "status"]);
    assert!(status.status.success());
    let sensitive_argument = "https://token@example.com/repo.git";
    let run = quality(
        temp.path(),
        &["hooks", "run", "commit-msg", sensitive_argument],
    );
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        fs::read_to_string(temp.path().join("hook-arguments.txt")).unwrap(),
        format!("configured\n{sensitive_argument}\n")
    );
    let retained: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(temp.path().join(".git/quality/local-ci/latest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(retained["hook"], "commit-msg");
    assert_eq!(retained["status"], "passed");
    assert!(retained["steps"][0].get("output").is_none());
    assert_eq!(retained["steps"][0]["command"], "./record-hook configured");
    assert!(!retained.to_string().contains("token@example.com"));

    let removed = quality(temp.path(), &["hooks", "uninstall"]);
    assert!(removed.status.success());
    assert!(!launcher.exists());
}

#[cfg(unix)]
#[test]
fn an_installed_launcher_prefers_the_quality_that_the_project_installs() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    initialize_git(root);
    fs::write(
        root.join("quality.yml"),
        "version: 1\nhooks:\n  pre-commit:\n    steps:\n      - command: git\n        args: [--version]\n",
    )
    .unwrap();
    assert!(quality(root, &["hooks", "install"]).status.success());

    let executable = |path: &std::path::Path, script: &str| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    let record = |name: &str| format!("#!/bin/sh\nprintf '%s\\n' \"{name}\" \"$@\" > used.txt\n");
    // The hook's PATH holds only these isolated tools, so a Node.js in /usr/bin or /bin cannot
    // leak in. The launcher needs only Git; the shell and its builtins cover the rest.
    let system = tempfile::tempdir().unwrap();
    executable(&system.path().join("quality"), &record("path"));
    std::os::unix::fs::symlink(which::which("git").unwrap(), system.path().join("git")).unwrap();
    let path = system.path();
    let used = || {
        let committed = isolated_command("git")
            .current_dir(root)
            .args(["commit", "-q", "--allow-empty", "-m", "try the hook"])
            .env("PATH", path)
            .output()
            .unwrap();
        assert!(committed.status.success(), "{committed:?}");
        fs::read_to_string(root.join("used.txt")).unwrap()
    };

    assert!(used().starts_with("path\n--root\n"));

    // Without Node.js, the npm package cannot run.
    executable(&root.join("node_modules/.bin/quality"), &record("project"));
    assert!(used().starts_with("path\n"));

    executable(&system.path().join("node"), "#!/bin/sh\n");
    let project = used();
    assert!(project.starts_with("project\n--root\n"), "{project}");
    assert!(project.ends_with("hooks\nrun\npre-commit\n"), "{project}");
}

#[test]
fn hooks_install_preserves_an_existing_unmanaged_hook() {
    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\nhooks:\n  pre-commit:\n    steps:\n      - command: git\n        args: [status, --short]\n",
    )
    .unwrap();
    let launcher = temp.path().join(".git/hooks/pre-commit");
    fs::write(&launcher, "#!/bin/sh\necho existing\n").unwrap();

    let installed = quality(temp.path(), &["hooks", "install"]);

    assert_eq!(installed.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&installed.stderr).contains("not managed by quality"));
    assert_eq!(
        fs::read_to_string(launcher).unwrap(),
        "#!/bin/sh\necho existing\n"
    );
}

#[test]
fn hooks_status_reports_an_inactive_custom_hooks_path() {
    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    git(temp.path(), &["config", "core.hooksPath", ".custom-hooks"]);
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\nhooks:\n  pre-commit:\n    steps:\n      - command: git\n        args: [status, --short]\n",
    )
    .unwrap();

    let status = quality(temp.path(), &["hooks", "status"]);

    assert_eq!(status.status.code(), Some(2));
    let error = String::from_utf8_lossy(&status.stderr);
    assert!(error.contains("not active"), "{error}");
    // The folder is gone, as after removing Husky, so the error says how to recover.
    assert!(error.contains("that folder does not exist"), "{error}");
    assert!(
        error.contains("git config --unset core.hooksPath"),
        "{error}"
    );

    fs::create_dir(temp.path().join(".custom-hooks")).unwrap();
    let install = quality(temp.path(), &["hooks", "install"]);
    let error = String::from_utf8_lossy(&install.stderr);
    assert!(
        error.contains("remove the existing hook manager"),
        "{error}"
    );
}

#[test]
fn hooks_respect_an_inherited_hooks_path_without_writing_to_it() {
    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    let global_config = temp.path().join("global.gitconfig");
    fs::write(&global_config, "[core]\n\thooksPath = .custom-hooks\n").unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\nhooks:\n  pre-commit:\n    steps:\n      - command: git\n        args: [status, --short]\n",
    )
    .unwrap();

    for operation in ["install", "status"] {
        let output = isolated_command(env!("CARGO_BIN_EXE_quality"))
            .arg("--root")
            .arg(temp.path())
            .args(["hooks", operation])
            .env("GIT_CONFIG_GLOBAL", &global_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();

        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("core.hooksPath"));
        assert!(!temp.path().join(".custom-hooks").exists());
        assert!(!temp.path().join(".git/hooks/pre-commit").exists());
    }
}

/// A path as a quoted YAML string, whatever its separators and spaces.
fn yaml_path(path: &std::path::Path) -> String {
    serde_json::to_string(&path.display().to_string()).unwrap()
}

fn assert_hook_passed(output: &std::process::Output) {
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn hook_steps_in_a_worktree_leave_its_repository_alone() {
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    let worktree = temp.path().join("work tree");
    let fixture = temp.path().join("fixture");
    fs::create_dir(&main).unwrap();
    fs::create_dir(&fixture).unwrap();
    fs::write(fixture.join("file"), "fixture").unwrap();
    initialize_git(&main);
    git(
        &main,
        &["commit", "--quiet", "--allow-empty", "-m", "initial"],
    );
    git(
        &main,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "topic",
            worktree.to_str().unwrap(),
        ],
    );
    // Like a test suite that creates a repository of its own.
    fs::write(
        worktree.join("quality.yml"),
        format!(
            "version: 1\nhooks:\n  pre-push:\n    steps:\n      - command: git\n        args: [init, --quiet, {fixture}]\n      - command: git\n        args: [-C, {fixture}, add, file]\n",
            fixture = yaml_path(&fixture)
        ),
    )
    .unwrap();
    // Git names the worktree's own directory, so ask it rather than guess.
    let git_directory = isolated_command("git")
        .arg("-C")
        .arg(&worktree)
        .args(["rev-parse", "--absolute-git-dir"])
        .output()
        .unwrap();
    let git_directory =
        std::path::PathBuf::from(String::from_utf8_lossy(&git_directory.stdout).trim_end());
    let index = git_directory.join("index");
    let index_before = fs::read(&index).unwrap();

    // What Git exports to a hook in a linked worktree: its repository and its usual index.
    let output = isolated_command(env!("CARGO_BIN_EXE_quality"))
        .current_dir(&worktree)
        .args(["hooks", "run", "pre-push", "origin", "fixture"])
        .env("GIT_DIR", &git_directory)
        .env("GIT_INDEX_FILE", &index)
        .output()
        .unwrap();
    assert_hook_passed(&output);

    let bare = isolated_command("git")
        .arg("-C")
        .arg(&main)
        .args(["config", "--bool", "core.bare"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&bare.stdout).trim(), "false");
    assert_eq!(fs::read(&index).unwrap(), index_before);
    let staged = isolated_command("git")
        .arg("-C")
        .arg(&fixture)
        .arg("ls-files")
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&staged.stdout).trim(), "file");
}

#[test]
fn a_pre_commit_step_sees_the_temporary_index_of_the_commit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("work");
    fs::create_dir_all(root.join("sub")).unwrap();
    initialize_git(&root);
    git(
        &root,
        &["commit", "--quiet", "--allow-empty", "-m", "initial"],
    );
    fs::write(root.join("staged.txt"), "staged").unwrap();
    // `git commit -a` and `git commit <paths>` stage into a temporary index and give the hook
    // its path, relative to the top of the work tree. The usual index never has this file.
    let index = ".git/next-index-1.lock";
    let added = isolated_command("git")
        .current_dir(&root)
        .env("GIT_INDEX_FILE", index)
        .args(["add", "staged.txt"])
        .output()
        .unwrap();
    assert_hook_passed(&added);
    // From a subdirectory: Git resolves the relative index from the top of the work tree.
    fs::write(
        root.join("quality.yml"),
        "version: 1\nhooks:\n  pre-commit:\n    steps:\n      - command: git\n        args: [cat-file, -e, \":staged.txt\"]\n        working_directory: sub\n",
    )
    .unwrap();

    let output = isolated_command(env!("CARGO_BIN_EXE_quality"))
        .current_dir(&root)
        .args(["hooks", "run", "pre-commit"])
        .env("GIT_INDEX_FILE", index)
        .output()
        .unwrap();
    assert_hook_passed(&output);
}

#[test]
fn a_hook_that_quality_yml_does_not_configure_is_skipped_with_a_note() {
    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\nhooks:\n  commit-msg:\n    steps:\n      - command: git\n        args: [--version]\n",
    )
    .unwrap();
    let hook = |event: &str, variables: &[(&str, &str)], args: &[&str]| {
        let mut command = isolated_command(env!("CARGO_BIN_EXE_quality"));
        command
            .arg("--root")
            .arg(temp.path())
            .args(["hooks", "run", event])
            .args(args);
        for (name, value) in variables {
            command.env(name, value);
        }
        command.output().unwrap()
    };

    // A launcher that Quality installs names its event.
    let output = hook("pre-commit", &[("QUALITY_HOOK", "pre-commit")], &[]);
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("skipped the pre-commit hook, which quality.yml"),
        "{stderr}"
    );

    // A launcher from Quality 4.1 or another hook manager runs under Git alone.
    let output = hook(
        "pre-commit",
        &[("GIT_EXEC_PATH", "/usr/libexec/git-core")],
        &[],
    );
    assert!(output.status.success(), "{output:?}");

    // A direct call, such as from CI, fails and lists the configured hooks.
    let output = hook("pre-commit", &[], &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("does not configure the `pre-commit` hook; it configures: commit-msg"),
        "{stderr}"
    );

    // An event that Git does not have fails even inside a hook.
    let output = hook(
        "pre-commit-msg",
        &[("GIT_EXEC_PATH", "/usr/libexec/git-core")],
        &[],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("`pre-commit-msg` is not a Git hook"),
        "{stderr}"
    );

    // A step of one hook that calls another, unconfigured hook fails.
    let output = hook(
        "pre-commit",
        &[
            ("QUALITY_HOOK", "pre-push"),
            ("GIT_EXEC_PATH", "/usr/libexec/git-core"),
        ],
        &[],
    );
    assert!(!output.status.success());

    // A worktree of an older branch may have no quality.yml at all.
    fs::remove_file(temp.path().join("quality.yml")).unwrap();
    let output = hook(
        "commit-msg",
        &[("QUALITY_HOOK", "commit-msg")],
        &["message.txt"],
    );
    assert!(output.status.success(), "{output:?}");
}

#[cfg(unix)]
#[test]
fn an_installed_launcher_skips_a_hook_the_checkout_does_not_configure() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    initialize_git(root);
    fs::write(
        root.join("quality.yml"),
        "version: 1\nhooks:\n  pre-commit:\n    steps:\n      - command: git\n        args: [--version]\n",
    )
    .unwrap();
    assert!(quality(root, &["hooks", "install"]).status.success());
    let script = fs::read_to_string(root.join(".git/hooks/pre-commit")).unwrap();
    assert!(
        script.contains("export QUALITY_HOOK=pre-commit\n"),
        "{script}"
    );

    // As in a worktree of an older branch, quality.yml no longer configures the event.
    fs::write(root.join("quality.yml"), "version: 1\n").unwrap();
    let bin = std::path::Path::new(env!("CARGO_BIN_EXE_quality"))
        .parent()
        .unwrap();
    let path = std::env::join_paths(std::iter::once(bin.to_owned()).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    let committed = isolated_command("git")
        .current_dir(root)
        .args(["commit", "-q", "--allow-empty", "-m", "older branch"])
        .env("PATH", &path)
        .output()
        .unwrap();
    assert!(committed.status.success(), "{committed:?}");
    assert!(
        String::from_utf8_lossy(&committed.stderr).contains("skipped the pre-commit hook"),
        "{committed:?}"
    );
}

#[test]
fn hooks_run_under_a_newer_cli_than_the_pin() {
    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    fs::write(temp.path().join(".quality-version"), "0.1.0\n").unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\nhooks:\n  pre-commit:\n    steps:\n      - command: git\n        args: [--version]\n",
    )
    .unwrap();

    let output = quality(temp.path(), &["hooks", "run", "pre-commit"]);
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("pins quality 0.1.0"), "{stderr}");

    // Other commands keep refusing a pin from an older major version.
    let output = quality(temp.path(), &["doctor"]);
    assert!(!output.status.success());
}
