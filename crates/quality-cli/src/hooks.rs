use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::Config;

const MARKER: &str = "# Managed by quality. Do not edit.";

/// The variable a managed launcher sets to the event that Git runs.
pub const HOOK_VARIABLE: &str = "QUALITY_HOOK";

/// Whether Git runs `quality hooks run <event>` through a managed launcher. A launcher
/// sets [`HOOK_VARIABLE`] to its event. Git's general `GIT_EXEC_PATH` marker is not enough:
/// a launcher installed by Quality 4.1 or earlier only sets that one, so it gets guidance.
pub fn launched_by_git(event: &str) -> bool {
    match std::env::var_os(HOOK_VARIABLE) {
        Some(launched) => launched == event,
        None if std::env::var_os("GIT_EXEC_PATH").is_some() => {
            eprintln!(
                "quality: this hook launcher does not set {HOOK_VARIABLE}, which Quality 6 requires. Run `quality hooks install` to update managed launchers or set {HOOK_VARIABLE}={event} in your launcher."
            );
            false
        }
        None => false,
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
        return clean_legacy_launchers(root);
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
        let outdated = previous
            .as_deref()
            .is_some_and(|contents| contents != launcher(event).as_bytes());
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
        if outdated {
            println!("Updated {event}");
        } else {
            println!("Installed {event}");
        }
    }
    remove_legacy_launchers(&directory)?;
    Ok(())
}

/// What [`install`] would change, found without writing anything.
#[derive(Debug, Default)]
pub struct InstallPlan {
    /// Launchers to write, such as `install pre-commit` or `update pre-push`.
    pub changes: Vec<String>,
    /// Why [`install`] would stop. Nothing is written while any remain.
    pub conflicts: Vec<String>,
}

/// Previews [`install`]: the same refusals, as conflicts, and the launchers it would write.
pub fn plan_install(root: &Path, config: &Config) -> InstallPlan {
    let mut plan = InstallPlan::default();
    if config.hooks.is_empty() {
        plan.conflicts
            .push("quality.yml does not configure any hooks".to_owned());
        return plan;
    }
    if native_events(config).next().is_none() {
        return plan;
    }
    let directory = match hooks_directory(root) {
        Ok(directory) => directory,
        Err(error) => {
            plan.conflicts.push(format!("{error:#}"));
            return plan;
        }
    };
    match configured_hooks_path(root) {
        Ok(None) => {}
        Ok(Some(path)) => {
            plan.conflicts.push(format!(
                "Git core.hooksPath is set to `{path}`; {}",
                hooks_path_advice(root, &path)
            ));
            return plan;
        }
        Err(error) => {
            plan.conflicts.push(format!("{error:#}"));
            return plan;
        }
    }
    for event in native_events(config) {
        let path = directory.join(event);
        if path.is_symlink() {
            plan.conflicts.push(format!(
                "refusing to replace linked hook {}",
                path.display()
            ));
            continue;
        }
        if !path.exists() {
            plan.changes.push(format!("install {event}"));
            continue;
        }
        match is_managed(&path) {
            Ok(true) if is_current(&path, event) && is_executable(&path) => {}
            Ok(true) => plan.changes.push(format!("update {event}")),
            Ok(false) => plan.conflicts.push(format!(
                "{} already exists and is not managed by quality",
                path.display()
            )),
            Err(error) => plan.conflicts.push(format!("{error:#}")),
        }
    }
    plan
}

/// Git never runs `pre-pull`; `quality pull` dispatches it. A managed launcher with that name
/// is left over from an older install and only misleads, so it is removed. Launchers for
/// events that this checkout no longer configures stay: Git shares one hooks directory between
/// worktrees, and another branch may still configure them.
fn clean_legacy_launchers(root: &Path) -> Result<()> {
    // Another manager's core.hooksPath folder is never touched, and outside Git there is none.
    if !matches!(configured_hooks_path(root), Ok(None)) {
        return Ok(());
    }
    match hooks_directory(root) {
        Ok(directory) => remove_legacy_launchers(&directory),
        Err(_) => Ok(()),
    }
}

