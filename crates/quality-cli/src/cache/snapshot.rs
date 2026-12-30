//! One read of the working tree shared by every key a run plans, and the
//! read-only `quality snapshot` command that profiles the same tree.
//!
//! Planning lists the whole tree once, lists each distinct set of inputs once
//! with Git's own pathspecs, inspects each file once and hashes every regular
//! file in one batch. Each key is then assembled exactly as
//! [`TaskCache::key`] would assemble it, so a planned key always equals the
//! fresh key that execution checks before and after running.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use anyhow::{Context, Result, ensure};
use serde::Serialize;

use super::{Input, TaskCache, WHOLE_TREE, hash_name, regular_paths};
use crate::tools::Invocation;

type Inputs = Rc<[(Input, String)]>;
/// A result that several tasks share. Each one reports the failure itself.
type Shared<T> = std::result::Result<T, String>;

fn shared<T>(result: Result<T>) -> Shared<T> {
    result.map_err(|error| format!("{error:#}"))
}

impl TaskCache {
    /// Keys for every cacheable invocation whose dependencies all have keys.
    /// An invocation without inputs, or with a dependency that is missing from
    /// `invocations`, cyclic or not keyed, is absent and never reused.
    pub(crate) fn planning_keys(
        &self,
        invocations: &[Invocation],
    ) -> BTreeMap<String, Result<String>> {
        if !invocations.iter().any(|item| item.cache.is_some()) {
            return BTreeMap::new();
        }
        let started = Instant::now();
        let order = settled_order(invocations);
        let mut listings: BTreeMap<&[String], Shared<BTreeSet<String>>> = BTreeMap::new();
        let mut whole: Option<Shared<BTreeSet<String>>> = None;
        let mut inspected: BTreeMap<String, Shared<Input>> = BTreeMap::new();
        let mut scopes = BTreeMap::new();
        let mut selections: BTreeMap<&str, Result<(PathBuf, Inputs)>> = BTreeMap::new();
        for &invocation in &order {
            let viable = invocation.depends_on.iter().all(|dependency| {
                selections
                    .get(dependency.as_str())
                    .is_some_and(Result::is_ok)
            });
            if invocation.cache.is_none() || !viable {
                continue;
            }
            let selection = (|| -> Result<_> {
                let (spec, workspace) = self.scope(invocation)?;
                if let Some(inputs) = scopes.get(&(workspace.clone(), spec)) {
                    return Ok((workspace, Rc::clone(inputs)));
                }
                let whole = whole
                    .get_or_insert_with(|| shared(self.listed_inputs(&[WHOLE_TREE.to_owned()])))
                    .as_ref()
                    .map_err(|error| anyhow::Error::msg(error.clone()))?;
                let listed = if spec.inputs == [WHOLE_TREE] {
                    whole.clone()
                } else {
                    listings
                        .entry(spec.inputs.as_slice())
                        .or_insert_with(|| shared(self.listed_inputs(&spec.inputs)))
                        .clone()
                        .map_err(anyhow::Error::msg)?
                };
                let inputs: Inputs = self
                    .selected_files(spec, &workspace, listed, whole)?
                    .into_iter()
                    .map(|path| -> Result<_> {
                        let input = inspected
                            .entry(path.clone())
                            .or_insert_with(|| shared(self.inspect(&path)))
                            .clone()
                            .map_err(anyhow::Error::msg)?;
                        Ok((input, path))
                    })
                    .collect::<Result<Vec<_>>>()?
                    .into();
                scopes.insert((workspace.clone(), spec), Rc::clone(&inputs));
                Ok((workspace, inputs))
            })();
            selections.insert(&invocation.id, selection);
        }

        // Overlapping inputs are hashed once. A path the batch cannot cover
        // leaves its tasks to hash their own files and report the failure.
        crate::perf::phase("file_discovery", started.elapsed());
        let started = Instant::now();
        let batch: Vec<&str> = scopes
            .values()
            .flat_map(|inputs| regular_paths(inputs))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let digests: BTreeMap<&str, String> = self
            .hash_files(&batch)
            .map(|digests| batch.into_iter().zip(digests).collect())
            .unwrap_or_default();
        crate::perf::phase("file_hashing", started.elapsed());

        let started = Instant::now();
        let mut keys: BTreeMap<String, Result<String>> = BTreeMap::new();
        for invocation in order {
            let dependency_keys: Option<Vec<String>> = invocation
                .depends_on
                .iter()
                .map(|dependency| keys.get(dependency)?.as_ref().ok().cloned())
                .collect();
            let (Some(dependency_keys), Some(selection)) =
                (dependency_keys, selections.remove(invocation.id.as_str()))
            else {
                continue;
            };
            let key = selection.and_then(|(workspace, inputs)| {
                let regular = regular_paths(&inputs);
                let batched: Option<Vec<String>> = regular
                    .iter()
                    .map(|path| digests.get(*path).cloned())
                    .collect();
                let digests = match batched {
                    Some(digests) => digests,
                    None => self.hash_files(&regular)?,
                };
                self.finish_key(invocation, &workspace, &dependency_keys, &inputs, &digests)
            });
            keys.insert(invocation.id.clone(), key);
        }
        crate::perf::phase("cache_keys", started.elapsed());
        keys
    }
}

