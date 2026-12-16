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

        for entry in WalkDir::new(root).into_iter().filter_entry(should_visit) {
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
