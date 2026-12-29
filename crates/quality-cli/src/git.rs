//! Running Git for an explicit project root.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use anyhow::{Context, Result, ensure};

/// The variables with which Git tells a hook where its repository is. In a linked worktree,
/// Git sets `GIT_DIR`, and `GIT_INDEX_FILE` for `pre-commit`. A process that inherits them
/// runs every Git command against that repository, even in another directory: `git init`
/// in a test fixture then marks the repository of the hook bare.
pub const REPOSITORY_VARIABLES: [&str; 7] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_PREFIX",
];

/// Git for the repository at `root`. A hook exports the paths of the repository that runs
/// it, which must not override that root. The caller's Git configuration and credentials
/// still apply.
pub fn command(root: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(root);
    for variable in REPOSITORY_VARIABLES {
        command.env_remove(variable);
    }
    command
}

/// Git for results that must not depend on who runs it, such as cache keys and plans. It
/// also ignores configuration and pathspec modes from the environment.
pub fn isolated_command(root: &Path) -> Command {
    let mut command = command(root);
    for variable in [
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
        // Quality supplies pathspecs explicitly, including glob magic for cache inputs.
        "GIT_LITERAL_PATHSPECS",
        "GIT_GLOB_PATHSPECS",
        "GIT_NOGLOB_PATHSPECS",
        "GIT_ICASE_PATHSPECS",
    ] {
        command.env_remove(variable);
    }
    command.env("GIT_OPTIONAL_LOCKS", "0");
    command
}

pub fn output(root: &Path, args: &[&str]) -> Result<Output> {
    output_with_index(root, None, args)
}

/// Like [`output`], but reading `index` instead of the usual index when one is given. Only
/// pass an index that [`temporary_index`] verified.
pub(crate) fn output_with_index(
    root: &Path,
    index: Option<&Path>,
    args: &[&str],
) -> Result<Output> {
    let mut git = command(root);
    if let Some(index) = index {
        git.env("GIT_INDEX_FILE", index);
    }
    git.args(args)
        .output()
        .context("could not run Git; is it installed?")
}

/// An index that a hook received for a commit from a temporary index, such as `git commit -a`
/// or `git commit <paths>`.
pub(crate) struct TemporaryIndex {
    /// The value as Git gave it, for a process that runs from the top of the work tree.
    pub(crate) value: OsString,
    /// The same file, resolved from the top of the work tree.
    pub(crate) path: PathBuf,
}

/// The index that `value` names for the repository at `root`, when it is not the usual one.
/// Git resolves a relative index from the top of the work tree. Without the usual index to
/// compare with, the value may name the usual one, which must not follow a process into other
/// repositories, so it is dropped like the other repository variables.
pub(crate) fn temporary_index(root: &Path, value: Option<OsString>) -> Option<TemporaryIndex> {
    let value = value.filter(|value| !value.is_empty())?;
    let (top, usual) = usual_index(root)?;
    let path = top.join(&value);
    (!same_file(&usual, &path)).then_some(TemporaryIndex { value, path })
}

/// The index that a hook process received in `GIT_INDEX_FILE`, when it is a temporary one.
pub(crate) fn hook_temporary_index(root: &Path) -> Option<TemporaryIndex> {
    temporary_index(root, std::env::var_os("GIT_INDEX_FILE"))
}

/// The top of the work tree at `root`, and the index that Git uses there without the hook's
/// variables.
fn usual_index(root: &Path) -> Option<(PathBuf, PathBuf)> {
    let output = output(
        root,
        &["rev-parse", "--show-toplevel", "--git-path", "index"],
    )
    .ok()
    .filter(|output| output.status.success())?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines();
    let top = PathBuf::from(lines.next()?);
    // Git writes the index path relative to the directory it runs in, here `root`.
    let usual = root.join(lines.next()?);
    Some((top, usual))
}

fn same_file(left: &Path, right: &Path) -> bool {
    resolved(left) == resolved(right)
}

/// The path with its directory resolved, so that `sub/../.git/index` and `.git/index` match
/// even before Git has written the index.
fn resolved(path: &Path) -> PathBuf {
    match (path.parent().map(Path::canonicalize), path.file_name()) {
        (Some(Ok(directory)), Some(name)) => directory.join(name),
        _ => path.to_path_buf(),
    }
}

/// The full identifier of the commit that `revision` names, using one of the commands above.
pub fn resolve_revision(mut git: Command, revision: &str) -> Result<String> {
    let output = git
        .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(format!("{revision}^{{commit}}"))
        .output()
        .context("could not run Git; is it installed?")?;
    ensure!(output.status.success(), "revision does not exist");
    let value = String::from_utf8(output.stdout)
        .context("Git returned a non-UTF-8 commit identifier")?
        .trim()
        .to_owned();
    ensure!(
        matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Git returned an invalid commit identifier"
    );
    Ok(value)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn removed(command: &Command) -> BTreeSet<&str> {
        command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .filter_map(|(key, _)| key.to_str())
            .collect()
    }

    #[test]
    fn every_command_ignores_the_repository_of_a_hook() {
        let command = command(Path::new("."));
        let removed = removed(&command);
        for variable in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
            assert!(removed.contains(variable), "{variable}");
        }
        // CI can pass credentials and safe directories this way.
        assert!(!removed.contains("GIT_CONFIG_COUNT"));
    }

    #[test]
    fn an_isolated_command_also_ignores_configuration_and_pathspec_overrides() {
        let command = isolated_command(Path::new("."));
        let removed = removed(&command);
        for variable in [
            "GIT_DIR",
            "GIT_CONFIG_COUNT",
            "GIT_LITERAL_PATHSPECS",
            "GIT_GLOB_PATHSPECS",
            "GIT_NOGLOB_PATHSPECS",
            "GIT_ICASE_PATHSPECS",
        ] {
            assert!(removed.contains(variable), "{variable}");
        }
    }
}
