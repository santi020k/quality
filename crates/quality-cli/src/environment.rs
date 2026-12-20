//! Advisory checks. Never source a project's build scripts or accept licenses.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{config::Config, git, project::Project};

fn line(command: &mut Command) -> Option<String> {
    let output = command.output().ok()?;
    output.status.success().then_some(())?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()
        .map(str::to_owned)
}

pub fn worktrees(root: &Path) -> Vec<String> {
    let Ok(out) = git::command(root)
        .args(["worktree", "list", "--porcelain", "-z"])
        .output()
    else {
        return vec![];
    };
    String::from_utf8_lossy(&out.stdout).split('\0').filter_map(|row| {
        let path=Path::new(row.strip_prefix("worktree ")?).strip_prefix(root).ok()?;
        (!path.as_os_str().is_empty()).then(|| format!("Nested worktree {} may be scanned by external tools. Use a separate checkout for full checks.", path.display()))
    }).collect()
}

fn platforms(project: &Project) -> BTreeSet<String> {
    let pattern = regex::Regex::new(r"(?s)\bcompileSdk(?:Version)?\s*(?:=\s*|\{\s*version\s*=\s*release\(|\()?(\d+)(?:\)\s*\{\s*minorApiLevel\s*=\s*(\d+))?").expect("valid Android platform expression");
    project
        .paths_named("build.gradle.kts")
        .chain(project.paths_named("build.gradle"))
        .filter_map(|p| {
            let text = std::fs::read_to_string(project.root.join(p)).ok()?;
            let m = pattern.captures(&text)?;
            Some(format!(
                "android-{}{}",
                &m[1],
                m.get(2)
                    .map(|v| format!(".{}", v.as_str()))
                    .unwrap_or_default()
            ))
        })
        .collect()
}

/// Some language adapters build their Rust fixtures in a temporary directory.
/// Their CI still requires Cargo even though the repository has no manifest.
fn cargo_in_ci(project: &Project) -> bool {
    let cargo = regex::Regex::new(
        r"(?m)^\s*(?:-\s+)?(?:run:\s*)?cargo\s+(?:\+\S+\s+)?(?:clippy|fmt|check|build|test)\b",
    )
    .expect("valid Cargo command expression");
    project
        .relative_paths()
        .filter(|p| {
            p.starts_with(".github/workflows")
                && matches!(p.extension().and_then(|e| e.to_str()), Some("yml" | "yaml"))
        })
        .any(|path| {
            let file = project.root.join(path);
            file.symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() <= 1024 * 1024)
                && std::fs::read_to_string(file).is_ok_and(|text| cargo.is_match(&text))
        })
}

pub fn inspect(project: &Project, config: &Config) -> Vec<String> {
    let root = &project.root;
    let mut notes = worktrees(root);
    let android = platforms(project);
    let rust = project.has_file("Cargo.toml")
        || project.has_file("rust-toolchain.toml")
        || project.has_file("rust-toolchain")
        || config
            .tasks
            .values()
            .any(|task| task.command.ends_with("cargo"))
        || cargo_in_ci(project);
    let apple = project.has_directory_extension("xcodeproj")
        || project.has_directory_extension("xcworkspace")
        || project.has_file("Package.swift");
    let values = |name: &str| std::env::var_os(name).map(PathBuf::from);
    if rust {
        let version = line(
            Command::new("rustc")
                .arg("--version")
                .env("RUSTUP_AUTO_INSTALL", "0")
                .current_dir(root),
        );
        notes.push(format!(
            "Rust: {} (RUSTUP_TOOLCHAIN={})",
            version
                .as_deref()
                .unwrap_or("rustc unavailable for this checkout"),
            std::env::var("RUSTUP_TOOLCHAIN").unwrap_or_else(|_| "automatic".into())
        ));
    }
    if apple {
        let developer = values("DEVELOPER_DIR")
            .or_else(|| line(Command::new("xcode-select").arg("-p")).map(PathBuf::from))
            .unwrap_or_default();
        let ready = developer.join("usr/bin/xcodebuild").is_file()
            || developer
                .join("Contents/Developer/usr/bin/xcodebuild")
                .is_file();
        notes.push(format!(
            "Xcode: {} ({})",
            developer.display(),
            if ready {
                "full installation"
            } else {
                "set DEVELOPER_DIR to a full Xcode installation"
            }
        ));
    }
    if !android.is_empty() || project.has_file("AndroidManifest.xml") {
        let sdk = values("ANDROID_HOME")
            .or_else(|| values("ANDROID_SDK_ROOT"))
            .unwrap_or_else(|| root.join("missing-android-sdk"));
        let jdk = values("JAVA_HOME").or_else(|| {
            which::which("javac")
                .ok()?
                .canonicalize()
                .ok()?
                .parent()?
                .parent()
                .map(Path::to_owned)
        });
        let version = jdk
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p.join("release")).ok())
            .and_then(|v| {
                v.lines()
                    .find_map(|l| l.strip_prefix("JAVA_VERSION=").map(str::to_owned))
            });
        notes.push(format!(
            "JDK: {} ({})",
            jdk.as_deref()
                .unwrap_or(Path::new("set JAVA_HOME"))
                .display(),
            version.as_deref().unwrap_or("version unavailable")
        ));
        let license = sdk
            .join("licenses/android-sdk-license")
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() > 0);
        notes.push(format!(
            "Android SDK: {} ({})",
            sdk.display(),
            if license {
                "license file present"
            } else {
                "license file missing, review with sdkmanager --licenses"
            }
        ));
        for platform in android {
            let ready = sdk
                .join("platforms")
                .join(&platform)
                .join("android.jar")
                .is_file();
            notes.push(format!(
                "SDK platform {platform}: {}",
                if ready {
                    "installed"
                } else {
                    "missing, install with sdkmanager"
                }
            ));
        }
    }
    for (id, task) in &config.tasks {
        for (name, value) in &task.env {
            if matches!(
                name.as_str(),
                "DEVELOPER_DIR"
                    | "JAVA_HOME"
                    | "ANDROID_HOME"
                    | "ANDROID_SDK_ROOT"
                    | "RUSTUP_TOOLCHAIN"
                    | "CARGO_BUILD_JOBS"
                    | "TURBO_CONCURRENCY"
                    | "VITEST_MAX_WORKERS"
            ) {
                notes.push(format!("Task {id} overrides {name}={value}"));
            }
        }
    }
    notes
}
