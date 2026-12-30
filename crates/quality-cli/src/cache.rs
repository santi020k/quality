//! Content-addressed cache of successful task results.
//!
//! A task is cacheable only when it declares `inputs`. Its key binds the
//! contents of those inputs, the command, the keys of its dependencies, the
//! repository's dependency and runtime pins, the platform, and the Quality
//! version. Git lists and hashes the inputs, so ignored build output never
//! destabilizes a key and no hashing dependency is needed. Only clean
//! successes are stored; a hit replays nothing but the pass.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use wait_timeout::ChildExt;

use crate::config::CacheConfig;
use crate::tools::Invocation;

mod snapshot;
pub(crate) use snapshot::snapshot;

/// The pathspec that lists every tracked and unignored file.
const WHOLE_TREE: &str = "**";

/// Overrides the configured cache directory, for example to share one CI path.
pub const DIRECTORY_VARIABLE: &str = "QUALITY_CACHE_DIR";
/// Extra key material for inputs Quality cannot see, such as a runtime version.
pub const SALT_VARIABLE: &str = "QUALITY_CACHE_SALT";
pub const DEFAULT_DIRECTORY: &str = ".quality/cache";

const ENTRY_SCHEMA_VERSION: u8 = 1;
// Older keys may have hashed a different file for a nested project root.
const KEY_VERSION: u8 = 3;
/// Where ESLint keeps its own cache, under the Quality cache directory.
pub const ESLINT_DIRECTORY: &str = "eslint";
/// Where Tilde keeps its own cache, under the Quality cache directory.
pub const TILDE_DIRECTORY: &str = "tilde";

/// A directory that Quality creates for one adapter to keep its own cache in. A marker file proves
/// that Quality created it, and only the files the adapter writes there are ever removed.
struct AdapterDirectory {
    name: &'static str,
    owner: &'static str,
    owner_content: &'static str,
    /// Whether a file of the directory, by name, is one the adapter writes.
    writes: fn(&str) -> bool,
}

const ADAPTER_DIRECTORIES: [AdapterDirectory; 2] = [
    AdapterDirectory {
        name: ESLINT_DIRECTORY,
        owner: ".quality-eslint-owner",
        owner_content: "quality-eslint-cache-v1\n",
        writes: |name| name.starts_with(".cache_"),
    },
    // Tilde 1.1 names each file for a root and its configuration, and writes it through a
    // `.partial` file that it renames.
    AdapterDirectory {
        name: TILDE_DIRECTORY,
        owner: ".quality-tilde-owner",
        owner_content: "quality-tilde-cache-v1\n",
        writes: |name| {
            std::path::Path::new(name)
                .extension()
                .is_some_and(|extension| extension == "json" || extension == "partial")
        },
    },
];
/// Files that pin dependency resolution or the toolchain. Each one that
/// exists at the repository root or in the task's directory joins the key.
const PINNED_FILES: &[&str] = &[
    "package.json",
    "pnpm-lock.yaml",
    "pnpm-workspace.yaml",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "bun.lock",
    "bun.lockb",
    "Cargo.lock",
    "rust-toolchain",
    "rust-toolchain.toml",
    ".node-version",
    ".nvmrc",
    ".tool-versions",
    "turbo.json",
];

/// What makes one invocation cacheable.
#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct CacheSpec {
    /// Git pathspecs relative to the project root.
    pub inputs: Vec<String>,
    /// Exact files, relative to the project root or the working directory.
    pub config_files: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CacheEntry {
    pub schema_version: u8,
    pub tool: String,
    pub command: String,
    /// Runtime of the execution that produced this result.
    pub duration_ms: u128,
    pub quality_version: String,
}

/// Passes a commit-bound cache holds until it publishes them, keyed by cache key.
type HeldPasses = Arc<Mutex<Vec<(String, CacheEntry)>>>;

#[derive(Clone, Debug)]
pub struct TaskCache {
    root: PathBuf,
    directory: PathBuf,
    /// Passes a commit-bound cache holds until it publishes them; clones share
    /// them. Its keys are its own too. See [`TaskCache::commit_bound`].
    held: Option<HeldPasses>,
}

/// Resolves the cache directory: environment, then configuration, then default.
pub fn resolve_directory(root: &Path, config: &CacheConfig) -> PathBuf {
    let configured = std::env::var_os(DIRECTORY_VARIABLE)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| config.directory.clone())
        .unwrap_or_else(|| PathBuf::from(DEFAULT_DIRECTORY));
    if configured.is_absolute() {
        configured
    } else {
        root.join(configured)
    }
}

/// Ignores a directory we create, or an existing one that holds nothing but
/// Quality's own cache, such as one restored or created without its
/// `.gitignore`. Any other existing path can contain source files.
pub fn prepare_directory(directory: &Path) -> Result<()> {
    if let Some(parent) = directory.parent() {
        fs::create_dir_all(parent)?;
    }
    let ignore = directory.join(".gitignore");
    match fs::create_dir(directory) {
        Ok(()) => crate::atomic::write(&ignore, b"*\n")?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && directory.is_dir() => {
            // Unignored results would join every `.` input and change the key they were stored under.
            if fs::symlink_metadata(&ignore).is_err() && holds_only_cache_entries(directory) {
                crate::atomic::write(&ignore, b"*\n")?;
            }
        }
        Err(error) => {
            return Err(error).with_context(|| format!("could not create {}", directory.display()));
        }
    }
    for adapter in &ADAPTER_DIRECTORIES {
        let path = directory.join(adapter.name);
        match fs::create_dir(&path) {
            Ok(()) => fs::write(path.join(adapter.owner), adapter.owner_content)?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("could not prepare the {} cache", adapter.name));
            }
        }
    }
    Ok(())
}

/// Whether every entry is a task-result directory of recognized records or an
/// adapter cache directory Quality marked as its own.
fn holds_only_cache_entries(directory: &Path) -> bool {
    let Ok(listing) = fs::read_dir(directory) else {
        return false;
    };
    listing.into_iter().all(|entry| {
        let Ok(entry) = entry else {
            return false;
        };
        // A directory entry's type does not follow symlinks.
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            return false;
        }
        let path = entry.path();
        match entry.file_name().to_str() {
            Some("tasks") => fs::read_dir(&path).is_ok_and(|records| {
                records
                    .into_iter()
                    .all(|record| record.is_ok_and(|record| recognized_task_entry(&record.path())))
            }),
            Some(name) => adapter_directory(name).is_some_and(|adapter| {
                owns(adapter, &path) && holds_only_adapter_cache(adapter, &path)
            }),
            None => false,
        }
    })
}

fn adapter_directory(name: &str) -> Option<&'static AdapterDirectory> {
    ADAPTER_DIRECTORIES
        .iter()
        .find(|adapter| adapter.name == name)
}

