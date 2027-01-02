use std::fs;

use crate::support::{git, initialize_git, isolated_command, quality};

#[test]
fn exports_hook_helpers() {
    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    fs::write(temp.path().join("quality.yml"), "version: 1\n").unwrap();
    for (name, expected) in [
        (
            "parallel-helper",
            include_str!("../../templates/parallel-hooks.mjs"),
        ),
        (
            "validation-helper",
            include_str!("../../templates/validation-helper.mjs"),
        ),
        (
            "screenshot-helper",
            include_str!("../../templates/screenshot-helper.mjs"),
        ),
    ] {
        let output = quality(temp.path(), &["hooks", name]);
        assert!(output.status.success(), "{name}");
        assert_eq!(output.stdout, expected.as_bytes(), "{name}");
    }
}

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
    // Once the gate passes, a pull that Git cannot complete is 2, whatever Git exited with, so it
    // never reads as the failed gate's 1. Git's own output and status stay visible. A missing
    // branch and an absent repository fail the fetch; an unknown option is a Git usage error,
    // whose status is above 2.
    let absent = temp.path().join("no-such-repository");
    let mut statuses = Vec::new();
    for git_args in [
        [remote.to_str().unwrap(), "missing"],
        [absent.to_str().unwrap(), "main"],
        ["--ff-only", "--option-git-does-not-know"],
    ] {
        let direct = isolated_command("git")
            .current_dir(&checkout)
            .arg("pull")
            .args(git_args)
            .output()
            .unwrap();
        assert!(!direct.status.success(), "{git_args:?}: {direct:?}");
        let mut args = vec!["pull", "--"];
        args.extend(git_args);
        let output = quality(&checkout, &args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{git_args:?}: {stderr}");
        let gits = String::from_utf8_lossy(&direct.stderr);
        let first = gits.lines().next().unwrap_or_default();
        assert!(stderr.contains(first), "{git_args:?}: {stderr}");
        let diagnostic = format!(
            "git pull failed after the pre-pull gate passed ({})",
            direct.status
        );
        assert!(stderr.contains(&diagnostic), "{git_args:?}: {stderr}");
        statuses.extend(direct.status.code());
    }
    assert!(statuses.iter().any(|&code| code > 2), "{statuses:?}");
}

