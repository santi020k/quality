use std::fs;
use std::path::Path;
use std::process::Command;

fn isolated_git() -> Command {
    let mut git = Command::new("git");
    for variable in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_PREFIX",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        git.env_remove(variable);
    }
    git
}

fn git(root: &Path, args: &[&str]) {
    let output = isolated_git()
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn write(root: &Path, path: &str, contents: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

/// Every path under the root with its length and modification time.
fn state(root: &Path) -> Vec<(String, u64, std::time::SystemTime)> {
    let mut entries = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory).unwrap() {
            let entry = entry.unwrap();
            let metadata = fs::symlink_metadata(entry.path()).unwrap();
            if metadata.is_dir() {
                pending.push(entry.path());
            }
            entries.push((
                entry.path().display().to_string(),
                metadata.len(),
                metadata.modified().unwrap(),
            ));
        }
    }
    entries.sort();
    entries
}

fn snapshot(root: &Path, format: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_quality"))
        .arg("--root")
        .arg(root)
        .args(["snapshot", "--format", format])
        .output()
        .unwrap()
}

#[test]
fn snapshot_profiles_the_working_tree_without_writing_or_printing_contents() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "--quiet"]);
    write(root, ".gitignore", "dist/\n");
    write(root, "src/a.ts", "same secret text");
    write(root, "src/b.ts", "same secret text");
    write(root, "src/gone.ts", "removed");
    git(root, &["add", "."]);
    git(root, &["commit", "--quiet", "-m", "Fixture"]);
    fs::remove_file(root.join("src/gone.ts")).unwrap();
    write(root, "src/new.ts", "untracked");
    write(root, "dist/out.js", "ignored");
    let before = state(root);

    let output = snapshot(root, "json");
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains("secret"), "{stdout}");
    let profile: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(profile["tracked"], 4);
    assert_eq!(profile["untracked"], 1);
    assert_eq!(profile["deleted"], 1);
    assert_eq!(profile["files"], 4);
    assert_eq!(profile["hashed_files"], 4);
    assert_eq!(profile["unique_contents"], 3);
    assert_eq!(profile["shared_contents"], 1);
    assert_eq!(profile["duplicate_files"], 1);
    assert_eq!(profile["duplicate_bytes"], 16);
    assert!(profile["timings_ms"]["hash"].is_u64());

    let pretty = snapshot(root, "pretty");
    assert!(pretty.status.success(), "{pretty:?}");
    let text = String::from_utf8(pretty.stdout).unwrap();
    assert!(text.contains("4 tracked, 1 untracked, 1 deleted"), "{text}");
    assert!(!text.contains("secret"), "{text}");

    assert_eq!(before, state(root));
}

#[test]
fn snapshot_outside_a_work_tree_fails() {
    let directory = tempfile::tempdir().unwrap();
    let inside = isolated_git()
        .args(["rev-parse", "--is-inside-work-tree"])
        .current_dir(directory.path())
        .output()
        .unwrap();
    if inside.status.success() {
        return;
    }
    assert!(!snapshot(directory.path(), "json").status.success());
}

#[cfg(unix)]
#[test]
fn snapshot_does_not_read_through_replaced_directories_or_merge_invalid_names() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let external = tempfile::tempdir().unwrap();
    git(root, &["init", "--quiet"]);
    write(root, "src/file", "inside");
    git(root, &["add", "."]);
    fs::remove_file(root.join("src/file")).unwrap();
    fs::remove_dir(root.join("src")).unwrap();
    write(external.path(), "file", "outside");
    std::os::unix::fs::symlink(external.path(), root.join("src")).unwrap();
    for name in ["line\nbreak", "another\nbreak"] {
        fs::write(root.join(name), "skipped_paths").unwrap();
    }
    let output = snapshot(root, "json");
    assert!(output.status.success(), "{output:?}");
    let profile: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(profile["hashed_files"], 0, "{profile}");
    assert_eq!(profile["skipped_paths"], 3, "{profile}");
}