/// An adapter writes only its own files beside Quality's ownership marker; any
/// other entry may be a source file that an ignore rule would hide.
fn holds_only_adapter_cache(adapter: &AdapterDirectory, path: &Path) -> bool {
    fs::read_dir(path).is_ok_and(|listing| {
        listing.into_iter().all(|entry| {
            entry.is_ok_and(|entry| {
                entry.file_type().is_ok_and(|kind| kind.is_file())
                    && entry
                        .file_name()
                        .to_str()
                        .is_some_and(|name| name == adapter.owner || (adapter.writes)(name))
            })
        })
    })
}

fn owns(adapter: &AdapterDirectory, path: &Path) -> bool {
    let marker = path.join(adapter.owner);
    fs::symlink_metadata(&marker).is_ok_and(|metadata| metadata.is_file())
        && fs::read_to_string(&marker).is_ok_and(|value| value == adapter.owner_content)
}

impl TaskCache {
    pub fn new(root: &Path, directory: PathBuf) -> Self {
        Self {
            root: root.to_path_buf(),
            directory,
            held: None,
        }
    }

    /// A cache for a run that attests a commit. Its passes are keyed apart
    /// from other runs', which may have read a checkout with unrelated edits,
    /// and stay in memory until [`TaskCache::publish`], so a run whose source
    /// is refused leaves none behind for a later run to reuse.
    pub fn commit_bound(root: &Path, directory: PathBuf) -> Self {
        Self {
            held: Some(Arc::default()),
            ..Self::new(root, directory)
        }
    }

    /// Writes the passes a commit-bound cache has held so far.
    pub fn publish(&self) -> Result<()> {
        let Some(held) = &self.held else {
            return Ok(());
        };
        let entries = std::mem::take(&mut *held.lock().unwrap_or_else(PoisonError::into_inner));
        if entries.is_empty() {
            return Ok(());
        }
        prepare_directory(&self.directory)?;
        for (key, entry) in entries {
            crate::atomic::write(&self.entry_path(&key), &serde_json::to_vec_pretty(&entry)?)?;
        }
        Ok(())
    }

    /// Computes the invocation's key, or explains why it cannot be cached.
    pub fn key(&self, invocation: &Invocation, dependency_keys: &[String]) -> Result<String> {
        let (spec, workspace) = self.scope(invocation)?;
        let listed = self.listed_inputs(&spec.inputs)?;
        let whole = self.listed_inputs(&[WHOLE_TREE.to_owned()])?;
        let inputs = self
            .selected_files(spec, &workspace, listed, &whole)?
            .into_iter()
            .map(|path| -> Result<_> { Ok((self.inspect(&path)?, path)) })
            .collect::<Result<Vec<_>>>()?;
        let digests = self.hash_files(&regular_paths(&inputs))?;
        self.finish_key(invocation, &workspace, dependency_keys, &inputs, &digests)
    }

