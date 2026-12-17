use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use walkdir::{DirEntry, WalkDir};

#[derive(Clone, Debug)]
pub struct Project {
    pub root: PathBuf,
    file_names: BTreeSet<String>,
    extensions: BTreeSet<String>,
    relative_paths: BTreeSet<PathBuf>,
    directory_extensions: BTreeSet<String>,
}

impl Project {
    pub fn discover(root: &Path) -> Result<Self> {
        let mut file_names = BTreeSet::new();
        let mut extensions = BTreeSet::new();
        let mut relative_paths = BTreeSet::new();
        let mut directory_extensions = BTreeSet::new();

        let ignored = git_ignored(root);
        let visit = |entry: &DirEntry| {
            should_visit(entry)
                && !is_other_checkout(entry)
                && !entry
                    .path()
                    .strip_prefix(root)
                    .is_ok_and(|relative| ignored.contains(relative))
        };
        for entry in WalkDir::new(root).into_iter().filter_entry(visit) {
            let entry = entry.with_context(|| {
                format!(
                    "could not inspect project contents under {}",
                    root.display()
                )
            })?;
            let path = entry.path();
            if entry.file_type().is_dir() {
                if let Some(extension) = path.extension().and_then(|value| value.to_str()) {
                    directory_extensions.insert(extension.to_ascii_lowercase());
                }
                continue;
            }
            if let Some(name) = path.file_name().and_then(|value| value.to_str()) {
                file_names.insert(name.to_owned());
            }
            if let Some(extension) = path.extension().and_then(|value| value.to_str()) {
                extensions.insert(extension.to_ascii_lowercase());
            }
            if let Ok(relative) = path.strip_prefix(root) {
                relative_paths.insert(relative.to_owned());
            }
        }

        Ok(Self {
            root: root.to_owned(),
            file_names,
            extensions,
            relative_paths,
            directory_extensions,
        })
    }

    pub fn has_file(&self, name: &str) -> bool {
        self.file_names.contains(name)
    }

    pub fn has_extension(&self, extension: &str) -> bool {
        self.extensions.contains(extension)
    }

    pub fn has_directory_extension(&self, extension: &str) -> bool {
        self.directory_extensions
            .contains(&extension.to_ascii_lowercase())
    }

    pub fn path_contains(&self, fragment: &str) -> bool {
        self.relative_paths
            .iter()
            .any(|path| path.to_string_lossy().contains(fragment))
    }

    pub fn relative_paths(&self) -> impl Iterator<Item = &Path> {
        self.relative_paths.iter().map(PathBuf::as_path)
    }

    pub fn paths_named(&self, name: &str) -> impl Iterator<Item = &Path> {
        self.relative_paths
            .iter()
            .filter(move |path| path.file_name().and_then(|value| value.to_str()) == Some(name))
            .map(PathBuf::as_path)
    }

    pub fn paths_with_extension(&self, extension: &str) -> impl Iterator<Item = &Path> {
        let extension = extension.to_ascii_lowercase();
        self.relative_paths
            .iter()
            .filter(move |path| {
                path.extension()
                    .and_then(|value| value.to_str())
                    .is_some_and(|value| value.eq_ignore_ascii_case(&extension))
            })
            .map(PathBuf::as_path)
    }

    #[cfg(test)]
    pub fn contains_path(&self, path: &Path) -> bool {
        self.relative_paths.contains(path)
    }
}

/// The untracked paths under `root` that Git ignores, relative to it, with ignored
/// directories listed once. Tracked files are never in it, so a checkout reads the same
/// committed project everywhere; what it leaves out is local output, such as build
/// folders and the worktrees of coding agents. Empty outside a repository, or when Git
/// cannot say, so every path is read as before.
fn git_ignored(root: &Path) -> BTreeSet<PathBuf> {
    let Ok(output) = crate::git::command(root)
        .args([
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ])
        .output()
    else {
        return BTreeSet::new();
    };
    if !output.status.success() {
        return BTreeSet::new();
    }
    let paths: BTreeSet<PathBuf> = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .filter_map(|path| std::str::from_utf8(path).ok())
        .map(|path| PathBuf::from(path.trim_end_matches('/')))
        .collect();
    // A root inside an ignored folder lists itself; reading nothing would hide the project.
    if paths
        .iter()
        .any(|path| path.as_os_str().is_empty() || path == Path::new("."))
    {
        return BTreeSet::new();
    }
    paths
}

/// A folder below the root that holds another checkout: a nested repository, or a linked
/// worktree such as the ones coding agents create. Its files belong to that checkout. A
/// submodule stays part of the project, as before.
fn is_other_checkout(entry: &DirEntry) -> bool {
    if entry.depth() == 0 || !entry.file_type().is_dir() {
        return false;
    }
    let marker = entry.path().join(".git");
    if marker.is_dir() {
        return true;
    }
    std::fs::read_to_string(&marker).is_ok_and(|text| {
        text.lines().next().is_some_and(|line| {
            line.strip_prefix("gitdir:").is_some_and(|target| {
                let target = target.trim().replace('\\', "/");
                target.contains("/worktrees/")
            })
        })
    })
}

