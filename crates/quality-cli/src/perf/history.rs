//! Retained profiles, private to this worktree's Git directory.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::profile::{self, PerfRun};

const RETAINED_RUNS: usize = 50;

#[derive(Clone, Debug)]
pub struct StoredRun {
    pub id: String,
    pub run: PerfRun,
}

/// `quality/perf` under the worktree's own Git directory, so worktrees never mix profiles.
fn directory(root: &Path) -> Result<Option<PathBuf>> {
    let output = crate::git::command(root)
        .args(["rev-parse", "--git-path", "quality/perf"])
        .output()
        .context("could not inspect the Git directory for performance history")?;
    if !output.status.success() {
        return Ok(None);
    }
    let raw = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if raw.is_empty() {
        return Ok(None);
    }
    let path = PathBuf::from(raw);
    Ok(Some(if path.is_absolute() {
        path
    } else {
        root.join(path)
    }))
}

/// Retains `run` and returns its ID, or `None` outside a Git repository.
pub fn retain(root: &Path, run: &PerfRun) -> Result<Option<String>> {
    anyhow::ensure!(
        run.tasks.len() <= profile::MAX_TASKS,
        "profile has more than {} tasks",
        profile::MAX_TASKS
    );
    let Some(directory) = directory(root)? else {
        return Ok(None);
    };
    fs::create_dir_all(&directory)
        .with_context(|| format!("could not create {}", directory.display()))?;
    let id = write(&directory, run)?;
    prune(&directory)?;
    Ok(Some(id))
}

/// Publishes the complete profile under a name no concurrent run has taken.
fn write(directory: &Path, run: &PerfRun) -> Result<String> {
    let mut temporary = tempfile::NamedTempFile::new_in(directory).with_context(|| {
        format!(
            "could not create a temporary profile in {}",
            directory.display()
        )
    })?;
    temporary
        .write_all(&serde_json::to_vec_pretty(run)?)
        .context("could not write the temporary profile")?;
    temporary
        .as_file()
        .sync_all()
        .context("could not sync the temporary profile")?;
    for suffix in 0..=9999_u16 {
        let id = if suffix == 0 {
            format!("run-{}", run.started_at_unix_ms)
        } else {
            format!("run-{}-{suffix:04}", run.started_at_unix_ms)
        };
        let candidate = directory.join(format!("{id}.json"));
        match temporary.persist_noclobber(&candidate) {
            Ok(_) => return Ok(id),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                temporary = error.file;
            }
            Err(error) => {
                return Err(error.error)
                    .with_context(|| format!("could not retain {}", candidate.display()));
            }
        }
    }
    anyhow::bail!("could not allocate a unique performance profile name")
}

/// The order of a retained file, or `None` for any other file name.
fn order(name: &str) -> Option<(u64, u16)> {
    let id = name.strip_prefix("run-")?.strip_suffix(".json")?;
    let (timestamp, suffix) = match id.split_once('-') {
        Some((timestamp, suffix)) if suffix.len() == 4 => (timestamp, suffix.parse().ok()?),
        Some(_) => return None,
        None => (id, 0),
    };
    // `parse` would also accept a sign.
    if !timestamp.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((timestamp.parse().ok()?, suffix))
}

fn files(directory: &Path) -> Result<Vec<((u64, u16), PathBuf)>> {
    if !directory.is_dir() {
        return Ok(Vec::new());
    }
    let mut files: Vec<_> = fs::read_dir(directory)
        .with_context(|| format!("could not read {}", directory.display()))?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            if !entry.file_type().ok()?.is_file() {
                return None;
            }
            let order = order(entry.file_name().to_str()?)?;
            Some((order, entry.path()))
        })
        .collect();
    files.sort_by(|left, right| right.cmp(left));
    Ok(files)
}

fn prune(directory: &Path) -> Result<()> {
    for (_, path) in files(directory)?.into_iter().skip(RETAINED_RUNS) {
        match fs::remove_file(&path) {
            Ok(()) => {}
            // A concurrent run already pruned it.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("could not prune {}", path.display()));
            }
        }
    }
    Ok(())
}

/// Retained profiles, newest first.
pub fn read(root: &Path) -> Result<Vec<StoredRun>> {
    match directory(root)? {
        Some(directory) => read_in(&directory),
        None => Ok(Vec::new()),
    }
}