    /// The invocation's inputs and its directory relative to the root, which
    /// must not pass through a link.
    fn scope<'a>(&self, invocation: &'a Invocation) -> Result<(&'a CacheSpec, PathBuf)> {
        let spec = invocation
            .cache
            .as_ref()
            .context("the invocation declares no inputs")?;
        let workspace = invocation
            .working_directory
            .strip_prefix(&self.root)
            .unwrap_or(Path::new(""));
        // Retargeting a working directory can change which files a relative
        // command reads without changing any file in its declared inputs.
        let mut directory = self.root.clone();
        for component in workspace.components() {
            directory.push(component);
            ensure!(
                directory.symlink_metadata()?.is_dir(),
                "cannot cache a task with a linked working directory: {}",
                workspace.display()
            );
        }
        Ok((spec, workspace.to_path_buf()))
    }

    /// Adds configuration files and pins to the files Git `listed` for the
    /// inputs, given the `whole` tree listing, and rejects linked scopes.
    fn selected_files(
        &self,
        spec: &CacheSpec,
        workspace: &Path,
        mut files: BTreeSet<String>,
        whole: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>> {
        // Git does not enumerate descendants of symlinks or submodules. Inspect
        // directories that overlap each pattern's literal prefix to avoid missing inputs.
        let prefixes = input_prefixes(&spec.inputs);
        for path in whole {
            let candidate = Path::new(path);
            if crate::tools::configured_path(candidate, &spec.config_files) {
                files.insert(path.clone());
            }
            if input_overlaps_unlisted_directory(&self.root, candidate, &prefixes) {
                bail!(
                    "input scope overlaps directory {path} whose contents Git did not list; run without caching linked inputs"
                );
            }
        }
        for directory in [Path::new(""), workspace] {
            for name in PINNED_FILES
                .iter()
                .copied()
                .chain(spec.config_files.iter().map(String::as_str))
            {
                let candidate = directory.join(name.strip_prefix("./").unwrap_or(name));
                if candidate
                    .components()
                    .all(|component| matches!(component, std::path::Component::Normal(_)))
                    && self.root.join(&candidate).symlink_metadata().is_ok()
                {
                    files.insert(portable(&candidate)?);
                }
            }
        }
        self.reject_unlisted_symlinks(&spec.inputs, &prefixes, &files)?;
        Ok(files)
    }

    /// Whether a selected file is deleted or a regular file, refusing links
    /// and other entries such as submodules.
    fn inspect(&self, path: &str) -> Result<Input> {
        match fs::symlink_metadata(self.root.join(path)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Input::Deleted),
            Err(error) => Err(error).with_context(|| format!("could not inspect input {path}")),
            Ok(metadata) if metadata.file_type().is_symlink() => {
                bail!("input {path} is a symlink; run without caching linked inputs")
            }
            Ok(metadata) if metadata.is_file() => {
                #[cfg(unix)]
                let mode = {
                    use std::os::unix::fs::PermissionsExt;
                    Some(metadata.permissions().mode() & 0o777)
                };
                #[cfg(not(unix))]
                let mode = None;
                Ok(Input::File(mode))
            }
            Ok(_) => bail!("input {path} is not a regular file (for example, a submodule)"),
        }
    }

    /// Hashes the manifest of an invocation whose inputs are inspected and
    /// whose regular files have `digests`, in order.
    fn finish_key(
        &self,
        invocation: &Invocation,
        workspace: &Path,
        dependency_keys: &[String],
        inputs: &[(Input, String)],
        digests: &[String],
    ) -> Result<String> {
        let spec = invocation
            .cache
            .as_ref()
            .context("the invocation declares no inputs")?;
        let mut manifest = String::new();
        let mut field = |name: &str, value: &str| {
            manifest.push_str(name);
            manifest.push('\0');
            manifest.push_str(value);
            manifest.push('\n');
        };
        field("schema", &KEY_VERSION.to_string());
        field("quality", env!("CARGO_PKG_VERSION"));
        field("platform", std::env::consts::OS);
        field("architecture", std::env::consts::ARCH);
        field(
            "salt",
            &std::env::var(SALT_VARIABLE)
                .unwrap_or_default()
                .replace('\n', " "),
        );
        field("tool", &invocation.id);
        field("command", &serde_json::to_string(&invocation.command)?);
        field("args", &serde_json::to_string(&invocation.args)?);
        field("env", &serde_json::to_string(&invocation.env)?);
        field("directory", &portable(workspace)?);
        field("parser", &serde_json::to_string(&invocation.parser)?);
        field("inputs", &serde_json::to_string(&spec.inputs)?);
        field("dependencies", &serde_json::to_string(dependency_keys)?);
        if self.held.is_some() {
            // Only a run whose source was verified may vouch for a commit.
            field("evidence", "commit-bound");
        }

        for (input, path) in inputs {
            match input {
                Input::Deleted => field("deleted", path),
                Input::File(Some(mode)) => field("mode", &mode.to_string()),
                Input::File(None) => {}
            }
        }
        let regular = regular_paths(inputs);
        ensure!(
            regular.len() == digests.len(),
            "Git returned unexpected input digests"
        );
        for (path, digest) in regular.iter().zip(digests) {
            field("file", &format!("{path}\0{digest}"));
        }
        self.hash_bytes(manifest.as_bytes())
    }

    pub fn lookup(&self, key: &str, tool: &str) -> Option<CacheEntry> {
        let path = self.entry_path(key);
        let bytes = fs::read(&path).ok()?;
        let entry: CacheEntry = serde_json::from_slice(&bytes).ok()?;
        if entry.schema_version != ENTRY_SCHEMA_VERSION || entry.tool != tool {
            return None;
        }
        // A reused result counts as recently used, so pruning by age keeps it.
        if let Ok(file) = fs::OpenOptions::new().write(true).open(&path) {
            let _ = file.set_modified(std::time::SystemTime::now());
        }
        Some(entry)
    }

    pub fn store(&self, key: &str, tool: &str, command: &str, duration_ms: u128) -> Result<()> {
        let entry = CacheEntry {
            schema_version: ENTRY_SCHEMA_VERSION,
            tool: tool.to_owned(),
            command: command.to_owned(),
            duration_ms,
            quality_version: env!("CARGO_PKG_VERSION").to_owned(),
        };
        if let Some(held) = &self.held {
            held.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((key.to_owned(), entry));
            return Ok(());
        }
        prepare_directory(&self.directory)?;
        crate::atomic::write(&self.entry_path(key), &serde_json::to_vec_pretty(&entry)?)
    }

    fn entry_path(&self, key: &str) -> PathBuf {
        self.directory.join("tasks").join(format!("{key}.json"))
    }

    fn reject_unlisted_symlinks(
        &self,
        inputs: &[String],
        prefixes: &[PathBuf],
        files: &BTreeSet<String>,
    ) -> Result<()> {
        // Inspect declared paths and parents of Git-selected paths. Looking at
        // immediate entries catches ignored links without walking ignored trees.
        let paths: BTreeSet<_> = prefixes
            .iter()
            .map(PathBuf::as_path)
            .chain(files.iter().filter_map(|path| Path::new(path).parent()))
            .flat_map(Path::ancestors)
            .collect();
        for path in paths {
            let absolute = self.root.join(path);
            let metadata = match fs::symlink_metadata(&absolute) {
                Ok(metadata) => metadata,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    continue;
                }
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("could not inspect {}", path.display()));
                }
            };
            if metadata.file_type().is_symlink() {
                bail!(
                    "input path {} is a symlink; run without caching linked inputs",
                    path.display()
                );
            }
            if metadata.is_dir() {
                for entry in fs::read_dir(&absolute)? {
                    let entry = entry?;
                    if !entry.file_type()?.is_symlink() {
                        continue;
                    }
                    let linked = path.join(entry.file_name());
                    if inputs.iter().any(|input| input_matches(input, &linked))
                        || input_overlaps_unlisted_directory(&self.root, &linked, prefixes)
                    {
                        bail!(
                            "input scope overlaps symlink {}; run without caching linked inputs",
                            linked.display()
                        );
                    }
                }
            }
        }
        Ok(())
    }

    /// Tracked and untracked-but-not-ignored files selected by the pathspecs.
    fn listed_inputs(&self, inputs: &[String]) -> Result<BTreeSet<String>> {
        let mut command = crate::git::isolated_command(&self.root);
        command.args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
        ]);
        for input in inputs {
            crate::config::validate_input("cache", input)?;
            command.arg(format!(":(glob){}", input.trim_end_matches('/')));
        }
        let output = command.output().context("could not run Git")?;
        ensure!(
            output.status.success(),
            "Git could not list the declared inputs (is this a Git work tree?)"
        );
        output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| {
                let path = std::str::from_utf8(path).context("input paths must be UTF-8")?;
                ensure!(
                    !path.contains(['\n', '\r']) && !path.starts_with('"'),
                    "input path {path:?} cannot be hashed safely"
                );
                Ok(path.to_owned())
            })
            .collect()
    }

    fn hash_files(&self, paths: &[&str]) -> Result<Vec<String>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        // Git resolves --stdin-paths from the worktree root even with -C.
        // Pass absolute filenames to Git but keep the key project-relative.
        let root = std::path::absolute(&self.root)?;
        let mut list = Vec::new();
        for path in paths {
            list.extend_from_slice(hash_name(&root, path)?.as_bytes());
            list.push(b'\n');
        }
        let output =
            self.git_with_input(&["hash-object", "--no-filters", "--stdin-paths"], list)?;
        let digests: Vec<String> = output.lines().map(str::to_owned).collect();
        ensure!(
            digests.len() == paths.len() && digests.iter().all(|digest| valid_digest(digest)),
            "Git returned unexpected input digests"
        );
        Ok(digests)
    }

    fn hash_bytes(&self, bytes: &[u8]) -> Result<String> {
        let digest = self
            .git_with_input(&["hash-object", "--stdin"], bytes.to_vec())?
            .trim()
            .to_owned();
        ensure!(valid_digest(&digest), "Git returned an invalid cache key");
        Ok(digest)
    }

    fn git_with_input(&self, args: &[&str], input: Vec<u8>) -> Result<String> {
        let mut child = crate::git::isolated_command(&self.root)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("Git is required to compute cache keys")?;
        // Git answers while it reads, so writing on this thread could block on
        // a full pipe in both directions.
        let writer = start_hash_writer(&mut child, move |mut stdin| {
            thread::Builder::new().spawn(move || stdin.write_all(&input))
        })?;
        let output = child.wait_with_output()?;
        let written = writer.join();
        ensure!(
            output.status.success() && matches!(written, Ok(Ok(()))),
            "Git could not hash the declared inputs"
        );
        String::from_utf8(output.stdout).context("Git returned non-UTF-8 digests")
    }
}

/// The absolute name Git hashes for a project-relative path.
fn hash_name(root: &Path, path: &str) -> Result<String> {
    let absolute = root.join(path);
    let name = absolute.to_str().context("cache paths must be UTF-8")?;
    ensure!(
        !name.contains(['\n', '\r']),
        "input path {name:?} cannot be hashed safely"
    );
    Ok(name.to_owned())
}

/// What a key records about one selected file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Input {
    Deleted,
    /// A regular file and, where the platform has them, its permission bits.
    File(Option<u32>),
}

fn regular_paths(inputs: &[(Input, String)]) -> Vec<&str> {
    inputs
        .iter()
        .filter(|(input, _)| matches!(input, Input::File(_)))
        .map(|(_, path)| path.as_str())
        .collect()
}