/// Invocations in the order the run settles them: each after the ones it
/// depends on. Members of a dependency cycle never settle.
fn settled_order(invocations: &[Invocation]) -> Vec<&Invocation> {
    let present: BTreeSet<&str> = invocations.iter().map(|item| item.id.as_str()).collect();
    let mut settled: BTreeSet<&str> = BTreeSet::new();
    let mut order = Vec::new();
    loop {
        let before = order.len();
        for invocation in invocations {
            if settled.contains(invocation.id.as_str())
                || !invocation.depends_on.iter().all(|dependency| {
                    !present.contains(dependency.as_str()) || settled.contains(dependency.as_str())
                })
            {
                continue;
            }
            settled.insert(&invocation.id);
            order.push(invocation);
        }
        if order.len() == before {
            return order;
        }
    }
}

/// What the working tree holds, as cache keys would see it.
#[derive(Debug, Default, Eq, PartialEq, Serialize)]
struct Profile {
    /// Paths in the index.
    tracked: usize,
    /// Untracked paths that no ignore rule excludes.
    untracked: usize,
    /// Tracked paths missing from the working tree.
    deleted: usize,
    /// Present regular files.
    files: usize,
    executable: usize,
    symlinks: usize,
    /// Directories Git lists as one entry, such as submodules.
    other: usize,
    /// Paths that cannot be hashed safely, such as non-UTF-8 names.
    skipped_paths: usize,
    hashed_files: usize,
    hashed_bytes: u64,
    unique_contents: usize,
    unique_bytes: u64,
    /// Contents that more than one path holds.
    shared_contents: usize,
    /// Copies beyond the first of each shared content.
    duplicate_files: usize,
    duplicate_bytes: u64,
    timings_ms: Timings,
}

#[derive(Debug, Default, Eq, PartialEq, Serialize)]
struct Timings {
    list: u128,
    inspect: u128,
    hash: u128,
}

/// Prints a profile of the working tree. Reads only: nothing is written to
/// the tree, the index or the object database, and no contents are printed.
pub(crate) fn snapshot(root: &Path, format: crate::cli::CiOutputFormat) -> Result<()> {
    let profile = profile(root)?;
    match format {
        crate::cli::CiOutputFormat::Json => {
            println!("{}", serde_json::to_string_pretty(&profile)?);
        }
        crate::cli::CiOutputFormat::Pretty => {
            let Profile {
                tracked,
                untracked,
                deleted,
                files,
                executable,
                symlinks,
                other,
                skipped_paths,
                hashed_files,
                hashed_bytes,
                unique_contents,
                unique_bytes,
                shared_contents,
                duplicate_files,
                duplicate_bytes,
                timings_ms:
                    Timings {
                        list,
                        inspect,
                        hash,
                    },
            } = profile;
            println!("Working tree snapshot");
            println!(
                "  Listed:   {tracked} tracked, {untracked} untracked, {deleted} deleted ({list} ms)"
            );
            println!(
                "  Entries:  {files} files ({executable} executable), {symlinks} symlinks, {other} other, {skipped_paths} skipped paths ({inspect} ms)"
            );
            println!("  Hashed:   {hashed_files} files, {hashed_bytes} bytes ({hash} ms)");
            println!(
                "  Contents: {unique_contents} unique ({unique_bytes} bytes), {shared_contents} shared by {} files, {duplicate_bytes} duplicate bytes",
                shared_contents + duplicate_files
            );
        }
    }
    Ok(())
}