fn remove_legacy_launchers(directory: &Path) -> Result<()> {
    let path = directory.join("pre-pull");
    if path.is_file() && is_managed(&path)? {
        fs::remove_file(&path).with_context(|| format!("could not remove {}", path.display()))?;
        println!("Removed the unused pre-pull launcher");
    }
    Ok(())
}

pub fn json_status(root: &Path, config: &Config) -> Result<bool> {
    let mut hooks = std::collections::BTreeMap::new();
    let mut ok = true;
    if config.hooks.contains_key("pre-pull") {
        hooks.insert("pre-pull", "managed-by-pull");
    }
    if native_events(config).next().is_some() {
        let overridden = configured_hooks_path(root)?.is_some();
        let directory = hooks_directory(root)?;
        for event in native_events(config) {
            let path = directory.join(event);
            let state = if overridden {
                "overridden"
            } else if !path.exists() || !is_managed(&path)? {
                "missing"
            } else if !is_executable(&path) {
                "not-executable"
            } else if !is_current(&path, event) {
                "outdated"
            } else {
                "installed"
            };
            ok &= matches!(state, "installed" | "outdated");
            hooks.insert(event.as_str(), state);
        }
    }
    println!(
        "{}",
        serde_json::json!({"schema_version":1,"ok":ok,"hooks":hooks})
    );
    Ok(ok)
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
        } else if !is_current(&path, event) {
            // An older launcher still runs, but it starts the first `quality` on PATH, which
            // may be a release older than the project's pin.
            println!(
                "  {} {event} (installed by an older quality; run `quality hooks install` to update it)",
                term.mark(crate::term::Mark::Warn)
            );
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

/// The configured Git hooks whose managed launcher an older release wrote. Read only. `None` when
/// this is not a Git repository, nothing is configured, or another manager owns core.hooksPath.
pub fn outdated(root: &Path, config: &Config) -> Option<Vec<String>> {
    native_events(config).next()?;
    if configured_hooks_path(root).ok()?.is_some() {
        return None;
    }
    let directory = hooks_directory(root).ok()?;
    Some(
        native_events(config)
            .filter(|event| {
                let path = directory.join(event);
                path.is_file() && is_managed(&path).unwrap_or(false) && !is_current(&path, event)
            })
            .cloned()
            .collect(),
    )
}

pub fn uninstall(root: &Path, config: &Config) -> Result<()> {
    if native_events(config).next().is_none() {
        return clean_legacy_launchers(root);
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
    clean_legacy_launchers(root)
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

/// Another manager's hook may be a binary, which is simply not managed rather than unreadable.
fn is_managed(path: &Path) -> Result<bool> {
    let contents = fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
    Ok(contents
        .split(|byte| *byte == b'\n')
        .any(|line| line.strip_suffix(b"\r").unwrap_or(line) == MARKER.as_bytes()))
}

/// Whether the launcher is the one this release writes for `event`.
fn is_current(path: &Path, event: &str) -> bool {
    fs::read(path).is_ok_and(|contents| contents == launcher(event).as_bytes())
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        which::which(path).is_ok()
    }
    #[cfg(not(unix))]
    path.is_file()
}

/// The launcher picks which installed `quality` runs the hook. With a pin, `QUALITY_PIN_BINARY`
/// comes first, as in `pin_resolver`: an absolute executable that reports exactly the pin runs,
/// and anything else stops the hook without falling back, as does combining it with
/// `QUALITY_PIN_RESOLUTION=off`. Its folder is not added to `PATH`; nested commands inherit the
/// variable instead. Otherwise, in this order of candidates:
///
/// 1. The project's npm install in node_modules/.bin, which Git does not search, when Node.js is
///    available and the checkout does not commit node_modules. The project chose that version.
///    `pwd` gives a path without a colon on Windows.
/// 2. The per-user cache, `$QUALITY_HOME/versions/<pin>/quality`, as `pin_resolver` trusts it:
///    outside the checkout, not a link, and on Unix owned by the user or root and not writable
///    by every user.
/// 3. Every `quality` in an absolute `PATH` folder outside the checkout.
///
/// The pin is read as `version_pin` reads it: the whole file, without a UTF-8 BOM or surrounding
/// whitespace, as strict SemVer with core numbers within u64. Anything else stops the hook before
/// any candidate runs, since an older release might accept it.
///
/// Without `.quality-version`, the first candidate runs, as before. With a pin, each candidate
/// answers `--version`: the first that reports the pin runs, or else the first later release,
/// which may hand over to the pin itself. So a stale release earlier on `PATH`, such as 4.x for a
/// project that pins 5.0.0, no longer blocks every commit. When none qualifies, the first runs
/// anyway and reports the pin, after a note on how to recover. Nothing absolute is written into
/// the launcher, so it keeps working after an upgrade or in another copy of the repository.
const LAUNCHER: &str = r#"#!/bin/sh
@MARKER@
export @VARIABLE@=@EVENT@
root="$(git rev-parse --show-toplevel)" || exit
here="$(cd "$root" && pwd -P)" || exit
# Whether the decimal $1 fits in an unsigned 64-bit integer, compared digit by digit.
fits_u64() {
  [ "${#1}" -le 20 ] || return 1
  [ "${#1}" -eq 20 ] || return 0
  n="$1" m=18446744073709551615
  while [ -n "$n" ]; do
    a="${n%"${n#?}"}" b="${m%"${m#?}"}"
    [ "$a" = "$b" ] || { [ "$a" -lt "$b" ]; return; }
    n="${n#?}" m="${m#?}"
  done
}
# Checks the dot-separated identifiers $1. Mode $2 is 0 for build metadata, 1 for a
# prerelease, where numbers have no leading zero, and 2 for the core, all numbers within u64.
identifiers() {
  rest="$1."
  while [ -n "$rest" ]; do
    part="${rest%%.*}" rest="${rest#*.}"
    case "$part" in
      '') return 1 ;;
      *[!0-9]*) [ "$2" != 2 ] || return 1 ;;
      0?*) [ "$2" = 0 ] || return 1 ;;
      *) [ "$2" != 2 ] || fits_u64 "$part" || return 1 ;;
    esac
  done
}
# Whether $1 is a SemVer version that Quality itself accepts as a pin.
is_semver() {
  case "$1" in ''|*[!0-9A-Za-z.+-]*|*+*+*) return 1 ;; esac
  head="${1%%+*}"
  [ "$head" = "$1" ] || identifiers "${1#*+}" 0 || return 1
  core="${head%%-*}"
  [ "$core" = "$head" ] || identifiers "${head#*-}" 1 || return 1
  case "$core" in *.*.*.*) return 1 ;; *.*.*) ;; *) return 1 ;; esac
  identifiers "$core" 2
}