fn start_hash_writer(
    child: &mut Child,
    start: impl FnOnce(ChildStdin) -> io::Result<JoinHandle<io::Result<()>>>,
) -> Result<JoinHandle<io::Result<()>>> {
    let writer = child
        .stdin
        .take()
        .context("could not open Git hash input")
        .and_then(|stdin| start(stdin).context("could not start Git hash input writer"));
    if writer.is_err() {
        // A failed start drops the writer closure and its stdin pipe.
        let _ = child.kill();
        let _ = child.wait_timeout(Duration::from_secs(1));
    }
    writer
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PruneOutcome {
    pub removed: usize,
    pub kept: usize,
}

/// Removes cached task results last written or reused before `now - max_age`,
/// then the least recently used ones beyond `max_entries`. Unknown, damaged
/// and temporary files are retained because their ownership is not proven.
pub fn prune(
    directory: &Path,
    max_age: std::time::Duration,
    max_entries: usize,
    dry_run: bool,
    now: std::time::SystemTime,
) -> Result<PruneOutcome> {
    let tasks = directory.join("tasks");
    if fs::symlink_metadata(&tasks).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        bail!("refusing to prune a symlinked task cache");
    }
    let mut entries = Vec::new();
    match fs::read_dir(&tasks) {
        Ok(listing) => {
            for entry in listing {
                let entry = entry.with_context(|| format!("could not read {}", tasks.display()))?;
                let metadata = entry.metadata()?;
                if metadata.is_file() && recognized_task_entry(&entry.path()) {
                    let modified = metadata.modified().unwrap_or(std::time::UNIX_EPOCH);
                    entries.push((modified, entry.path()));
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("could not read {}", tasks.display()));
        }
    }
    // Newest first; the path breaks ties so the outcome is deterministic.
    entries.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
    let mut outcome = PruneOutcome {
        removed: 0,
        kept: 0,
    };
    for (modified, path) in entries {
        let expired = now.duration_since(modified).is_ok_and(|age| age > max_age);
        let result = path
            .extension()
            .is_some_and(|extension| extension == "json");
        if result && !expired && outcome.kept < max_entries {
            outcome.kept += 1;
            continue;
        }
        if !result && !expired {
            // A write that is still in progress.
            continue;
        }
        if !dry_run {
            fs::remove_file(&path)
                .with_context(|| format!("could not remove {}", path.display()))?;
        }
        outcome.removed += 1;
    }
    Ok(outcome)
}

/// Only exact task-cache records prove ownership; neighboring files and legacy
/// adapter directories must survive a misconfigured cache directory.
fn recognized_task_entry(path: &Path) -> bool {
    if !fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return false;
    }
    let Some(name) = path.file_stem().and_then(|name| name.to_str()) else {
        return false;
    };
    if path.extension().is_none_or(|extension| extension != "json") || !valid_digest(name) {
        return false;
    }
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<CacheEntry>(&bytes).ok())
        .is_some_and(|entry| entry.schema_version == ENTRY_SCHEMA_VERSION)
}

pub fn clear(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut removed = Vec::new();
    let names =
        std::iter::once("tasks").chain(ADAPTER_DIRECTORIES.iter().map(|adapter| adapter.name));
    for name in names {
        let path = directory.join(name);
        if fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            bail!("refusing to clear symlinked cache {}", path.display());
        }
        let listing = match fs::read_dir(&path) {
            Ok(listing) => listing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error).context("could not inspect the cache directory"),
        };
        let adapter = adapter_directory(name).filter(|adapter| owns(adapter, &path));
        for entry in listing {
            let entry = entry?;
            let file = entry.path();
            let owned = if name == "tasks" {
                recognized_task_entry(&file)
            } else {
                adapter.is_some_and(|adapter| {
                    entry.file_type().is_ok_and(|kind| kind.is_file())
                        && entry
                            .file_name()
                            .to_str()
                            .is_some_and(|name| name != adapter.owner && (adapter.writes)(name))
                })
            };
            if owned {
                fs::remove_file(&file)
                    .with_context(|| format!("could not remove {}", file.display()))?;
                removed.push(file);
            }
        }
        // Empty task directories may be retired after deleting owned records.
        // Never recursively remove a directory containing unknown files.
        if name == "tasks"
            && removed
                .iter()
                .any(|file| file.parent() == Some(path.as_path()))
        {
            match fs::remove_dir(&path) {
                Ok(()) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
                    ) => {}
                Err(error) => return Err(error).context("could not remove the empty task cache"),
            }
        }
    }
    Ok(removed)
}

pub fn run(root: &Path, config: &CacheConfig, command: crate::cli::CacheCommand) -> Result<()> {
    use crate::cli::CacheCommand;

    let directory = resolve_directory(root, config);
    match command {
        CacheCommand::Dir => println!("{}", directory.display()),
        CacheCommand::Prune {
            max_age_days,
            max_entries,
            dry_run,
        } => {
            let max_age = std::time::Duration::from_secs(max_age_days.saturating_mul(86_400));
            let outcome = prune(
                &directory,
                max_age,
                max_entries,
                dry_run,
                std::time::SystemTime::now(),
            )?;
            println!(
                "{} {} cached results; {} kept in {}",
                if dry_run { "Would remove" } else { "Removed" },
                outcome.removed,
                outcome.kept,
                directory.display()
            );
        }
        CacheCommand::Clear => {
            let removed = clear(&directory)?;
            if removed.is_empty() {
                println!("The cache in {} is already empty.", directory.display());
            }
            for path in removed {
                println!("Removed {}", path.display());
            }
        }
    }
    Ok(())
}

/// Whether a changed path is one of the dependency or runtime pins that join
/// every cache key, at the repository root or in the task's directory.
pub fn is_pinned_file(path: &Path, workspace: &Path) -> bool {
    [Path::new(""), workspace].iter().any(|directory| {
        path.strip_prefix(directory).is_ok_and(|relative| {
            relative
                .to_str()
                .is_some_and(|name| PINNED_FILES.contains(&name))
        })
    })
}

/// Path components before the first wildcard or escape give a conservative scope.
pub(crate) fn input_prefixes(inputs: &[String]) -> Vec<PathBuf> {
    inputs
        .iter()
        .map(|input| {
            input
                .split('/')
                .filter(|segment| !matches!(*segment, "" | "."))
                .take_while(|segment| !segment.contains(['*', '?', '[', '\\']))
                .collect()
        })
        .collect()
}

/// A directory Git lists as one entry can stand for any of its descendants.
pub(crate) fn input_overlaps_unlisted_directory(
    root: &Path,
    candidate: &Path,
    prefixes: &[PathBuf],
) -> bool {
    if !input_prefix_overlaps(candidate, prefixes) {
        return false;
    }
    let absolute = root.join(candidate);
    fs::symlink_metadata(&absolute).is_ok_and(|metadata| {
        metadata.is_dir() || (metadata.file_type().is_symlink() && !absolute.is_file())
    })
}