fn profile(root: &Path) -> Result<Profile> {
    let mut profile = Profile::default();
    let started = Instant::now();
    let tracked = list(root, &["--cached"])?;
    let untracked = list(root, &["--others", "--exclude-standard"])?;
    profile.timings_ms.list = started.elapsed().as_millis();
    profile.tracked = tracked.len();
    profile.untracked = untracked.len();

    let started = Instant::now();
    let absolute = std::path::absolute(root)?;
    let mut regular = Vec::new();
    let mut parents = BTreeMap::new();
    for raw in tracked.iter().chain(&untracked) {
        let Some(path) = std::str::from_utf8(raw)
            .ok()
            .filter(|path| hash_name(&absolute, path).is_ok())
        else {
            profile.skipped_paths += 1;
            continue;
        };
        // An indexed directory may now be a link to a different tree. Inspect its
        // ancestors from the top down before touching any indexed child.
        if Path::new(path)
            .ancestors()
            .skip(1)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .any(|dir| {
                *parents
                    .entry(dir)
                    .or_insert_with(|| root.join(dir).is_symlink())
            })
        {
            profile.skipped_paths += 1;
            continue;
        }
        match fs::symlink_metadata(root.join(path)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => profile.deleted += 1,
            Err(error) => return Err(error).with_context(|| format!("could not inspect {path}")),
            Ok(metadata) if metadata.file_type().is_symlink() => profile.symlinks += 1,
            Ok(metadata) if metadata.is_file() => {
                profile.files += 1;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if metadata.permissions().mode() & 0o111 != 0 {
                        profile.executable += 1;
                    }
                }
                regular.push((path, metadata.len()));
            }
            Ok(_) => profile.other += 1,
        }
    }
    profile.timings_ms.inspect = started.elapsed().as_millis();

    let started = Instant::now();
    let paths: Vec<&str> = regular.iter().map(|(path, _)| *path).collect();
    let digests = TaskCache::new(root, PathBuf::new()).hash_files(&paths)?;
    profile.timings_ms.hash = started.elapsed().as_millis();
    let mut contents: BTreeMap<&str, (u64, usize)> = BTreeMap::new();
    for ((_, bytes), digest) in regular.iter().zip(&digests) {
        profile.hashed_files += 1;
        profile.hashed_bytes += bytes;
        contents.entry(digest).or_insert((*bytes, 0)).1 += 1;
    }
    for (bytes, copies) in contents.into_values() {
        profile.unique_contents += 1;
        profile.unique_bytes += bytes;
        if copies > 1 {
            profile.shared_contents += 1;
            profile.duplicate_files += copies - 1;
            profile.duplicate_bytes += bytes * (copies as u64 - 1);
        }
    }
    Ok(profile)
}