fn read_in(directory: &Path) -> Result<Vec<StoredRun>> {
    let mut runs = Vec::new();
    for (_, path) in files(directory)?.into_iter().take(RETAINED_RUNS) {
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("could not read {}", path.display()));
            }
        };
        let run: PerfRun = serde_json::from_str(&text)
            .with_context(|| format!("invalid performance profile in {}", path.display()))?;
        anyhow::ensure!(
            run.schema_version == profile::SCHEMA_VERSION,
            "unsupported performance profile schema {} in {}; expected {}",
            run.schema_version,
            path.display(),
            profile::SCHEMA_VERSION
        );
        let id = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default()
            .to_owned();
        runs.push(StoredRun { id, run });
    }
    Ok(runs)
}

/// Selects `latest`, `previous`, or a run by ID, with or without `run-` and `.json`.
/// A selector is never resolved as a path.
pub fn select<'a>(runs: &'a [StoredRun], selector: &str) -> Result<&'a StoredRun> {
    match selector {
        "latest" => runs
            .first()
            .context("no retained performance profiles found; run `quality perf check`"),
        "previous" => runs
            .get(1)
            .context("no previous retained performance profile found"),
        value => {
            let bare = value.strip_suffix(".json").unwrap_or(value);
            let id = if bare.starts_with("run-") {
                bare.to_owned()
            } else {
                format!("run-{bare}")
            };
            runs.iter()
                .find(|run| run.id == id)
                .with_context(|| format!("retained performance profile `{value}` was not found"))
        }
    }
}

/// The newest profile retained before `head` that selected the same work.
pub fn previous<'a>(runs: &'a [StoredRun], head: &StoredRun) -> Result<&'a StoredRun> {
    runs.iter()
        .skip_while(|run| run.id != head.id)
        .skip(1)
        .find(|run| profile::comparable(&run.run, &head.run))
        .with_context(|| {
            format!(
                "no profile retained before `{}` selected the same tasks; pass an explicit base",
                head.id
            )
        })
}

/// The newest retained profile that selected the same work as `run`.
pub fn latest_matching<'a>(runs: &'a [StoredRun], run: &PerfRun) -> Option<&'a StoredRun> {
    runs.iter()
        .find(|stored| profile::comparable(&stored.run, run))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(started_at_unix_ms: u64) -> PerfRun {
        serde_json::from_value(serde_json::json!({
            "schema_version": profile::SCHEMA_VERSION,
            "quality_version": "0.0.0",
            "started_at_unix_ms": started_at_unix_ms,
            "duration_ms": 1,
            "execution_ms": 1,
            "status": "passed",
            "scope": {"mode": "full", "quick": false, "strict": false, "jobs": 1, "cache": true},
            "cache": {"enabled": true, "hits": 0, "executed": 0},
            "phases": [],
            "tasks": [],
            "critical_path": {"duration_ms": 0, "tasks": []},
            "repeated": []
        }))
        .unwrap()
    }

    #[test]
    fn concurrent_writes_keep_every_profile_and_pruning_bounds_the_directory() {
        let directory = tempfile::tempdir().unwrap();
        let ids = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| write(directory.path(), &run(7)).unwrap()))
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect::<std::collections::BTreeSet<_>>()
        });
        assert_eq!(ids.len(), 8);
        assert!(ids.contains("run-7") && ids.contains("run-7-0007"));
        for timestamp in 10..(10 + RETAINED_RUNS as u64) {
            write(directory.path(), &run(timestamp)).unwrap();
        }
        fs::write(directory.path().join("notes.json"), "{}").unwrap();
        prune(directory.path()).unwrap();
        let runs = read_in(directory.path()).unwrap();
        assert_eq!(runs.len(), RETAINED_RUNS);
        assert_eq!(runs[0].id, format!("run-{}", 9 + RETAINED_RUNS));
        assert!(directory.path().join("notes.json").exists());
    }

    #[test]
    fn selectors_never_resolve_paths() {
        let runs = vec![
            StoredRun {
                id: "run-2".to_owned(),
                run: run(2),
            },
            StoredRun {
                id: "run-1".to_owned(),
                run: run(1),
            },
        ];
        assert_eq!(select(&runs, "latest").unwrap().id, "run-2");
        assert_eq!(select(&runs, "previous").unwrap().id, "run-1");
        for selector in ["1", "run-1", "1.json", "run-1.json"] {
            assert_eq!(select(&runs, selector).unwrap().id, "run-1");
        }
        for selector in ["../run-1.json", "./run-1", "/run-1"] {
            assert!(select(&runs, selector).is_err());
        }
        assert_eq!(previous(&runs, &runs[0]).unwrap().id, "run-1");
        assert!(previous(&runs, &runs[1]).is_err());
    }
}