#[test]
fn pull_runs_the_pre_pull_gate_a_profile_infers() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    initialize_git(root);
    fs::write(
        root.join("quality.yml"),
        "version: 1\nprofile: recommended\n",
    )
    .unwrap();
    fs::write(
        root.join("package.json"),
        r#"{"scripts":{"prepull":"node gate.cjs"}}"#,
    )
    .unwrap();
    fs::write(
        root.join("gate.cjs"),
        "require('node:fs').writeFileSync('ran', 'yes'); process.exit(7);",
    )
    .unwrap();
    let args = ["pull", "--", "--ff-only", "missing-remote"];
    let status = quality(root, &["hooks", "status"]);
    assert!(String::from_utf8_lossy(&status.stdout).contains("quality pull"));
    // The inferred gate runs and its failure stops the pull before Git fetches.
    let gated = quality(root, &args);
    assert_eq!(gated.status.code(), Some(1), "{gated:?}");
    assert!(root.join("ran").is_file(), "{gated:?}");
    assert!(
        !String::from_utf8_lossy(&gated.stderr).contains("configures none"),
        "{gated:?}"
    );
    assert!(!root.join(".git/FETCH_HEAD").exists());

    // A script that runs `quality pull` itself is not inferred, so the pull cannot recurse.
    fs::write(
        root.join("package.json"),
        r#"{"scripts":{"prepull":"quality pull"}}"#,
    )
    .unwrap();
    let recursive = quality(root, &args);
    assert_eq!(recursive.status.code(), Some(2), "{recursive:?}");
    assert!(
        String::from_utf8_lossy(&recursive.stderr).contains("configures none"),
        "{recursive:?}"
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

/// What `quality hooks install` wrote before the launcher chose among installed releases.
#[cfg(unix)]
const LEGACY_LAUNCHER: &str = r#"#!/bin/sh
# Managed by quality. Do not edit.
export QUALITY_HOOK=pre-commit
root="$(git rev-parse --show-toplevel)"
bin="$(cd "$root/node_modules/.bin" 2>/dev/null && pwd)"
if [ -x "$bin/quality" ] && command -v node >/dev/null 2>&1; then
  PATH="$bin:$PATH"
  export PATH
fi
exec quality --root "$root" hooks run pre-commit "$@"
"#;

#[cfg(unix)]
#[test]
fn a_launcher_runs_an_installed_release_of_the_pin_instead_of_a_stale_one_on_path() {
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir(&root).unwrap();
    initialize_git(&root);
    fs::write(
        root.join("quality.yml"),
        "version: 1\nhooks:\n  pre-commit:\n    steps:\n      - command: git\n        args: [--version]\n",
    )
    .unwrap();
    assert!(quality(&root, &["hooks", "install"]).status.success());
    // The pin is read when the hook runs, so it can name releases that only fakes report.
    fs::write(root.join(".quality-version"), "77.1.0\n").unwrap();

    // Each fake answers `--version` like Quality and records which one ran the hook.
    let fake = |folder: &Path, reported: &str, label: &str| -> PathBuf {
        fs::create_dir_all(folder).unwrap();
        let binary = folder.join("quality");
        fs::write(
            &binary,
            format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'quality {reported}'; exit 0; fi\nprintf '%s\\n' {label} \"$@\" > used.txt\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        folder.to_path_buf()
    };
    let tools = temp.path().join("tools");
    fs::create_dir(&tools).unwrap();
    for tool in ["git", "find", "id"] {
        std::os::unix::fs::symlink(which::which(tool).unwrap(), tools.join(tool)).unwrap();
    }
    let stale = fake(&temp.path().join("stale"), "4.9.0", "stale");
    let release = fake(&temp.path().join("release"), "77.1.0", "release");
    let newer = fake(&temp.path().join("newer"), "78.0.0", "newer");
    let prerelease = fake(&temp.path().join("prerelease"), "78.0.0-rc.1", "prerelease");
    // A binary inside the checkout never runs, even when it reports the pin.
    let project = fake(&root.join("bin"), "77.1.0", "project");
    let home = temp.path().join("home");
    let cached = fake(&home.join("versions/77.1.0"), "77.1.0", "cache").join("quality");

    let commit = |folders: &[&PathBuf], quality_home: &Path| {
        let _ = fs::remove_file(root.join("used.txt"));
        let output = isolated_command("git")
            .current_dir(&root)
            .args(["commit", "-q", "--allow-empty", "-m", "try the hook"])
            .env("PATH", std::env::join_paths(folders).unwrap())
            .env("QUALITY_HOME", quality_home)
            .output()
            .unwrap();
        let used = fs::read_to_string(root.join("used.txt")).unwrap_or_default();
        (output, used)
    };
    let empty = crate::support::empty_quality_home();

    // The exact pin wins over a later release earlier on PATH.
    let (output, used) = commit(&[&project, &stale, &newer, &release, &tools], &empty);
    assert!(output.status.success(), "{output:?}");
    assert!(used.starts_with("release\n--root\n"), "{used}");
    assert!(used.ends_with("hooks\nrun\npre-commit\n"), "{used}");
    assert!(output.stderr.is_empty(), "{output:?}");

    // A later release may run hooks for an older pin; a prerelease is never later.
    let (output, used) = commit(&[&stale, &prerelease, &newer, &tools], &empty);
    assert!(output.status.success(), "{output:?}");
    assert!(used.starts_with("newer\n"), "{used}");

    // The per-user cache supplies the pin when PATH has only a stale release.
    let (output, used) = commit(&[&stale, &tools], &home);
    assert!(output.status.success(), "{output:?}");
    assert!(used.starts_with("cache\n"), "{used}");

    // A cached binary that anyone could replace is not trusted. The stale release then runs,
    // to report the pin itself, after a note on how to recover.
    fs::set_permissions(&cached, fs::Permissions::from_mode(0o757)).unwrap();
    let (output, used) = commit(&[&stale, &tools], &home);
    assert!(used.starts_with("stale\n"), "{used}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("pins quality 77.1.0, but no installed quality reports it"),
        "{stderr}"
    );
    assert!(stderr.contains("reports 4.9.0"), "{stderr}");
    assert!(stderr.contains("Install quality 77.1.0"), "{stderr}");

    // Only the checkout's own binary is left, so the hook stops instead of running it.
    let (output, used) = commit(&[&project, &tools], &empty);
    assert!(!output.status.success(), "{output:?}");
    assert!(used.is_empty(), "{used}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("no installed quality was found to run the pre-commit hook"),
        "{stderr}"
    );

    // Without a pin, the first installed quality runs, as before, and none is probed.
    fs::remove_file(root.join(".quality-version")).unwrap();
    let (output, used) = commit(&[&project, &stale, &release, &tools], &empty);
    assert!(output.status.success(), "{output:?}");
    assert!(used.starts_with("stale\n"), "{used}");
}

#[cfg(unix)]
#[test]
fn a_launcher_rejects_a_malformed_pin_before_probing_any_quality() {
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir(&root).unwrap();
    initialize_git(&root);
    fs::write(
        root.join("quality.yml"),
        "version: 1\nhooks:\n  pre-commit:\n    steps:\n      - command: git\n        args: [--version]\n",
    )
    .unwrap();
    assert!(quality(&root, &["hooks", "install"]).status.success());

    // Each fake logs every call, including `--version` probes, so a rejection can show none ran.
    let calls = temp.path().join("calls.txt");
    let fake = |folder: &Path, reported: &str, label: &str| -> PathBuf {
        fs::create_dir_all(folder).unwrap();
        let binary = folder.join("quality");
        fs::write(
            &binary,
            format!(
                "#!/bin/sh\nprintf '%s %s\\n' {label} \"$1\" >> '{}'\nif [ \"$1\" = --version ]; then echo 'quality {reported}'; fi\n",
                calls.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        folder.to_path_buf()
    };
    let tools = temp.path().join("tools");
    fs::create_dir(&tools).unwrap();
    for tool in ["git", "find", "id"] {
        std::os::unix::fs::symlink(which::which(tool).unwrap(), tools.join(tool)).unwrap();
    }
    let stale = fake(&temp.path().join("stale"), "4.9.0", "stale");
    let release = fake(&temp.path().join("release"), "77.1.0", "release");
    let path = std::env::join_paths([&stale, &release, &tools]).unwrap();
    let commit = |pin: &str| {
        fs::write(root.join(".quality-version"), pin).unwrap();
        let _ = fs::remove_file(&calls);
        let output = isolated_command("git")
            .current_dir(&root)
            .args(["commit", "-q", "--allow-empty", "-m", "try the hook"])
            .env("PATH", &path)
            .env("QUALITY_HOME", crate::support::empty_quality_home())
            .output()
            .unwrap();
        let ran = fs::read_to_string(&calls).unwrap_or_default();
        (output, ran)
    };

    // Text around the version, more than one line, leading zeros, incomplete parts and numbers
    // beyond u64 used to be cut down to a version; now the hook stops and nothing is probed.
    for pin in [
        "",
        " \n",
        "v77.1.0\n",
        "77.1.0 junk\n",
        "77.1.0\n78.0.0\n",
        "77.1.0\u{feff}",
        "077.1.0",
        "77.1",
        "77.1.0.0",
        "77.1.0-",
        "77.1.0-01",
        "77.1.0-rc..1",
        "77.1.0+",
        "77.1.0+a+b",
        "18446744073709551616.0.0",
        "77.1.0\u{200b}",
    ] {
        let (output, ran) = commit(pin);
        assert!(!output.status.success(), "{pin:?}: {output:?}");
        assert!(ran.is_empty(), "{pin:?}: {ran}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(".quality-version does not hold a valid version"),
            "{pin:?}: {stderr}"
        );
    }

    // A BOM and whitespace around the version are accepted, as Quality accepts them.
    for pin in [
        "77.1.0",
        "\u{feff}77.1.0\r\n",
        " \t77.1.0\n\n",
        "\u{a0}\u{3000}77.1.0\u{2028}\u{85}\n",
    ] {
        let (output, ran) = commit(pin);
        assert!(output.status.success(), "{pin:?}: {output:?}");
        assert!(ran.ends_with("release --root\n"), "{pin:?}: {ran}");
        assert!(output.stderr.is_empty(), "{pin:?}: {output:?}");
    }

    // A release still runs hooks for an earlier prerelease pin.
    let (output, ran) = commit("77.1.0-rc.1\n");
    assert!(output.status.success(), "{output:?}");
    assert!(ran.ends_with("release --root\n"), "{ran}");

    // Valid pins that nothing reports, including the largest core number, are not rejected;
    // the first installed quality runs to report them.
    for pin in [
        "18446744073709551615.0.0",
        "77.1.0+build.001",
        "78.0.0-0.a-b",
    ] {
        let (_, ran) = commit(pin);
        assert!(ran.ends_with("stale --root\n"), "{pin:?}: {ran}");
    }
}

#[cfg(unix)]
#[test]
fn a_launcher_runs_only_an_explicit_pin_binary_that_reports_the_pin() {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir(&root).unwrap();
    initialize_git(&root);
    fs::write(
        root.join("quality.yml"),
        "version: 1\nhooks:\n  pre-commit:\n    steps:\n      - command: git\n        args: [--version]\n",
    )
    .unwrap();
    assert!(quality(&root, &["hooks", "install"]).status.success());
    fs::write(root.join(".quality-version"), "77.1.0\n").unwrap();

    // Each fake records its label and the PATH it was started with.
    let fake = |folder: &Path, reported: &str, label: &str| {
        fs::create_dir_all(folder).unwrap();
        let binary = folder.join("quality");
        fs::write(
            &binary,
            format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'quality {reported}'; exit 0; fi\nprintf '%s\\n' {label} \"$PATH\" > used.txt\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        binary
    };
    let tools = temp.path().join("tools");
    fs::create_dir(&tools).unwrap();
    for tool in ["git", "find", "id"] {
        std::os::unix::fs::symlink(which::which(tool).unwrap(), tools.join(tool)).unwrap();
    }
    let release = fake(&temp.path().join("release"), "77.1.0", "release");
    let chosen = fake(&temp.path().join("chosen"), "77.1.0", "chosen");
    let stale = fake(&temp.path().join("stale"), "4.9.0", "stale");
    let path = std::env::join_paths([release.parent().unwrap(), tools.as_path()]).unwrap();
    let commit = |variables: &[(&str, &std::ffi::OsStr)]| {
        let _ = fs::remove_file(root.join("used.txt"));
        let mut command = isolated_command("git");
        command
            .current_dir(&root)
            .args(["commit", "-q", "--allow-empty", "-m", "try the hook"])
            .env("PATH", &path)
            .env("QUALITY_HOME", crate::support::empty_quality_home());
        for (name, value) in variables {
            command.env(name, value);
        }
        let output = command.output().unwrap();
        let used = fs::read_to_string(root.join("used.txt")).unwrap_or_default();
        (output, used)
    };
    fn binary(value: &Path) -> [(&'static str, &std::ffi::OsStr); 1] {
        [("QUALITY_PIN_BINARY", value.as_os_str())]
    }

    // The explicit binary wins over the pin on PATH, and its folder is not added to PATH.
    let (output, used) = commit(&binary(&chosen));
    assert!(output.status.success(), "{output:?}");
    assert!(used.starts_with("chosen\n"), "{used}");
    let chosen_folder = chosen.parent().unwrap().display().to_string();
    assert!(!used.contains(&chosen_folder), "{used}");

    // An explicit binary that cannot be honored stops the hook; nothing else runs.
    let refused = |variables: &[(&str, &std::ffi::OsStr)], expected: &str| {
        let (output, used) = commit(variables);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(used.is_empty(), "{used}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(expected), "{stderr}");
    };
    refused(
        &binary(&stale),
        "reports 4.9.0, not the pinned quality 77.1.0",
    );
    refused(
        &binary(Path::new("chosen/quality")),
        "must be an absolute path",
    );
    refused(
        &binary(&temp.path().join("missing/quality")),
        "is not an executable file",
    );
    let off = [
        ("QUALITY_PIN_BINARY", chosen.as_os_str()),
        ("QUALITY_PIN_RESOLUTION", std::ffi::OsStr::new("off")),
    ];
    refused(&off, "QUALITY_PIN_RESOLUTION=off");

    // Without a pin, the variable has nothing to select.
    fs::remove_file(root.join(".quality-version")).unwrap();
    let (output, used) = commit(&binary(&stale));
    assert!(output.status.success(), "{output:?}");
    assert!(used.starts_with("release\n"), "{used}");
}

#[cfg(unix)]
#[test]
fn migration_reports_old_launchers_for_profile_hooks() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    initialize_git(root);
    fs::write(
        root.join("quality.yml"),
        "version: 1\nprofile: recommended\n",
    )
    .unwrap();
    let hooks = root.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    fs::write(hooks.join("pre-commit"), LEGACY_LAUNCHER).unwrap();

    let audit = quality(root, &["migrate", "--dry-run"]);
    let stdout = String::from_utf8_lossy(&audit.stdout);
    assert!(
        stdout.contains("Managed launcher(s) pre-commit"),
        "{audit:?}"
    );
}

#[cfg(unix)]
#[test]
fn hooks_install_updates_launchers_from_an_older_release_and_removes_a_stale_pre_pull() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    initialize_git(root);
    fs::write(
        root.join("quality.yml"),
        "version: 1\nhooks:\n  pre-commit:\n    steps:\n      - command: git\n        args: [--version]\n  pre-pull:\n    steps:\n      - command: git\n        args: [--version]\n",
    )
    .unwrap();
    let hooks = root.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    let launcher = hooks.join("pre-commit");
    fs::write(&launcher, LEGACY_LAUNCHER).unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
    // Git never runs a pre-pull hook, so a managed one is only a leftover.
    let pre_pull = hooks.join("pre-pull");
    fs::write(&pre_pull, LEGACY_LAUNCHER.replace("pre-commit", "pre-pull")).unwrap();

    // The older launcher still runs, so status passes but says how to update it.
    let status = quality(root, &["hooks", "status"]);
    assert!(status.status.success(), "{status:?}");
    let stdout = String::from_utf8_lossy(&status.stdout);
    assert!(
        stdout.contains("pre-commit (installed by an older quality; run `quality hooks install`"),
        "{stdout}"
    );

    let installed = quality(root, &["hooks", "install"]);
    assert!(installed.status.success(), "{installed:?}");
    let stdout = String::from_utf8_lossy(&installed.stdout);
    assert!(stdout.contains("Updated pre-commit"), "{stdout}");
    assert!(
        stdout.contains("Removed the unused pre-pull launcher"),
        "{stdout}"
    );
    assert!(!pre_pull.exists());
    let text = fs::read_to_string(&launcher).unwrap();
    assert!(text.contains(".quality-version"), "{text}");
    // Nothing absolute that could go stale after an upgrade is written into the launcher.
    assert!(!text.contains(env!("CARGO_BIN_EXE_quality")), "{text}");
    assert!(!text.contains(&root.display().to_string()), "{text}");
    let status = quality(root, &["hooks", "status"]);
    assert!(status.status.success(), "{status:?}");
    assert!(
        !String::from_utf8_lossy(&status.stdout).contains("older quality"),
        "{status:?}"
    );

    // Another tool's pre-pull is left alone, and an up-to-date launcher is not reported as updated.
    fs::write(&pre_pull, "#!/bin/sh\necho mine\n").unwrap();
    let again = quality(root, &["hooks", "install"]);
    assert!(again.status.success(), "{again:?}");
    assert!(
        String::from_utf8_lossy(&again.stdout).contains("Installed pre-commit"),
        "{again:?}"
    );
    assert_eq!(
        fs::read_to_string(&pre_pull).unwrap(),
        "#!/bin/sh\necho mine\n"
    );
}

#[test]
fn hooks_install_reports_a_binary_hook_as_unmanaged() {
    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\nhooks:\n  pre-commit:\n    steps:\n      - command: git\n        args: [status, --short]\n",
    )
    .unwrap();
    let hooks = temp.path().join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    let existing = [0x7f, b'E', b'L', b'F', 0xff, 0xfe, 0, b'\n'];
    fs::write(hooks.join("pre-commit"), existing).unwrap();

    let installed = quality(temp.path(), &["hooks", "install"]);

    assert_eq!(installed.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&installed.stderr);
    assert!(stderr.contains("not managed by quality"), "{stderr}");
    assert_eq!(fs::read(hooks.join("pre-commit")).unwrap(), existing);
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

    // A launcher from Quality 4.1 or another hook manager runs under Git alone. It is no
    // longer treated as a managed launcher, and the guidance names the fix.
    let output = hook(
        "pre-commit",
        &[("GIT_EXEC_PATH", "/usr/libexec/git-core")],
        &[],
    );
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("quality hooks install"), "{stderr}");
    assert!(stderr.contains("QUALITY_HOOK=pre-commit"), "{stderr}");
    assert!(!stderr.contains("deprecated"), "{stderr}");

    let old = hook("pre-commit", &[("GIT_EXEC_PATH", "/git")], &[]);
    assert_eq!(old.status.code(), Some(2), "{old:?}");
    assert!(String::from_utf8_lossy(&old.stderr).contains("quality hooks install"));
    let current = hook("pre-commit", &[("QUALITY_HOOK", "pre-commit")], &[]);
    assert!(current.status.success(), "{current:?}");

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

    // An older branch with no policy must ignore a launcher shared across worktrees.
    fs::remove_file(root.join("quality.yml")).unwrap();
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

#[test]
fn compact_hook_presets_preserve_arguments_parsers_and_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join("quality.yml");
    let text = r#"version: 1
hooks:
  pre-commit:
    - name: Check changed files with Pawl
      parser: pawl-json
      run: [pnpm, --silent, exec, pawl, check, --changed, --ci, --format, json]
      working_directory: web
    - {name: Other parser, run: [pnpm, --silent, exec, pawl, check, --changed, --ci, --format, json]}
  commit-msg:
    - {name: Validate commit message, pass_hook_args: true, run: [quality, commit, check]}
    - {name: No forwarding, run: [quality, commit, check]}
  pre-pull:
    steps:
      - name: Check local edits for whitespace errors
        command: git
        args: [diff, --check, HEAD, --]
"#;
    fs::write(&path, text).unwrap();
    let run = |args: &[&str]| {
        let result = quality(root, args);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap()
    };
    let before = run(&["config", "show"]);
    let preview = run(&["config", "simplify", "--compact"]);
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    for preset in ["pawl-changed", "commit-check", "whitespace-check"] {
        assert_eq!(
            preview.matches(&format!("uses: {preset}")).count(),
            1,
            "{preview}"
        );
    }
    assert!(preview.contains("working_directory: web"));
    fs::write(path, &preview).unwrap();
    assert_eq!(run(&["config", "show"]), before);
    assert_eq!(run(&["config", "simplify", "--compact"]), preview);
}
