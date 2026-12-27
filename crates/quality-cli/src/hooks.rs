use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::Config;

const MARKER: &str = "# Managed by quality. Do not edit.";

/// The variable a managed launcher sets to the event that Git runs.
pub const HOOK_VARIABLE: &str = "QUALITY_HOOK";

/// Whether Git runs `quality hooks run <event>` through a managed launcher. A launcher
/// sets [`HOOK_VARIABLE`] to its event. Launchers that Quality 4.1 and earlier
/// installed do not, so without the variable any process that Git starts counts,
/// which Git marks with `GIT_EXEC_PATH`.
pub fn launched_by_git(event: &str) -> bool {
    match std::env::var_os(HOOK_VARIABLE) {
        Some(launched) => launched == event,
        None => std::env::var_os("GIT_EXEC_PATH").is_some(),
    }
}

// Git only invokes its native events. Quality dispatches pre-pull itself.
fn native_events(config: &Config) -> impl Iterator<Item = &String> {
    config.hooks.keys().filter(|event| *event != "pre-pull")
}

pub fn install(root: &Path, config: &Config) -> Result<()> {
    if config.hooks.is_empty() {
        anyhow::bail!("quality.yml does not configure any hooks");
    }
    if config.hooks.contains_key("pre-pull") {
        println!("Run the pre-pull gate with `quality pull`.");
    }
    if native_events(config).next().is_none() {
        return Ok(());
    }
    if let Some(path) = configured_hooks_path(root)? {
        anyhow::bail!(
            "Git core.hooksPath is set to `{path}`; {}",
            hooks_path_advice(root, &path)
        );
    }
    let directory = hooks_directory(root)?;
    fs::create_dir_all(&directory)
        .with_context(|| format!("could not create {}", directory.display()))?;
    for event in native_events(config) {
        let path = directory.join(event);
        if path.exists() && !is_managed(&path)? {
            anyhow::bail!(
                "{} already exists and is not managed by quality; installation stopped",
                path.display()
            );
        }
    }
    let mut installed: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::new();
    for event in native_events(config) {
        let path = directory.join(event);
        let previous = path.exists().then(|| fs::read(&path)).transpose()?;
        if let Err(error) = write_launcher(&path, event) {
            for (installed_path, previous) in installed.into_iter().rev() {
                match previous {
                    Some(contents) => {
                        let _ = crate::atomic::write_executable(&installed_path, &contents);
                    }
                    None => {
                        let _ = fs::remove_file(&installed_path);
                    }
                }
            }
            return Err(error).with_context(|| {
                format!(
                    "hook installation rolled back after {} failed",
                    path.display()
                )
            });
        }
        installed.push((path, previous));
        println!("Installed {event}");
    }
    Ok(())
}

pub fn status(root: &Path, config: &Config) -> Result<()> {
    if config.hooks.is_empty() {
        println!("No hooks are configured in quality.yml.");
        return Ok(());
    }
    let term = crate::term::terminal();
    if config.hooks.contains_key("pre-pull") {
        if term.rich {
            println!(
                "  {} pre-pull {}",
                term.mark(crate::term::Mark::Skip),
                term.style
                    .dim("(runs with `quality pull`; no launcher needed)")
            );
        } else {
            println!("  pre-pull (run with `quality pull`)");
        }
    }
    if native_events(config).next().is_none() {
        return Ok(());
    }
    if let Some(path) = configured_hooks_path(root)? {
        anyhow::bail!(
            "Git core.hooksPath is set to `{path}`, so quality's managed launchers are not active; {}",
            hooks_path_advice(root, &path)
        );
    }
    let directory = hooks_directory(root)?;
    let mut missing = Vec::new();
    for event in native_events(config) {
        let path = directory.join(event);
        if !path.exists() || !is_managed(&path)? {
            println!(
                "  {} {event} (not installed)",
                term.mark(crate::term::Mark::Fail)
            );
            missing.push(event);
        } else if !is_executable(&path) {
            println!(
                "  {} {event} (not executable; run `quality hooks install`)",
                term.mark(crate::term::Mark::Fail)
            );
            missing.push(event);
        } else {
            println!("  {} {event}", term.mark(crate::term::Mark::Pass));
        }
    }
    if !missing.is_empty() {
        anyhow::bail!(
            "{} inactive",
            if missing.len() == 1 {
                "1 configured hook is".to_owned()
            } else {
                format!("{} configured hooks are", missing.len())
            }
        );
    }
    Ok(())
}