pub(crate) fn input_prefix_overlaps(candidate: &Path, prefixes: &[PathBuf]) -> bool {
    prefixes
        .iter()
        .any(|prefix| candidate.starts_with(prefix) || prefix.starts_with(candidate))
}

/// Whether a repository-relative path is selected by a declared input, using
/// the rules Git applies to the same `:(glob)` pathspec: `*` and `?` stay
/// within one path segment and `**` spans directories. An exact path also
/// matches literally, including a directory's descendants.
pub fn input_matches(input: &str, path: &Path) -> bool {
    let Some(path) = path.to_str() else {
        // An unrepresentable path cannot be ruled out, so it counts as a match.
        return true;
    };
    let path = path.replace(std::path::MAIN_SEPARATOR, "/");
    let pattern = input
        .split('/')
        .filter(|segment| !matches!(*segment, "" | "."))
        .collect::<Vec<_>>()
        .join("/");
    if pattern.is_empty()
        || path
            .strip_prefix(&pattern)
            .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with('/'))
    {
        return true;
    }
    let mut expression = String::from("^(?:");
    let mut characters = pattern.chars().peekable();
    let mut segment_start = true;
    while let Some(character) = characters.next() {
        match character {
            '*' if characters.peek() == Some(&'*') => {
                while characters.peek() == Some(&'*') {
                    characters.next();
                }
                if segment_start && characters.peek() == Some(&'/') {
                    characters.next();
                    expression.push_str("(?:[^/]+/)*");
                    segment_start = true;
                    continue;
                } else if segment_start
                    && (characters.peek().is_none() || characters.clone().take(2).eq(['\\', '/']))
                {
                    // An escaped slash permits crossing directories but still must match.
                    expression.push_str(".*");
                } else {
                    expression.push_str("[^/]*");
                }
            }
            '*' => expression.push_str("[^/]*"),
            '?' => expression.push_str("[^/]"),
            '[' => {
                if !append_glob_class(&mut expression, &mut characters) {
                    return true;
                }
            }
            '\\' => {
                let Some(literal) = characters.next() else {
                    return true;
                };
                expression.push_str(&regex::escape(&literal.to_string()));
                segment_start = literal == '/';
                continue;
            }
            other => expression.push_str(&regex::escape(&other.to_string())),
        }
        segment_start = character == '/';
    }
    expression.push_str(")$");
    // A pattern this translation cannot express must not hide a change.
    regex::bytes::RegexBuilder::new(&expression)
        .unicode(false)
        .dot_matches_new_line(true)
        .build()
        .map_or(true, |matcher| matcher.is_match(path.as_bytes()))
}