# Read the whole file and drop one UTF-8 BOM and surrounding whitespace.
read_pin() {
  LC_ALL=C
  text=
  while IFS= read -r line || [ -n "$line" ]; do
    text="$text$line
"
  done < "$root/.quality-version"
  case "$text" in
    *[!0-9A-Za-z.+[:space:]-]*)
      text="${text#"$(printf '\357\273\277')"}"
      spaces="$(printf '\302\205:\302\240:\341\232\200:\342\200\200:\342\200\201:\342\200\202:\342\200\203:\342\200\204:\342\200\205:\342\200\206:\342\200\207:\342\200\210:\342\200\211:\342\200\212:\342\200\250:\342\200\251:\342\200\257:\342\201\237:\343\200\200')"
      set -f
      IFS=:
      set -- $spaces
      ;;
  esac
  while :; do
    previous="$text"
    case "$text" in [[:space:]]*) text="${text#?}" ;; esac
    case "$text" in *[[:space:]]) text="${text%?}" ;; esac
    for space do
      text="${text#"$space"}"
      text="${text%"$space"}"
    done
    [ "$text" != "$previous" ] || break
  done
  printf '%s' "$text"
}

pin=
if [ -f "$root/.quality-version" ]; then
  pin="$(read_pin)" || exit 2
  # Reject a malformed pin before any candidate runs: an older release might accept it.
  if ! is_semver "$pin"; then
    printf '%s\n' "quality: .quality-version does not hold a valid version. Use MAJOR.MINOR.PATCH without a v prefix or leading zeros (for example, 5.0.0 or 5.0.0-rc.1), then retry." >&2
    exit 2
  fi
fi