fn should_visit(entry: &DirEntry) -> bool {
    if entry.depth() == 0 {
        return true;
    }
    !matches!(
        entry.file_name().to_str(),
        Some(
            ".astro"
                | ".build"
                | ".git"
                | ".next"
                | ".pnpm-patches"
                | ".turbo"
                | ".yarn"
                | "build"
                | "coverage"
                | "DerivedData"
                | "node_modules"
                | "target"
                | "vendor"
        )
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_build_directories() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("App.swift"), "").unwrap();
        std::fs::create_dir(temp.path().join("build")).unwrap();
        std::fs::write(temp.path().join("build/Generated.kt"), "").unwrap();
        let project = Project::discover(temp.path()).unwrap();
        assert!(project.has_extension("swift"));
        assert!(!project.has_extension("kt"));
    }

    #[test]
    fn ignores_dependency_caches_and_patched_package_snapshots() {
        let temp = tempfile::tempdir().unwrap();
        for directory in [".next", ".pnpm-patches", ".yarn", "coverage"] {
            std::fs::create_dir(temp.path().join(directory)).unwrap();
            std::fs::write(temp.path().join(directory).join("package.json"), "{}").unwrap();
            std::fs::write(temp.path().join(directory).join("Generated.swift"), "").unwrap();
        }

        let project = Project::discover(temp.path()).unwrap();

        assert!(!project.has_file("package.json"));
        assert!(!project.has_extension("swift"));
    }

    #[test]
    fn keeps_marker_locations_for_workspace_discovery() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join("apps/android")).unwrap();
        std::fs::write(temp.path().join("apps/android/gradlew"), "").unwrap();
        std::fs::write(temp.path().join("apps/android/App.kt"), "").unwrap();

        let project = Project::discover(temp.path()).unwrap();
        assert_eq!(
            project.paths_named("gradlew").collect::<Vec<_>>(),
            vec![Path::new("apps/android/gradlew")]
        );
        assert_eq!(
            project.paths_with_extension("kt").collect::<Vec<_>>(),
            vec![Path::new("apps/android/App.kt")]
        );
        assert!(project.contains_path(Path::new("apps/android/App.kt")));
    }

    #[test]
    fn discovers_workspaces_deeper_than_six_levels() {
        let temp = tempfile::tempdir().unwrap();
        let nested = temp.path().join("groups/a/b/c/d/e/f/application");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("Cargo.toml"), "[package]\nname = \"deep\"\n").unwrap();

        let project = Project::discover(temp.path()).unwrap();

        assert!(project.has_file("Cargo.toml"));
        assert_eq!(
            project.paths_named("Cargo.toml").collect::<Vec<_>>(),
            vec![Path::new("groups/a/b/c/d/e/f/application/Cargo.toml")]
        );
    }

    fn git(root: &Path, args: &[&str]) {
        let status = crate::git::command(root)
            .args(args)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    fn write(root: &Path, path: &str, content: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    #[test]
    fn leaves_out_what_git_ignores_but_keeps_tracked_files() {
        let temp = tempfile::tempdir().unwrap();
        git(temp.path(), &["init", "--quiet"]);
        write(
            temp.path(),
            ".gitignore",
            "/out/
/.agents/
*.local.swift
",
        );
        write(temp.path(), "src/index.ts", "");
        write(temp.path(), "out/Generated.kt", "");
        write(
            temp.path(),
            ".agents/worktree/apps/site/astro.config.mjs",
            "",
        );
        write(temp.path(), "src/Scratch.local.swift", "");
        write(temp.path(), "src/Kept.local.swift", "");
        git(temp.path(), &["add", "--force", "src/Kept.local.swift"]);

        let project = Project::discover(temp.path()).unwrap();

        assert!(project.has_extension("ts"));
        assert!(
            !project.has_extension("kt"),
            "ignored output is not the project"
        );
        assert!(!project.has_file("astro.config.mjs"));
        assert!(project.contains_path(Path::new("src/Kept.local.swift")));
        assert!(!project.contains_path(Path::new("src/Scratch.local.swift")));

        // A root inside an ignored folder still reads its own files.
        let inside = Project::discover(&temp.path().join("out")).unwrap();
        assert!(inside.has_extension("kt"));
    }

    #[test]
    fn leaves_out_nested_checkouts_but_keeps_submodules() {
        let temp = tempfile::tempdir().unwrap();
        write(temp.path(), "src/index.ts", "");
        write(
            temp.path(),
            "worktrees/feature/.git",
            "gitdir: /repository/.git/worktrees/feature\n",
        );
        write(temp.path(), "worktrees/feature/App.swift", "");
        write(temp.path(), "clone/.git/HEAD", "ref: refs/heads/main\n");
        write(temp.path(), "clone/Main.kt", "");
        write(
            temp.path(),
            "vendor-lib/.git",
            "gitdir: ../.git/modules/vendor-lib\n",
        );
        write(temp.path(), "vendor-lib/lib.py", "");

        let project = Project::discover(temp.path()).unwrap();

        assert!(project.has_extension("ts"));
        assert!(
            !project.has_extension("swift"),
            "a linked worktree is another checkout"
        );
        assert!(
            !project.has_extension("kt"),
            "a nested repository is another checkout"
        );
        assert!(
            project.has_extension("py"),
            "a submodule stays part of the project"
        );
    }

    #[test]
    fn reports_project_traversal_errors() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("does-not-exist");

        let error = Project::discover(&missing).unwrap_err();

        assert!(
            error
                .to_string()
                .contains("could not inspect project contents")
        );
    }
}