/// Keep raw names distinct, including those that cannot be hashed.
fn list(root: &Path, args: &[&str]) -> Result<BTreeSet<Vec<u8>>> {
    let output = crate::git::isolated_command(root)
        .args(["ls-files", "-z"])
        .args(args)
        .output()
        .context("could not run Git")?;
    ensure!(
        output.status.success(),
        "Git could not list the working tree (is this a Git work tree?)"
    );
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(<[u8]>::to_vec)
        .collect())
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::cache::{CacheSpec, DEFAULT_DIRECTORY};
    use crate::config::DiagnosticParser;

    fn git(root: &Path, args: &[&str]) {
        let output = crate::git::isolated_command(root)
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

    fn task(root: &Path, id: &str, inputs: &[&str], depends_on: &[&str]) -> Invocation {
        Invocation {
            id: id.to_owned(),
            name: id.to_owned(),
            command: PathBuf::from("pnpm"),
            working_directory: root.to_path_buf(),
            args: vec!["run".to_owned(), id.to_owned()],
            env: BTreeMap::new(),
            parser: DiagnosticParser::Generic,
            required: true,
            install_hint: String::new(),
            timeout_seconds: None,
            max_output_bytes: None,
            requires_files: Vec::new(),
            outputs: Vec::new(),
            depends_on: depends_on.iter().map(|id| (*id).to_owned()).collect(),
            cache: Some(CacheSpec {
                inputs: inputs.iter().map(|input| (*input).to_owned()).collect(),
                config_files: Vec::new(),
            }),
        }
    }

    /// Fresh keys computed one task at a time, as planning did before sharing.
    fn sequential(
        cache: &TaskCache,
        invocations: &[Invocation],
    ) -> BTreeMap<String, Result<String>> {
        let mut keys: BTreeMap<String, Result<String>> = BTreeMap::new();
        for invocation in settled_order(invocations) {
            let dependency_keys: Option<Vec<String>> = invocation
                .depends_on
                .iter()
                .map(|dependency| keys.get(dependency)?.as_ref().ok().cloned())
                .collect();
            if let (Some(_), Some(dependency_keys)) = (&invocation.cache, dependency_keys) {
                keys.insert(
                    invocation.id.clone(),
                    cache.key(invocation, &dependency_keys),
                );
            }
        }
        keys
    }

    fn assert_parity(
        cache: &TaskCache,
        invocations: &[Invocation],
    ) -> BTreeMap<String, Option<String>> {
        let summary = |keys: BTreeMap<String, Result<String>>| -> BTreeMap<String, Option<String>> {
            keys.into_iter().map(|(id, key)| (id, key.ok())).collect()
        };
        let planned = summary(cache.planning_keys(invocations));
        assert_eq!(planned, summary(sequential(cache, invocations)));
        planned
    }

    fn fixture() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        git(root, &["init", "--quiet"]);
        write(root, ".gitignore", "dist/\n");
        write(root, "package.json", "{}");
        write(root, "src/a.ts", "shared");
        write(root, "src/b.ts", "shared");
        write(root, "src/gone.ts", "tracked");
        write(root, "src/style.css", "style");
        write(root, "docs/guide.md", "guide");
        write(root, "apps/web/package.json", "{\"name\":\"web\"}");
        write(root, "apps/web/src/main.ts", "main");
        git(root, &["add", "."]);
        git(root, &["commit", "--quiet", "-m", "Fixture"]);
        fs::remove_file(root.join("src/gone.ts")).unwrap();
        write(root, "src/new.ts", "untracked");
        write(root, "dist/out.js", "ignored");
        directory
    }

    #[test]
    fn planned_keys_equal_fresh_keys_across_overlapping_tasks() {
        let directory = fixture();
        let root = directory.path();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root.join("src/a.ts"), fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut configured = task(root, "types", &["src/**/*.ts"], &["lint"]);
        configured.cache.as_mut().unwrap().config_files = vec!["package.json".to_owned()];
        let mut nested = task(&root.join("apps/web"), "web", &["apps/web/src"], &[]);
        nested.args.push("--filter".to_owned());
        let mut uncached = task(root, "format", &[], &[]);
        uncached.cache = None;
        let invocations = vec![
            configured,
            task(root, "lint", &["src/"], &[]),
            task(root, "all", &["."], &["lint", "types"]),
            task(root, "again", &["./src"], &[]),
            task(root, "styles", &["src/*.css", "docs/**"], &[]),
            task(root, "after-format", &["src"], &["format"]),
            task(root, "unknown", &["src"], &["missing"]),
            task(root, "loop-a", &["src"], &["loop-b"]),
            task(root, "loop-b", &["src"], &["loop-a"]),
            nested,
            uncached,
        ];
        let cache = TaskCache::new(root, root.join(DEFAULT_DIRECTORY));
        let keys = assert_parity(&cache, &invocations);
        assert_eq!(
            keys.keys().map(String::as_str).collect::<Vec<_>>(),
            ["again", "all", "lint", "styles", "types", "web"]
        );
        assert!(keys.values().all(Option::is_some));
        // The same inputs spelled differently still bind different keys.
        assert_ne!(keys["lint"], keys["again"]);

        // Commit-bound keys are their own and still agree.
        let bound = TaskCache::commit_bound(root, root.join(DEFAULT_DIRECTORY));
        let bound_keys = assert_parity(&bound, &invocations);
        assert_ne!(bound_keys["lint"], keys["lint"]);
    }

    #[test]
    fn planned_keys_follow_deletions_untracked_files_and_pins() {
        let directory = fixture();
        let root = directory.path();
        let invocations = vec![task(root, "lint", &["src"], &[])];
        let cache = TaskCache::new(root, root.join(DEFAULT_DIRECTORY));
        let first = assert_parity(&cache, &invocations);
        write(root, "src/gone.ts", "tracked");
        let restored = assert_parity(&cache, &invocations);
        assert_ne!(first, restored);
        fs::remove_file(root.join("src/new.ts")).unwrap();
        let removed = assert_parity(&cache, &invocations);
        assert_ne!(restored, removed);
        write(root, "pnpm-lock.yaml", "lockfileVersion: 9");
        assert_ne!(removed, assert_parity(&cache, &invocations));
        write(root, "dist/more.js", "ignored");
        write(root, "docs/guide.md", "unrelated");
        let unrelated = assert_parity(&cache, &invocations);
        write(root, "dist/other.js", "ignored");
        assert_eq!(unrelated, assert_parity(&cache, &invocations));
    }

    #[cfg(unix)]
    #[test]
    fn failed_keys_stay_with_their_tasks_and_their_dependents() {
        let directory = fixture();
        let external = tempfile::tempdir().unwrap();
        let root = directory.path();
        std::os::unix::fs::symlink(external.path(), root.join("linked")).unwrap();
        let invocations = vec![
            task(root, "lint", &["src"], &[]),
            task(root, "linked", &["linked/**/*.ts"], &[]),
            task(root, "after", &["src"], &["linked"]),
            task(root, "bad", &["../outside"], &[]),
        ];
        let cache = TaskCache::new(root, root.join(DEFAULT_DIRECTORY));
        let keys = cache.planning_keys(&invocations);
        assert!(keys["lint"].is_ok());
        assert!(keys["linked"].is_err());
        assert!(keys["bad"].is_err());
        assert!(!keys.contains_key("after"));
        assert_parity(&cache, &invocations);
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_file_fails_only_the_tasks_that_hash_it() {
        use std::os::unix::fs::PermissionsExt;
        let directory = fixture();
        let root = directory.path();
        let secret = root.join("docs/guide.md");
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&secret).is_ok() {
            // A privileged user reads it anyway, so the batch cannot fail.
            return;
        }
        let invocations = vec![
            task(root, "lint", &["src"], &[]),
            task(root, "docs", &["docs"], &[]),
        ];
        let cache = TaskCache::new(root, root.join(DEFAULT_DIRECTORY));
        let keys = cache.planning_keys(&invocations);
        assert!(keys["docs"].is_err());
        assert_eq!(
            keys["lint"].as_ref().ok(),
            cache.key(&invocations[0], &[]).as_ref().ok()
        );
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o644)).unwrap();
    }

    #[test]
    fn outside_git_no_task_is_keyed() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        write(root, "src/a.ts", "content");
        let inside = crate::git::isolated_command(root)
            .args(["rev-parse", "--is-inside-work-tree"])
            .current_dir(root)
            .output()
            .unwrap();
        if inside.status.success() {
            return;
        }
        let invocations = vec![task(root, "lint", &["src"], &[])];
        let keys = TaskCache::new(root, root.join(DEFAULT_DIRECTORY)).planning_keys(&invocations);
        assert!(keys["lint"].is_err());
    }

    #[test]
    fn the_profile_counts_listed_files_and_shared_contents() {
        let directory = fixture();
        let root = directory.path();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root.join("src/a.ts"), fs::Permissions::from_mode(0o755)).unwrap();
            std::os::unix::fs::symlink("a.ts", root.join("src/link.ts")).unwrap();
        }
        let profile = profile(root).unwrap();
        // .gitignore, package.json, four sources, the guide and the nested app.
        assert_eq!(profile.tracked, 9);
        assert_eq!(
            (profile.untracked, profile.deleted),
            (if cfg!(unix) { 2 } else { 1 }, 1)
        );
        assert_eq!(profile.files, 9);
        assert_eq!(profile.hashed_files, 9);
        assert_eq!(profile.symlinks, usize::from(cfg!(unix)));
        assert_eq!(profile.executable, usize::from(cfg!(unix)));
        // src/a.ts and src/b.ts hold the same content.
        assert_eq!(
            (
                profile.shared_contents,
                profile.duplicate_files,
                profile.duplicate_bytes
            ),
            (1, 1, 6)
        );
        assert_eq!(profile.unique_contents, 8);
        assert_eq!(
            profile.hashed_bytes,
            profile.unique_bytes + profile.duplicate_bytes
        );
    }
}