# Splits MAJOR.MINOR.PATCH into major, minor and patch, or fails.
version_parts() {
  case "$1" in ''|*[!0-9A-Za-z.+-]*) return 1 ;; esac
  numbers="${1%%[-+]*}"
  case "$numbers" in *.*.*.*) return 1 ;; *.*.*) ;; *) return 1 ;; esac
  major="${numbers%%.*}"
  minor="${numbers#*.}"
  patch="${minor#*.}"
  minor="${minor%%.*}"
  for number in "$major" "$minor" "$patch"; do
    case "$number" in ''|*[!0-9]*|??????????*) return 1 ;; esac
  done
}

# Whether the release $1 comes after the pin $2. A prerelease is never later.
is_later() {
  case "${1%%+*}" in *-*) return 1 ;; esac
  version_parts "$1" || return 1
  set -- "$major" "$minor" "$patch" "$2"
  version_parts "$4" || return 1
  [ "$1" -eq "$major" ] || { [ "$1" -gt "$major" ]; return; }
  [ "$2" -eq "$minor" ] || { [ "$2" -gt "$minor" ]; return; }
  [ "$3" -eq "$patch" ] || { [ "$3" -gt "$patch" ]; return; }
  case "${4%%+*}" in *-*) return 0 ;; esac
  return 1
}

first= exact= newer= reported=
consider() {
  [ -z "$exact" ] || return 0
  if [ -z "$pin" ]; then
    exact="$1"
    return 0
  fi
  version="$("$1" --version 2>/dev/null </dev/null)"
  version="${version#quality }"
  if [ -z "$first" ]; then
    first="$1"
    reported="$version"
  fi
  if [ "$version" = "$pin" ]; then
    exact="$1"
  elif [ -z "$newer" ] && is_later "$version" "$pin"; then
    newer="$1"
  fi
}