/// The configured Git hooks that Git would not run through a managed launcher,
/// or `None` when this is not a Git repository or there is nothing to check.
pub fn inactive(root: &Path, config: &Config) -> Option<Vec<String>> {
    native_events(config).next()?;
    let all = || native_events(config).cloned().collect();
    // Git ignores the hooks directory when another manager set core.hooksPath.
    if configured_hooks_path(root).ok()?.is_some() {
        return Some(all());
    }
    let directory = hooks_directory(root).ok()?;
    Some(
        native_events(config)
            .filter(|event| {
                let path = directory.join(event);
                !(path.exists() && is_managed(&path).unwrap_or(false) && is_executable(&path))
            })
            .cloned()
            .collect(),
    )
}

pub fn uninstall(root: &Path, config: &Config) -> Result<()> {
    if native_events(config).next().is_none() {
        return Ok(());
    }
    let directory = hooks_directory(root)?;
    for event in native_events(config) {
        let path = directory.join(event);
        if path.exists() && is_managed(&path)? {
            fs::remove_file(&path)
                .with_context(|| format!("could not remove {}", path.display()))?;
            println!("Removed {event}");
        }
    }
    Ok(())
}

/// What to do about another hook manager's `core.hooksPath`. A removed Husky, for
/// example, leaves a path to a folder that no longer exists, and Git then runs no hooks.
fn hooks_path_advice(root: &Path, path: &str) -> String {
    let unset = "git config --unset core.hooksPath";
    if root.join(path).is_dir() {
        format!("remove the existing hook manager, then run `{unset}` and `quality hooks install`")
    } else {
        format!(
            "that folder does not exist, so Git runs no hooks; run `{unset}`, then `quality hooks install`"
        )
    }
}

fn configured_hooks_path(root: &Path) -> Result<Option<String>> {
    let output = crate::git::command(root)
        .args(["config", "--get", "core.hooksPath"])
        .output()
        .context("could not inspect Git hook configuration")?;
    if output.status.success() {
        return Ok(Some(
            String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        ));
    }
    Ok(None)
}

fn hooks_directory(root: &Path) -> Result<PathBuf> {
    let output = crate::git::command(root)
        .args(["rev-parse", "--git-path", "hooks"])
        .output()
        .context("could not locate the Git hooks directory")?;
    if !output.status.success() {
        anyhow::bail!("{} is not a Git repository", root.display());
    }
    let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    Ok(if path.is_absolute() {
        path
    } else {
        root.join(path)
    })
}

fn is_managed(path: &Path) -> Result<bool> {
    let text =
        fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))?;
    Ok(text.lines().any(|line| line == MARKER))
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        which::which(path).is_ok()
    }
    #[cfg(not(unix))]
    path.is_file()
}

/// A project that installs the npm package has `quality` only in node_modules/.bin, which Git does
/// not search. That version also wins over one on PATH, because the project chose it. It needs
/// Node.js, which some Git apps do not find. `pwd` gives a path without a colon on Windows.
fn write_launcher(path: &Path, event: &str) -> Result<()> {
    let script = format!(
        r#"#!/bin/sh
{MARKER}
export {HOOK_VARIABLE}={event}
root="$(git rev-parse --show-toplevel)"
bin="$(cd "$root/node_modules/.bin" 2>/dev/null && pwd)"
if [ -x "$bin/quality" ] && command -v node >/dev/null 2>&1; then
  PATH="$bin:$PATH"
  export PATH
fi
exec quality --root "$root" hooks run {event} "$@"
"#
    );
    crate::atomic::write_executable(path, script.as_bytes())
        .with_context(|| format!("could not write {}", path.display()))
}

/// Respect an alternate index selected by Git when committing a subset of files.
fn hook_git(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = std::process::Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

pub fn index_snapshot(root: &Path) -> Option<Vec<u8>> {
    hook_git(root, &["ls-files", "--stage", "-z"])
}

pub fn check_recovery(root: &Path, before: &[u8]) {
    if index_snapshot(root).as_deref() != Some(before) {
        eprintln!(
            "quality: staged files differ from the original index or cannot be verified. Inspect `git diff --cached` before retrying."
        );
    }
    if let Some(index) = hook_git(root, &["rev-parse", "--git-path", "index"]) {
        let lock = root.join(format!(
            "{}.lock",
            String::from_utf8_lossy(&index).trim_end()
        ));
        if lock.exists() {
            eprintln!(
                "quality: index lock {}. Wait for active Git operations before retrying.",
                lock.display()
            );
        }
    }
    if let Some(stashes) = hook_git(root, &["stash", "list", "--format=%H %s"]) {
        if let Some((id, _)) = String::from_utf8_lossy(&stashes)
            .lines()
            .filter(|l| l.contains("lint-staged automatic backup"))
            .find_map(|l| l.split_once(' '))
        {
            eprintln!(
                "quality: inspect candidate `git stash show -p {id}`. Only for a matching backup, restore in a clean checkout with `git stash apply --index {id}`."
            );
        }
    }
}