fn append_glob_class(
    expression: &mut String,
    characters: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> bool {
    expression.push_str("[[");
    if matches!(characters.peek(), Some('!' | '^')) {
        characters.next();
        expression.push('^');
    }
    let mut has_member = false;
    while let Some(member) = characters.next() {
        match member {
            ']' if has_member => {
                expression.push_str("]&&[^/]]");
                return true;
            }
            '[' if characters.peek() == Some(&':') => {
                expression.push('[');
                for part in characters.by_ref() {
                    expression.push(part);
                    if part == ']' {
                        break;
                    }
                }
            }
            '\\' => match characters.next() {
                Some(literal) => expression.push_str(&regex::escape(&literal.to_string())),
                None => return false,
            },
            other => {
                if matches!(other, '[' | ']' | '^' | '&' | '~') {
                    expression.push('\\');
                }
                expression.push(other);
            }
        }
        has_member = true;
    }
    false
}

fn valid_digest(digest: &str) -> bool {
    (digest.len() == 40 || digest.len() == 64)
        && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn portable(path: &Path) -> Result<String> {
    Ok(path
        .to_str()
        .context("cache paths must be UTF-8")?
        .replace(std::path::MAIN_SEPARATOR, "/"))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::process::Command;

    use super::*;
    use crate::config::DiagnosticParser;

    fn repository() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        let status = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(directory.path())
            .status()
            .unwrap();
        assert!(status.success());
        directory
    }

    fn write(root: &Path, path: &str, contents: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn commit_fixture(root: &Path) {
        let commit = Command::new("git")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgSign=false",
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                "Fixture",
            ])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            commit.status.success(),
            "{}",
            String::from_utf8_lossy(&commit.stderr)
        );
    }

    fn invocation(root: &Path, inputs: &[&str]) -> Invocation {
        Invocation {
            id: "lint".to_owned(),
            name: "Lint".to_owned(),
            command: PathBuf::from("pnpm"),
            working_directory: root.to_path_buf(),
            args: vec!["run".to_owned(), "lint".to_owned()],
            env: BTreeMap::new(),
            parser: DiagnosticParser::Generic,
            required: true,
            install_hint: String::new(),
            timeout_seconds: None,
            max_output_bytes: None,
            requires_files: Vec::new(),
            outputs: Vec::new(),
            depends_on: Vec::new(),
            cache: Some(CacheSpec {
                inputs: inputs.iter().map(|input| (*input).to_owned()).collect(),
                config_files: Vec::new(),
            }),
        }
    }

    fn cache(root: &Path) -> TaskCache {
        TaskCache::new(root, root.join(DEFAULT_DIRECTORY))
    }

    #[test]
    fn failed_hash_writer_start_reaps_git_and_returns_a_key_error() {
        let directory = repository();
        let mut child = crate::git::isolated_command(directory.path())
            .args(["hash-object", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let error = start_hash_writer(&mut child, |_| {
            Err(io::Error::from(io::ErrorKind::WouldBlock))
        })
        .unwrap_err();

        assert_eq!(error.to_string(), "could not start Git hash input writer");
        assert_eq!(
            error.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(child.stdin.is_none());
        assert!(child.try_wait().unwrap().is_some());
    }

    #[test]
    fn existing_cache_directory_keeps_untracked_sources_visible() {
        let directory = repository();
        let root = directory.path();
        write(root, "src/example.js", "one");
        prepare_directory(root).unwrap();
        prepare_directory(&root.join("src")).unwrap();
        let inputs = cache(root).listed_inputs(&["src/".to_owned()]).unwrap();
        assert!(inputs.contains("src/example.js"));
    }

    #[test]
    fn an_existing_cache_without_its_ignore_file_is_ignored_again() {
        let directory = repository();
        let root = directory.path();
        let cache = cache(root);
        cache
            .store(&"a".repeat(40), "lint", "pnpm run lint", 1)
            .unwrap();
        let cache_directory = root.join(DEFAULT_DIRECTORY);
        let ignore = cache_directory.join(".gitignore");
        fs::remove_file(&ignore).unwrap();
        prepare_directory(&cache_directory).unwrap();
        assert_eq!(fs::read_to_string(&ignore).unwrap(), "*\n");
        let inputs = cache.listed_inputs(&[".".to_owned()]).unwrap();
        assert!(
            !inputs.iter().any(|path| path.starts_with(".quality/")),
            "{inputs:?}"
        );

        // A directory with anything else in it may hold sources, so it stays visible.
        fs::remove_file(&ignore).unwrap();
        write(&cache_directory, "notes.md", "mine");
        prepare_directory(&cache_directory).unwrap();
        assert!(!ignore.exists());
        fs::remove_file(cache_directory.join("notes.md")).unwrap();
        write(&cache_directory, "tasks/readme.json", "{}");
        prepare_directory(&cache_directory).unwrap();
        assert!(!ignore.exists());
        fs::remove_file(cache_directory.join("tasks/readme.json")).unwrap();

        // The marked ESLint directory counts only while it holds ESLint's cache.
        write(&cache_directory, "eslint/.cache_1", "{}");
        write(&cache_directory, "eslint/keep.txt", "mine");
        prepare_directory(&cache_directory).unwrap();
        assert!(!ignore.exists());
        fs::remove_file(cache_directory.join("eslint/keep.txt")).unwrap();
        prepare_directory(&cache_directory).unwrap();
        assert_eq!(fs::read_to_string(&ignore).unwrap(), "*\n");

        // So does the marked Tilde directory, while it holds Tilde's results.
        fs::remove_file(&ignore).unwrap();
        write(&cache_directory, "tilde/0123abcd.json", "{}");
        write(&cache_directory, "tilde/0123abcd.42.partial", "{}");
        write(&cache_directory, "tilde/keep.txt", "mine");
        prepare_directory(&cache_directory).unwrap();
        assert!(!ignore.exists());
        fs::remove_file(cache_directory.join("tilde/keep.txt")).unwrap();
        prepare_directory(&cache_directory).unwrap();
        assert_eq!(fs::read_to_string(&ignore).unwrap(), "*\n");
    }

    #[test]
    fn nested_project_keys_hash_the_project_file_even_with_a_matching_checkout_path() {
        let directory = repository();
        let root = directory.path();
        let project = root.join("packages/site");
        write(root, "src/a.ts", "checkout");
        write(&project, "src/a.ts", "first");
        let task = invocation(&project, &["src/"]);
        let cache = cache(&project);
        let first = cache.key(&task, &[]).unwrap();
        write(&project, "src/a.ts", "second");
        let second = cache.key(&task, &[]).unwrap();
        assert_ne!(first, second);
        fs::remove_file(root.join("src/a.ts")).unwrap();
        assert_eq!(second, cache.key(&task, &[]).unwrap());
    }

    #[test]
    fn keys_follow_nested_configuration_changes() {
        let directory = repository();
        let root = directory.path();
        let mut task = invocation(root, &["src/"]);
        task.cache.as_mut().unwrap().config_files = vec!["tsconfig.json".to_owned()];
        write(root, "packages/app/tsconfig.json", "{}");
        let key = cache(root).key(&task, &[]).unwrap();
        write(root, "packages/app/tsconfig.json", r#"{"strict":true}"#);
        assert_ne!(key, cache(root).key(&task, &[]).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn keys_follow_executable_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let directory = repository();
        let root = directory.path();
        write(root, "verify.sh", "#!/bin/sh\n");
        let script = root.join("verify.sh");
        let task = invocation(root, &["verify.sh"]);
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let key = cache(root).key(&task, &[]).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o644)).unwrap();
        assert_ne!(key, cache(root).key(&task, &[]).unwrap());
    }

    #[test]
    fn keys_follow_input_contents_commands_and_dependencies() {
        let directory = repository();
        let root = directory.path();
        write(root, "src/a.ts", "one");
        write(root, "docs/readme.md", "docs");
        let cache = cache(root);
        let base = cache.key(&invocation(root, &["src/"]), &[]).unwrap();
        assert_eq!(base, cache.key(&invocation(root, &["src/"]), &[]).unwrap());

        write(root, "docs/readme.md", "unrelated edit");
        assert_eq!(base, cache.key(&invocation(root, &["src/"]), &[]).unwrap());

        let mut other_args = invocation(root, &["src/"]);
        other_args.args.push("--fix".to_owned());
        assert_ne!(base, cache.key(&other_args, &[]).unwrap());
        assert_ne!(
            base,
            cache
                .key(&invocation(root, &["src/"]), &["dependency".to_owned()])
                .unwrap()
        );

        write(root, "src/a.ts", "two");
        let edited = cache.key(&invocation(root, &["src/"]), &[]).unwrap();
        assert_ne!(base, edited);
        write(root, "src/b.ts", "new file");
        let added = cache.key(&invocation(root, &["src/"]), &[]).unwrap();
        assert_ne!(edited, added);
        write(root, "src/a.ts", "one");
        fs::remove_file(root.join("src/b.ts")).unwrap();
        assert_eq!(base, cache.key(&invocation(root, &["src/"]), &[]).unwrap());
    }

    #[test]
    fn keys_ignore_untracked_build_output_and_include_pins_and_globs() {
        let directory = repository();
        let root = directory.path();
        write(root, ".gitignore", "dist/\n");
        write(root, "src/a.ts", "one");
        write(root, "src/a.css", "style");
        let cache = cache(root);
        let whole = cache.key(&invocation(root, &["."]), &[]).unwrap();
        let typescript = cache.key(&invocation(root, &["src/**/*.ts"]), &[]).unwrap();

        write(root, "dist/out.js", "generated");
        cache
            .store("0".repeat(40).as_str(), "lint", "pnpm run lint", 1)
            .unwrap();
        assert_eq!(whole, cache.key(&invocation(root, &["."]), &[]).unwrap());

        write(root, "src/a.css", "changed style");
        assert_eq!(
            typescript,
            cache.key(&invocation(root, &["src/**/*.ts"]), &[]).unwrap()
        );
        assert_ne!(whole, cache.key(&invocation(root, &["."]), &[]).unwrap());

        write(root, "pnpm-lock.yaml", "lockfileVersion: 9");
        assert_ne!(
            typescript,
            cache.key(&invocation(root, &["src/**/*.ts"]), &[]).unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn escaped_input_prefixes_cannot_hide_directory_symlinks() {
        let directory = repository();
        let external = tempfile::tempdir().unwrap();
        let root = directory.path();
        write(external.path(), "example.ts", "content");
        std::os::unix::fs::symlink(external.path(), root.join("src")).unwrap();
        let error = cache(root)
            .key(&invocation(root, &[r"src\/**/*.ts"]), &[])
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("input scope overlaps directory src")
        );
    }

    #[cfg(unix)]
    #[test]
    fn ignored_symlinks_in_declared_inputs_disable_caching_without_walking_ignored_trees() {
        let directory = repository();
        let external = tempfile::tempdir().unwrap();
        let root = directory.path();
        write(external.path(), "example.ts", "content");
        write(root, ".gitignore", "node_modules/\nsrc/*.link\nsrc/build\n");
        write(root, "src/main.ts", "content");
        let cache = cache(root);
        let all_inputs = invocation(root, &["."]);
        let baseline = cache.key(&all_inputs, &[]).unwrap();
        fs::create_dir_all(root.join("node_modules/vendor")).unwrap();
        std::os::unix::fs::symlink(
            external.path().join("example.ts"),
            root.join("node_modules/vendor/check.link"),
        )
        .unwrap();
        assert_eq!(baseline, cache.key(&all_inputs, &[]).unwrap());
        assert!(
            cache
                .key(&invocation(root, &["node_modules/vendor/check.link"]), &[])
                .is_err()
        );

        std::os::unix::fs::symlink(
            external.path().join("example.ts"),
            root.join("src/check.link"),
        )
        .unwrap();
        assert!(
            cache
                .key(&invocation(root, &["src/check.link"]), &[])
                .is_err()
        );
        assert!(
            cache
                .key(&invocation(root, &["src/**/*.link"]), &[])
                .is_err()
        );
        assert!(cache.key(&invocation(root, &["src/**/*.ts"]), &[]).is_ok());

        std::os::unix::fs::symlink(external.path(), root.join("src/build")).unwrap();
        assert!(
            cache
                .key(&invocation(root, &["src/build/**/*.ts"]), &[])
                .is_err()
        );
        assert!(cache.key(&invocation(root, &["src/**/*.ts"]), &[]).is_err());
    }

    #[test]
    fn input_prefixes_normalize_segments_without_consuming_escapes() {
        assert_eq!(
            input_prefixes(&[
                "./src//./deep/**/*.ts".to_owned(),
                r"src\/**/*.ts".to_owned()
            ]),
            [PathBuf::from("src/deep"), PathBuf::new()]
        );
    }

    #[test]
    fn nested_input_globs_select_dirty_submodules_without_caching() {
        let directory = repository();
        let submodule = repository();
        let root = directory.path();
        write(submodule.path(), "src/example.ts", "content");
        assert!(
            Command::new("git")
                .args(["add", "src/example.ts"])
                .current_dir(submodule.path())
                .status()
                .unwrap()
                .success()
        );
        commit_fixture(submodule.path());
        let added = Command::new("git")
            .args([
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "--quiet",
            ])
            .arg(submodule.path())
            .arg("vendor")
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            added.status.success(),
            "{}",
            String::from_utf8_lossy(&added.stderr)
        );
        commit_fixture(root);
        write(root, "vendor/src/example.ts", "changed contents");
        let changes = crate::changes::discover(root, "HEAD").unwrap();
        assert_eq!(changes.files, [PathBuf::from("vendor")]);
        let cache = cache(root);
        let error = cache
            .key(&invocation(root, &["vendor/src/**/*.ts"]), &[])
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("input scope overlaps directory vendor")
        );
        assert!(cache.key(&invocation(root, &["src/**/*.ts"]), &[]).is_ok());

        let task = yaml_serde::from_str("command: pnpm\ninputs: [vendor/src/**/*.ts]\n").unwrap();
        let project = crate::project::Project::discover(root).unwrap();
        assert!(
            crate::tools::task_invocation(
                "lint",
                &task,
                &project,
                crate::runner::Operation::Check,
                Some(&changes),
            )
            .is_some()
        );
    }

    #[test]
    fn nested_input_globs_select_removed_or_replaced_gitlinks() {
        let directory = repository();
        let root = directory.path();
        write(root, "project/README.md", "fixture");
        let run_git = |args: &[&str]| {
            let output = crate::git::output(root, args).unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        };
        run_git(&["add", "project/README.md"]);
        commit_fixture(root);
        let revision = run_git(&["rev-parse", "HEAD"]);
        let gitlink = format!("160000,{},project/vendor", revision.trim());
        run_git(&["update-index", "--add", "--cacheinfo", &gitlink]);
        commit_fixture(root);
        let base = run_git(&["rev-parse", "HEAD"]);
        let project = crate::project::Project::discover(&root.join("project")).unwrap();
        let task = yaml_serde::from_str("command: pnpm\ninputs: [vendor/src/**/*.ts]\n").unwrap();
        let check_changes = |base, deleted| {
            let changes = crate::changes::discover(&project.root, base).unwrap();
            assert_eq!(changes.files, [PathBuf::from("vendor")]);
            assert!(changes.linked_inputs.contains(Path::new("vendor")));
            assert_eq!(changes.is_deleted(Path::new("vendor")), deleted);
            assert!(
                crate::tools::task_invocation(
                    "lint",
                    &task,
                    &project,
                    crate::runner::Operation::Check,
                    Some(&changes),
                )
                .is_some()
            );
        };

        run_git(&["update-index", "--force-remove", "project/vendor"]);
        check_changes("HEAD", true);
        commit_fixture(root);
        check_changes(base.trim(), true);

        write(root, "project/vendor", "replacement");
        run_git(&["add", "project/vendor"]);
        check_changes(base.trim(), false);
        commit_fixture(root);
        check_changes(base.trim(), false);
    }

    #[test]
    fn deleted_tracked_inputs_change_the_key() {
        let directory = repository();
        let root = directory.path();
        write(root, "src/a.ts", "one");
        write(root, "src/b.ts", "two");
        let status = Command::new("git")
            .args(["add", "."])
            .current_dir(root)
            .status()
            .unwrap();
        assert!(status.success());
        let cache = cache(root);
        let before = cache.key(&invocation(root, &["src"]), &[]).unwrap();
        fs::remove_file(root.join("src/b.ts")).unwrap();
        assert_ne!(before, cache.key(&invocation(root, &["src"]), &[]).unwrap());
    }

    #[test]
    fn invocations_without_inputs_or_outside_git_have_no_key() {
        let repository = repository();
        let mut without_inputs = invocation(repository.path(), &["src"]);
        without_inputs.cache = None;
        assert!(cache(repository.path()).key(&without_inputs, &[]).is_err());

        let plain = tempfile::tempdir().unwrap();
        write(plain.path(), "src/a.ts", "one");
        let key = Command::new("git")
            .args(["rev-parse", "--is-inside-work-tree"])
            .current_dir(plain.path())
            .output()
            .unwrap();
        if !key.status.success() {
            assert!(
                cache(plain.path())
                    .key(&invocation(plain.path(), &["src"]), &[])
                    .is_err()
            );
        }
    }

    #[test]
    fn inputs_match_changed_paths_like_git_glob_pathspecs() {
        let directory = repository();
        let root = directory.path();
        let paths = [
            "src/a.ts",
            "src/deep/b.ts",
            "src/deep/c.css",
            "src-old/a.ts",
            "docs/guide.md",
            "a.ts",
            "packages/app/src/x.ts",
            "weird[1].ts",
            "weird1.ts",
            "literal[1]/entry.ts",
            "literal1/entry.ts",
            "x1.ts",
            "xa.ts",
            "src/\u{e9}.ts",
        ];
        for path in paths {
            write(root, path, "content");
        }
        let cache = cache(root);
        for input in [
            "src",
            "src/",
            "./src",
            "./src//./deep",
            ".",
            "src/**/*.ts",
            "src/***/a.ts",
            "src/***/b.ts",
            r"src\/**/a.ts",
            r"src\/**/b.ts",
            r"src/**\/a.ts",
            r"src/**\/b.ts",
            r"src\/**\/b.ts",
            "**/*.ts",
            "*.ts",
            "src/*.ts",
            "src/**",
            "packages/*/src",
            "docs/guide.md",
            "docs/guide",
            "x[0-9].ts",
            "x[!0-9].ts",
            "x[[:digit:]].ts",
            "x[[:alpha:]_].ts",
            "x[![:digit:]].ts",
            "weird[1].ts",
            r"weird\[1\].ts",
            "literal[1]",
            "src/??.ts",
            "src/\u{e9}.ts",
            "s?c",
            "**/deep",
            "src/**/deep/*.css",
        ] {
            let listed = cache.listed_inputs(&[input.to_owned()]).unwrap();
            for path in paths {
                assert_eq!(
                    input_matches(input, Path::new(path)),
                    listed.contains(path),
                    "input {input:?} against {path:?}"
                );
            }
        }
        // Deleted paths are matched the same way, without Git listing them.
        assert!(input_matches("src/", Path::new("src/removed.ts")));
        assert!(input_matches("removed[1].ts", Path::new("removed[1].ts")));
        assert!(!input_matches("src/", Path::new("source/removed.ts")));
    }

    #[test]
    fn pinned_files_are_recognized_at_the_root_and_in_the_task_directory() {
        let workspace = Path::new("apps/site");
        assert!(is_pinned_file(Path::new("pnpm-lock.yaml"), workspace));
        assert!(is_pinned_file(
            Path::new("apps/site/package.json"),
            workspace
        ));
        assert!(is_pinned_file(Path::new(".node-version"), Path::new("")));
        assert!(!is_pinned_file(
            Path::new("apps/other/package.json"),
            workspace
        ));
        assert!(!is_pinned_file(Path::new("src/package.json.ts"), workspace));
    }

    #[test]
    fn entries_round_trip_and_reject_other_tools_or_damage() {
        let directory = repository();
        let root = directory.path();
        let cache = cache(root);
        let key = "a".repeat(40);
        assert!(cache.lookup(&key, "lint").is_none());
        cache.store(&key, "lint", "pnpm run lint", 1234).unwrap();
        assert_eq!(cache.lookup(&key, "lint").unwrap().duration_ms, 1234);
        assert!(cache.lookup(&key, "test").is_none());
        assert_eq!(
            fs::read_to_string(root.join(".quality/cache/.gitignore")).unwrap(),
            "*\n"
        );
        fs::write(cache.entry_path(&key), "{").unwrap();
        assert!(cache.lookup(&key, "lint").is_none());
    }

    fn aged(cache: &TaskCache, key: &str, now: std::time::SystemTime, days: u64) {
        cache.store(key, "lint", "pnpm run lint", 1).unwrap();
        let file = fs::OpenOptions::new()
            .write(true)
            .open(cache.entry_path(key))
            .unwrap();
        file.set_modified(now - std::time::Duration::from_secs(days * 86_400))
            .unwrap();
    }

    #[test]
    fn pruning_removes_expired_then_least_recently_used_results() {
        let directory = repository();
        let root = directory.path();
        let cache = cache(root);
        let now = std::time::SystemTime::now();
        let day = std::time::Duration::from_secs(86_400);
        let keys: Vec<String> = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|letter| letter.repeat(40))
            .collect();
        for (key, days) in keys.iter().zip([1, 2, 3, 40, 50]) {
            aged(&cache, key, now, days);
        }
        let cache_directory = root.join(DEFAULT_DIRECTORY);

        let preview = prune(&cache_directory, day * 30, 2, true, now).unwrap();
        assert_eq!(
            preview,
            PruneOutcome {
                removed: 3,
                kept: 2
            }
        );
        assert!(keys.iter().all(|key| cache.entry_path(key).exists()));

        // Reusing a result refreshes it, so it outlives a newer unused one.
        assert!(cache.lookup(&keys[3], "lint").is_some());
        let outcome = prune(&cache_directory, day * 30, 2, false, now + day).unwrap();
        assert_eq!(
            outcome,
            PruneOutcome {
                removed: 3,
                kept: 2
            }
        );
        let survivors: Vec<_> = keys
            .iter()
            .filter(|key| cache.entry_path(key).exists())
            .collect();
        assert_eq!(survivors, [&keys[0], &keys[3]]);
        assert!(cache_directory.join(".gitignore").exists());

        let nothing = prune(&root.join("missing"), day, 1, false, now).unwrap();
        assert_eq!(
            nothing,
            PruneOutcome {
                removed: 0,
                kept: 0
            }
        );
    }

    #[test]
    fn clearing_removes_only_the_directories_quality_creates() {
        let directory = repository();
        let root = directory.path();
        let cache = cache(root);
        cache
            .store(&"a".repeat(40), "lint", "pnpm run lint", 1)
            .unwrap();
        let cache_directory = root.join(DEFAULT_DIRECTORY);
        write(&cache_directory, "eslint/.cache_1", "{}");
        write(&cache_directory, "eslint/keep.txt", "mine");
        write(&cache_directory, "tilde/0123abcd.json", "{}");
        write(&cache_directory, "tilde/0123abcd.42.partial", "{}");
        write(&cache_directory, "tilde/keep.txt", "mine");
        write(&cache_directory, "tasks/readme.json", "{}");
        write(&cache_directory, "unrelated/keep.txt", "mine");

        let removed = clear(&cache_directory).unwrap();
        assert_eq!(removed.len(), 4);
        assert!(!cache.entry_path(&"a".repeat(40)).exists());
        assert!(!cache_directory.join("eslint/.cache_1").exists());
        assert!(cache_directory.join("eslint/keep.txt").exists());
        assert!(!cache_directory.join("tilde/0123abcd.json").exists());
        assert!(!cache_directory.join("tilde/0123abcd.42.partial").exists());
        assert!(cache_directory.join("tilde/keep.txt").exists());
        assert!(cache_directory.join("tilde/.quality-tilde-owner").exists());
        assert!(cache_directory.join("tasks/readme.json").exists());
        assert!(cache_directory.join("unrelated/keep.txt").exists());
        assert!(cache_directory.join(".gitignore").exists());
        assert!(clear(&cache_directory).unwrap().is_empty());
    }

    #[test]
    fn clearing_leaves_adapter_directories_that_quality_did_not_create() {
        let directory = tempfile::tempdir().unwrap();
        let cache_directory = directory.path();
        // A configured cache directory may point at files of the project's own.
        write(cache_directory, "tilde/results.json", "{}");
        write(cache_directory, "eslint/.cache_1", "{}");

        assert!(clear(cache_directory).unwrap().is_empty());
        assert!(cache_directory.join("tilde/results.json").exists());
        assert!(cache_directory.join("eslint/.cache_1").exists());
    }

    #[test]
    fn directory_resolution_prefers_configuration_over_the_default() {
        let root = Path::new("/repository");
        let configured = CacheConfig {
            enabled: true,
            directory: Some(PathBuf::from(".cache/quality")),
        };
        if std::env::var_os(DIRECTORY_VARIABLE).is_none() {
            assert_eq!(
                resolve_directory(root, &CacheConfig::default()),
                root.join(".quality/cache")
            );
            assert_eq!(
                resolve_directory(root, &configured),
                root.join(".cache/quality")
            );
        }
    }
}