explicit="${QUALITY_PIN_BINARY-}"
if [ -n "$pin" ] && [ -n "$explicit" ]; then
  refuse() {
    printf '%s\n' "quality: $1" >&2
    exit 2
  }
  [ "${QUALITY_PIN_RESOLUTION-auto}" != off ] || refuse "QUALITY_PIN_BINARY is set, but QUALITY_PIN_RESOLUTION=off turns resolution off; unset one of them."
  case "$explicit" in
    /*) ;;
    [A-Za-z]:[\\/]*) command -v cygpath >/dev/null 2>&1 || refuse "QUALITY_PIN_BINARY must be an absolute path, not \`$explicit\`." ;;
    *) refuse "QUALITY_PIN_BINARY must be an absolute path, not \`$explicit\`." ;;
  esac
  [ -f "$explicit" ] && [ -x "$explicit" ] || refuse "QUALITY_PIN_BINARY names $explicit, which is not an executable file."
  version="$("$explicit" --version 2>/dev/null </dev/null)"
  version="${version#quality }"
  [ "$version" = "$pin" ] || refuse "QUALITY_PIN_BINARY names $explicit, which reports ${version:-no version}, not the pinned quality $pin."
  exec "$explicit" --root "$root" hooks run @EVENT@ "$@"
fi

bin="$(cd "$root/node_modules/.bin" 2>/dev/null && pwd)"
if [ "${QUALITY_PIN_RESOLUTION-auto}" = auto ] && [ -n "$bin" ] && [ -x "$bin/quality" ] && command -v node >/dev/null 2>&1; then
  tracked="$(git -C "$root" ls-files -- node_modules 2>/dev/null)" && [ -z "$tracked" ] && consider "$bin/quality"
fi

if [ -n "$pin" ] && [ "${QUALITY_PIN_RESOLUTION-auto}" != off ]; then
  windows=
  command -v cygpath >/dev/null 2>&1 && windows=1
  home="${QUALITY_HOME-}"
  if [ -z "$home" ]; then
    if [ -n "$windows" ]; then
      home="${LOCALAPPDATA:+$LOCALAPPDATA/quality}"
    else
      case "${XDG_DATA_HOME-}" in
        /*) home="$XDG_DATA_HOME/quality" ;;
        *) case "${HOME-}" in /*) home="$HOME/.local/share/quality" ;; esac ;;
      esac
    fi
  fi
  [ -z "$home" ] || [ -z "$windows" ] || home="$(cygpath -u "$home")"
  folder=
  case "$home" in /*) folder="$(cd "$home/versions/$pin" 2>/dev/null && pwd -P)" ;; esac
  for name in quality quality.exe; do
    cached="$folder/$name"
    [ -n "$folder" ] && [ -f "$cached" ] && [ -x "$cached" ] && [ ! -h "$cached" ] || continue
    case "$folder/" in "$here"/*) break ;; esac
    if [ -z "$windows" ]; then
      uid="$(id -u)" || break
      shared="$(find "$folder" "$cached" -prune \( -perm -0002 -o ! -user "$uid" ! -user 0 \) 2>/dev/null)" || break
      [ -z "$shared" ] || break
    fi
    consider "$cached"
    break
  done
fi

set -f
saved="$IFS"
IFS=:
for dir in $PATH; do
  IFS="$saved"
  [ -z "$exact" ] || break
  case "$dir" in /*) ;; *) continue ;; esac
  for name in quality quality.exe; do
    [ -f "$dir/$name" ] && [ -x "$dir/$name" ] || continue
    real="$(cd "$dir" 2>/dev/null && pwd -P)" || break
    case "$real/" in "$here"/*) ;; *) consider "$dir/$name" ;; esac
    break
  done
done
IFS="$saved"
set +f

chosen="${exact:-${newer:-$first}}"
if [ -z "$chosen" ]; then
  printf '%s\n' "quality: no installed quality was found to run the @EVENT@ hook. Install quality${pin:+ $pin} on PATH, then retry." >&2
  exit 127
fi
if [ -z "$exact$newer" ]; then
  printf '%s\n' "quality: .quality-version pins quality $pin, but no installed quality reports it or a later release; $first reports ${reported:-no version}. Install quality $pin on PATH or in \$QUALITY_HOME/versions/$pin, then retry." >&2
fi
# Resolve nested quality commands (such as commit check) to the same release.
PATH="${chosen%/*}:$PATH"
export PATH
exec "$chosen" --root "$root" hooks run @EVENT@ "$@"
"#;

fn launcher(event: &str) -> String {
    LAUNCHER
        .replace("@MARKER@", MARKER)
        .replace("@VARIABLE@", HOOK_VARIABLE)
        .replace("@EVENT@", event)
}

fn write_launcher(path: &Path, event: &str) -> Result<()> {
    crate::atomic::write_executable(path, launcher(event).as_bytes())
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
    if let Some(stashes) = hook_git(root, &["stash", "list", "--format=%H %s"])
        && let Some((id, _)) = String::from_utf8_lossy(&stashes)
            .lines()
            .filter(|l| l.contains("lint-staged automatic backup"))
            .find_map(|l| l.split_once(' '))
    {
        eprintln!(
            "quality: inspect candidate `git stash show -p {id}`. Only for a matching backup, restore in a clean checkout with `git stash apply --index {id}`."
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launcher_fills_every_placeholder_and_names_its_event() {
        let script = launcher("commit-msg");
        for placeholder in ["@MARKER@", "@VARIABLE@", "@EVENT@"] {
            assert!(!script.contains(placeholder), "{script}");
        }
        assert!(script.starts_with(&format!("#!/bin/sh\n{MARKER}\n")));
        assert!(script.contains("export QUALITY_HOOK=commit-msg\n"));
        assert!(script.ends_with("hooks run commit-msg \"$@\"\n"));
    }

    #[cfg(unix)]
    #[test]
    fn the_launcher_is_valid_posix_shell() {
        let checked = std::process::Command::new("sh")
            .args(["-n", "-c", &launcher("pre-commit")])
            .output()
            .unwrap();
        assert!(checked.status.success(), "{checked:?}");
    }

    #[test]
    fn a_hook_that_is_not_text_is_not_managed() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("pre-commit");
        fs::write(&path, [0xff, 0xfe, b'\n']).unwrap();
        assert!(!is_managed(&path).unwrap());
        fs::write(&path, format!("#!/bin/sh\r\n{MARKER}\r\n")).unwrap();
        assert!(is_managed(&path).unwrap());
    }
}
