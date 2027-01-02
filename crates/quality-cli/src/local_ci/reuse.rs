//! Reusing a pre-push step's pass when the same step runs again on identical inputs.
//!
//! A pass is evidence only for this clone: records live in the Git directory, which Git never
//! transfers and a CI checkout never restores, and CI runs neither read nor write them. A record
//! binds the Quality release, platform, cache salt, the step's configuration, every inherited
//! environment variable, the resolved toolchain, the checked-out commit with a clean work tree,
//! the metadata of ignored files, every ref, and Git's exact push input. It expires after
//! [`FRESH_FOR`], and a failure or a changed checkout removes it.
//!
//! Only a SHA-256 digest of these inputs is stored, never the variables themselves. The toolchain
//! is identified from files alone: the executables the step resolves on `PATH`, rustup's
//! settings and toolchains, Cargo configuration, the rustfmt or Clippy configuration that `cargo
//! fmt` or `cargo clippy` finds outside the commit, Go's environment file, the selected Xcode and
//! the record of the last package install. No tool runs to find it. When the toolchain cannot be known
//! that way, such as behind a version manager's shim, the step always runs. A step also always
//! runs when its sources can name a path the commit does not hold: a Cargo manifest or
//! configuration path, a Go `replace` directory, workspace or alternate `go.mod`, a Swift package
//! path or local URL, or a `file:`, `link:` or `portal:` package source.
//!
//! A step that declares `inputs` opts in to reuse across commits. Its key binds the index
//! entries its inputs select and the ignored files among them instead of the commit, refs and
//! push input. Everything else still applies, and the step always runs when its inputs leave out
//! a manifest, lockfile or configuration file its tool reads, or when the hook exposes the push
//! range. The declaration asserts that the step reads nothing else from the repository.
//!
//! A pre-commit step takes part only when it declares `inputs`, and its key is the one pre-push
//! computes, so each hook can reuse the other's pass. Staged changes are allowed there, but the
//! work tree must match the index entirely: every status entry is a staged addition,
//! modification, deletion or type change with nothing unstaged, and no entry is hidden.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{LocalCiStatus, LocalCiStepResult, RunMode, pre_push};
use crate::config::{Config, HookStepConfig};
use crate::tools::{CLIPPY_CONFIG, RUSTFMT_CONFIG};

const SCHEMA_VERSION: u8 = 2;
/// Bound how long a pass remains valid even with the same commit and toolchain.
const FRESH_FOR: Duration = Duration::from_secs(60 * 60);
/// Files that each package manager rewrites on every install.
const INSTALL_STATE: [&str; 7] = [
    "node_modules/.modules.yaml",
    "node_modules/.pnpm/lock.yaml",
    "node_modules/.package-lock.json",
    "node_modules/.yarn-state.yml",
    "node_modules/.yarn-integrity",
    ".pnp.cjs",
    ".yarn/install-state.gz",
];
/// Bound the ignored entries a key walks; more decline reuse instead of scanning on.
const IGNORED_LIMIT: usize = 10_000;
const PACKAGE_MANAGERS: [&str; 4] = ["pnpm", "npm", "yarn", "bun"];
const NODE_TOOLS: [&str; 5] = ["tsc", "eslint", "biome", "pawl", "vitest"];
/// The executables a toolchain provides that `cargo test`, `check`, `fmt` and `clippy` run.
const RUST_COMPONENTS: [&str; 6] = [
    "rustc",
    "cargo",
    "cargo-fmt",
    "rustfmt",
    "cargo-clippy",
    "clippy-driver",
];

/// Keep only the facts needed after resolving a direct command or package script.
pub(super) struct SourceCheck {
    tool: String,
    rust_config: &'static [&'static str],
}

pub(super) struct Reuse {
    root: PathBuf,
    directory: PathBuf,
    /// Whether recorded passes may serve this run. A focused `--step` run only records.
    lookup: bool,
    /// Git's push input, or `None` when the steps receive none.
    push: Option<Vec<u8>>,
    /// The environment the steps inherit, read once so that every key of a run agrees.
    environment: BTreeMap<OsString, OsString>,
    /// Whether steps receive the push range, which differs on every commit.
    push_range: bool,
    /// Whether this is a pre-commit run, where only steps with declared inputs take part and
    /// the index, not the commit, must match the work tree.
    staged: bool,
}

/// Why a step runs when Git or the file system cannot answer a question its key needs.
const UNREADABLE: &str = "Git or the file system could not describe the checkout";
/// Variables that would change how Git reads the `:(glob)` pathspecs of declared inputs.
const PATHSPEC_VARIABLES: [&str; 4] = [
    "GIT_LITERAL_PATHSPECS",
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
];

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema_version: u8,
    quality_version: String,
    key: String,
    recorded_at_unix_ms: u128,
}

impl Reuse {
    /// Reuse for a pre-push run, or a pre-commit run with a step that declares inputs, outside
    /// CI whose cache is enabled, or `None`.
    pub(super) fn prepare(
        root: &Path,
        config: &Config,
        hook_name: &str,
        mode: &RunMode,
        input: &pre_push::HookInput,
    ) -> Option<Self> {
        let staged = hook_name == "pre-commit";
        let hook = config.hooks.get(hook_name);
        if !(hook_name == "pre-push" || staged)
            // An ordinary pre-commit hook does no extra work.
            || (staged
                && !hook.is_some_and(|hook| hook.steps.iter().any(|step| !step.inputs.is_empty())))
            || !config.cache.enabled
            || std::env::var_os("GITHUB_ACTIONS").is_some()
            || std::env::var_os("CI").is_some_and(|value| !value.is_empty())
            // A temporary index is not what `status` compares the checkout with.
            || crate::git::hook_temporary_index(root).is_some()
        {
            return None;
        }
        let directory = git_stdout(root, &["rev-parse", "--git-path", "quality/passes"])
            .and_then(|path| String::from_utf8(path).ok())
            .map(|path| path.trim_end().to_owned())
            .filter(|path| !path.is_empty())?;
        Some(Self {
            root: root.to_path_buf(),
            directory: root.join(directory),
            lookup: matches!(mode, RunMode::Hook | RunMode::Local { step: None }),
            push: input.records()?,
            environment: inherited(std::env::vars_os()),
            push_range: !staged && hook.is_some_and(|hook| hook.expose_push_range),
            staged,
        })
    }

    /// Whether `step` takes part in reuse at all. A pre-commit step without declared inputs
    /// always runs, without a key or a reason on its progress line.
    pub(super) fn applies(&self, step: &HookStepConfig) -> bool {
        !self.staged || !step.inputs.is_empty()
    }

    /// The key of a step on the current checkout, or `None` when its pass must not be reused.
    pub(super) fn key(&self, step: &HookStepConfig, hook_args: &[OsString]) -> Option<String> {
        self.explain(step, hook_args).ok()
    }

    /// The key of a step on the current checkout, or why its pass must not be reused.
    pub(super) fn explain(
        &self,
        step: &HookStepConfig,
        hook_args: &[OsString],
    ) -> Result<String, String> {
        if !self.applies(step) {
            return Err("a pre-commit step is reused only with declared inputs".to_owned());
        }
        let check = reusable_tool(&self.root, step).ok_or_else(|| ineligible(step))?;
        let toolchain = self
            .toolchain(step, &check.tool, check.rust_config)
            .ok_or("its toolchain or a dependency source cannot be identified from files alone")?;
        let head = if self.staged {
            if !index_matches_work_tree(&self.root).ok_or(UNREADABLE)? {
                return Err(
                    "the work tree differs from the index, or the index has conflicts or hidden entries"
                        .to_owned(),
                );
            }
            None
        } else {
            Some(
                pre_push::clean_head(&self.root)
                    .ok_or("the checkout has uncommitted, untracked or hidden changes")?,
            )
        };
        // A clean status says nothing about what a tracked symlink's target holds, or about
        // ignored files inside a tracked gitlink.
        reject_tracked_links(&self.root)?;
        let declared = if step.inputs.is_empty() {
            None
        } else {
            Some(self.declared(step, &check.tool, check.rust_config)?)
        };
        let pathspecs = declared
            .as_ref()
            .map_or(&[][..], |(_, pathspecs)| pathspecs.as_slice());
        let ignored = self.ignored(pathspecs)?;
        let passed_args = if step.pass_hook_args { hook_args } else { &[] };
        let mut hasher = Sha256::new();
        let mut field = |name: &str, value: &[u8]| {
            hasher.update(name.as_bytes());
            hasher.update([0u8]);
            hasher.update((value.len() as u64).to_le_bytes());
            hasher.update(value);
        };
        field("schema", &[SCHEMA_VERSION]);
        field("quality", env!("CARGO_PKG_VERSION").as_bytes());
        field("platform", std::env::consts::OS.as_bytes());
        field("architecture", std::env::consts::ARCH.as_bytes());
        for (name, value) in &self.environment {
            if declared.is_some()
                && super::step::EVENT_VARIABLES
                    .iter()
                    .any(|var| name == OsStr::new(var))
            {
                continue;
            }
            field("name", name.as_encoded_bytes());
            field("value", value.as_encoded_bytes());
        }
        field("toolchain", &toolchain);
        let configuration = serde_json::to_string(step).map_err(|error| error.to_string())?;
        field("step", configuration.as_bytes());
        field("args", format!("{passed_args:?}").as_bytes());
        if let Some((entries, _)) = &declared {
            // Only what the inputs select, so another commit with the same inputs matches.
            field("inputs", entries);
            field("ignored", &ignored);
        } else {
            // Only pre-push reaches here: a staged run always has declared inputs.
            let head = head.ok_or(UNREADABLE)?;
            // Steps can read the branch, tags or remote-tracking refs, such as a merge base.
            let symbolic = git_stdout(&self.root, &["rev-parse", "--symbolic-full-name", "HEAD"])
                .ok_or(UNREADABLE)?;
            let refs = git_stdout(&self.root, &["show-ref", "--head"]).ok_or(UNREADABLE)?;
            field("head", head.as_bytes());
            field("symbolic", &symbolic);
            field("refs", &refs);
            field("ignored", &ignored);
            match &self.push {
                Some(records) => field("push", records),
                None => field("no-push", &[]),
            }
        }
        Ok(hex(&hasher.finalize()))
    }

    /// The index entries a step's declared inputs select and the pathspecs that select them, or
    /// why they cannot stand in for the commit.
    fn declared(
        &self,
        step: &HookStepConfig,
        tool: &str,
        configuration: &[&str],
    ) -> Result<(Vec<u8>, Vec<String>), String> {
        if self.push_range {
            return Err(
                "the hook exposes the push range, which differs on every commit".to_owned(),
            );
        }
        let mut pathspecs = Vec::with_capacity(step.inputs.len());
        for input in &step.inputs {
            crate::config::validate_input("inputs", input).map_err(|error| error.to_string())?;
            pathspecs.push(format!(":(glob){}", input.trim_end_matches('/')));
        }
        // The work tree matches the index, so the index holds exactly what the step reads.
        let mut args = vec!["ls-files", "--stage", "-z", "--"];
        args.extend(pathspecs.iter().map(String::as_str));
        let entries = pathspec_stdout(&self.root, &args).ok_or(UNREADABLE)?;
        let mut selected = BTreeSet::new();
        for entry in entries
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
        {
            let tab = entry
                .iter()
                .position(|byte| *byte == b'\t')
                .ok_or(UNREADABLE)?;
            let path = std::str::from_utf8(&entry[tab + 1..]).map_err(|_| UNREADABLE)?;
            selected.insert(path.to_owned());
        }
        if selected.is_empty() {
            return Err("its declared inputs select no tracked file".to_owned());
        }
        let node = step
            .command
            .to_str()
            .is_some_and(|program| PACKAGE_MANAGERS.contains(&program))
            || NODE_TOOLS.contains(&tool);
        let tracked = tracked_files(&self.root).ok_or(UNREADABLE)?;
        if let Some(missing) = tracked
            .iter()
            .find(|path| !selected.contains(*path) && always_read(tool, configuration, node, path))
        {
            return Err(format!(
                "its declared inputs leave out `{missing}`, which `{tool}` reads"
            ));
        }
        Ok((entries, pathspecs))
    }

    /// How long ago a still-fresh pass was recorded under `key`.
    #[cfg(test)]
    fn lookup(&self, key: &str) -> Option<u128> {
        self.recorded(key).ok()
    }

    /// How long ago a still-fresh pass was recorded under `key`, or why none can serve.
    pub(super) fn recorded(&self, key: &str) -> Result<u128, &'static str> {
        if !self.lookup {
            return Err("a focused `--step` run always runs its step");
        }
        let path = self.path(key);
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            return Err("no pass is recorded for the same inputs, toolchain and configuration");
        };
        let record = metadata
            .is_file()
            .then(|| fs::read(&path).ok())
            .flatten()
            .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok())
            .filter(|record| {
                record.schema_version == SCHEMA_VERSION
                    && record.quality_version == env!("CARGO_PKG_VERSION")
                    && record.key == key
            })
            .ok_or("the recorded pass is damaged or from another Quality release")?;
        let age = now_ms()
            .checked_sub(record.recorded_at_unix_ms)
            .ok_or("the recorded pass has a time in the future")?;
        if age > FRESH_FOR.as_millis() {
            return Err("the recorded pass is more than an hour old");
        }
        Ok(age)
    }

    /// Records a pass whose checkout held while it ran, and forgets the key otherwise.
    pub(super) fn settle(
        &self,
        key: &str,
        step: &HookStepConfig,
        hook_args: &[OsString],
        result: &LocalCiStepResult,
    ) {
        let path = self.path(key);
        if result.status != LocalCiStatus::Passed
            || self.key(step, hook_args).as_deref() != Some(key)
        {
            let _ = fs::remove_file(&path);
            return;
        }
        let record = Record {
            schema_version: SCHEMA_VERSION,
            quality_version: env!("CARGO_PKG_VERSION").to_owned(),
            key: key.to_owned(),
            recorded_at_unix_ms: now_ms(),
        };
        let written = fs::create_dir_all(&self.directory)
            .map_err(anyhow::Error::from)
            .and_then(|()| Ok(serde_json::to_vec_pretty(&record)?))
            .and_then(|bytes| crate::atomic::write(&path, &bytes));
        if let Err(error) = written {
            eprintln!(
                "Warning: could not record the pass of `{}`: {error:#}",
                result.name
            );
        }
        self.prune();
    }

    fn path(&self, key: &str) -> PathBuf {
        self.directory.join(format!("{key}.json"))
    }

    /// Removes expired records. Files that are not records are left alone.
    fn prune(&self) {
        let Ok(listing) = fs::read_dir(&self.directory) else {
            return;
        };
        for entry in listing.flatten() {
            let path = entry.path();
            let record = path
                .extension()
                .is_some_and(|extension| extension == "json")
                && path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| {
                        stem.len() == 64 && stem.bytes().all(|byte| byte.is_ascii_hexdigit())
                    });
            let expired = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age > FRESH_FOR);
            if record && expired && entry.file_type().is_ok_and(|kind| kind.is_file()) {
                let _ = fs::remove_file(path);
            }
        }
    }

    /// A clean status says nothing about ignored files, which any tool can read, such as a
    /// fixture or a file `include_str!` embeds. Binds the path and metadata of each one, also
    /// inside ignored directories, but never its contents, and declines on a symlink or beyond
    /// [`IGNORED_LIMIT`]. Generated directories can contain inputs too. Non-empty `pathspecs`
    /// limit this to the ignored files among a step's declared inputs.
    fn ignored(&self, pathspecs: &[String]) -> Result<Vec<u8>, String> {
        let too_many = || {
            let hint = if pathspecs.is_empty() {
                ". Declare `inputs` to narrow the scan"
            } else {
                ""
            };
            format!("more than {IGNORED_LIMIT} ignored entries match this step{hint}")
        };
        let mut args = vec![
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ];
        let listing = if pathspecs.is_empty() {
            git_stdout(&self.root, &args)
        } else {
            args.push("--");
            args.extend(pathspecs.iter().map(String::as_str));
            pathspec_stdout(&self.root, &args)
        }
        .ok_or(UNREADABLE)?;
        let mut out = Vec::new();
        let mut pending = Vec::new();
        for path in listing
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
        {
            let path = std::str::from_utf8(path).map_err(|_| UNREADABLE)?;
            pending.push(PathBuf::from(path.trim_end_matches('/')));
            if pending.len() > IGNORED_LIMIT {
                return Err(too_many());
            }
        }
        let mut walked = 0;
        while let Some(path) = pending.pop() {
            walked += 1;
            if walked > IGNORED_LIMIT {
                return Err(too_many());
            }
            let full = self.root.join(&path);
            let metadata = fs::symlink_metadata(&full).map_err(|_| UNREADABLE)?;
            // Never echo the path: it is untracked and may be local or private.
            if metadata.file_type().is_symlink() {
                return Err("an ignored path is a symlink".to_owned());
            }
            entry(&mut out, "path", path.as_os_str().as_encoded_bytes());
            stat(&mut out, &metadata).ok_or(UNREADABLE)?;
            if metadata.is_dir() {
                let mut names = fs::read_dir(&full)
                    .map_err(|_| UNREADABLE)?
                    .take(IGNORED_LIMIT + 1 - walked - pending.len())
                    .map(|item| item.map(|item| item.file_name()))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| UNREADABLE)?;
                if walked + pending.len() + names.len() > IGNORED_LIMIT {
                    return Err(too_many());
                }
                names.sort();
                pending.extend(names.into_iter().rev().map(|name| path.join(name)));
            }
        }
        Ok(out)
    }

    fn variable(&self, name: &str) -> Option<&OsStr> {
        self.environment
            .get(OsStr::new(name))
            .map(OsString::as_os_str)
    }

    fn directory_variable(&self, name: &str) -> Option<PathBuf> {
        self.variable(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }

    fn home(&self) -> Option<PathBuf> {
        self.directory_variable("HOME")
            .or_else(|| self.directory_variable("USERPROFILE"))
    }

    /// What decides which toolchain a step's `tool` is and, for Cargo, the driver
    /// `configuration` it reads, or `None` when that cannot be known from files.
    fn toolchain(
        &self,
        step: &HookStepConfig,
        tool: &str,
        configuration: &[&str],
    ) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        let (_, command) = self.locate(&step.command)??;
        entry(&mut out, "command", &command);
        let tool_path = match self.locate(Path::new(tool))? {
            Some((path, identity)) => {
                entry(&mut out, "tool", &identity);
                Some(path)
            }
            None => {
                entry(&mut out, "tool", &[0]);
                None
            }
        };
        match tool {
            "cargo" => self.rust(&mut out, configuration)?,
            "go" => self.go(&mut out)?,
            "swift" => {
                self.swift(&mut out, tool_path.as_deref()?)?;
                self.swift_sources()?;
            }
            _ => {}
        }
        let package_manager = step
            .command
            .to_str()
            .is_some_and(|program| PACKAGE_MANAGERS.contains(&program));
        if package_manager || NODE_TOOLS.contains(&tool) {
            self.node(&mut out)?;
        }
        Some(out)
    }

    /// The executable `program` resolves to and its identity, `Some(None)` when there is none,
    /// or `None` when that cannot be known, such as for a version manager's shim.
    fn locate(&self, program: &Path) -> Option<Option<(PathBuf, Vec<u8>)>> {
        let Some(path) = self.resolve(program)? else {
            return Some(None);
        };
        if shim(&path) {
            return None;
        }
        let identity = identity(&path)?;
        Some(Some((path, identity)))
    }

    fn resolve(&self, program: &Path) -> Option<Option<PathBuf>> {
        if program.has_root() || program.components().count() != 1 {
            let path = self.root.join(program);
            return Some(executable(&path).then_some(path));
        }
        for directory in std::env::split_paths(self.variable("PATH").unwrap_or_default()) {
            // A relative or empty entry depends on the directory the lookup happens in.
            if directory.is_relative() {
                return None;
            }
            let found = self
                .candidates(directory.join(program))
                .into_iter()
                .find(|candidate| executable(candidate));
            if found.is_some() {
                return Some(found);
            }
        }
        Some(None)
    }

    fn candidates(&self, path: PathBuf) -> Vec<PathBuf> {
        if !cfg!(windows) || path.extension().is_some() {
            return vec![path];
        }
        self.variable("PATHEXT")
            .and_then(OsStr::to_str)
            .unwrap_or(".COM;.EXE;.BAT;.CMD")
            .split(';')
            .filter(|extension| !extension.is_empty())
            .map(|extension| {
                let mut candidate = path.clone().into_os_string();
                candidate.push(extension);
                PathBuf::from(candidate)
            })
            .collect()
    }

    /// Rustup picks the toolchain from its settings, override files and the environment, and
    /// Cargo adds flags from configuration files in every parent directory and its home.
    /// rustfmt and Clippy read their own `configuration`, which [`Self::rust_configuration`]
    /// binds.
    fn rust(&self, out: &mut Vec<u8>, configuration: &[&str]) -> Option<()> {
        for variable in [
            "RUSTC",
            "RUSTC_WRAPPER",
            "RUSTC_WORKSPACE_WRAPPER",
            "CARGO_BUILD_RUSTC",
            "CARGO_BUILD_RUSTC_WRAPPER",
            "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
        ] {
            if self
                .variable(variable)
                .is_some_and(|value| !value.is_empty())
            {
                return None;
            }
        }
        let home = self.home();
        let rustup = self
            .directory_variable("RUSTUP_HOME")
            .or_else(|| Some(home.as_ref()?.join(".rustup")))?;
        let cargo = self
            .directory_variable("CARGO_HOME")
            .or_else(|| Some(home.as_ref()?.join(".cargo")))?;
        entry(
            out,
            "rustup-settings",
            &contents(&rustup.join("settings.toml"))?,
        );
        let toolchains = rustup.join("toolchains");
        let mut names = match fs::read_dir(&toolchains) {
            Ok(listing) => listing
                .map(|item| item.map(|item| item.file_name()))
                .collect::<Result<Vec<_>, _>>()
                .ok()?,
            Err(error) if absent(&error) => Vec::new(),
            Err(_) => return None,
        };
        names.sort();
        for name in names {
            entry(out, "toolchain", name.as_encoded_bytes());
            for binary in RUST_COMPONENTS {
                let path = toolchains
                    .join(&name)
                    .join("bin")
                    .join(format!("{binary}{}", std::env::consts::EXE_SUFFIX));
                entry(out, binary, &identity(&path)?);
            }
        }
        // `cargo fmt` and `cargo clippy` run the subcommands and drivers that PATH resolves,
        // which can be standalone installs beside rustup's proxies.
        for binary in RUST_COMPONENTS {
            let resolved = self.locate(Path::new(binary))?;
            entry(out, binary, &resolved.map_or_else(|| vec![0], |(_, id)| id));
        }
        for name in ["config", "config.toml"] {
            let config = contents(&cargo.join(name))?;
            cargo_config_paths(&config)?;
            entry(out, name, &config);
        }
        for directory in self.root.ancestors() {
            for name in [
                ".cargo/config",
                ".cargo/config.toml",
                "rust-toolchain",
                "rust-toolchain.toml",
            ] {
                let file = contents(&directory.join(name))?;
                if name.starts_with(".cargo/") {
                    cargo_config_paths(&file)?;
                }
                entry(out, name, &file);
            }
        }
        self.rust_configuration(out, configuration)?;
        self.cargo_sources()
    }

    /// Binds the rustfmt or Clippy configuration the driver can find
    /// outside the commit: in each directory above the checkout, in ignored directories inside
    /// it, in `CLIPPY_CONF_DIR` and its parents, and in rustfmt's home and user configuration
    /// directories. A file that is not a regular file, such as a symlink, declines.
    fn rust_configuration(&self, out: &mut Vec<u8>, configuration: &[&str]) -> Option<()> {
        if configuration.is_empty() {
            return Some(());
        }
        let mut directories = self
            .root
            .ancestors()
            .map(Path::to_path_buf)
            .collect::<Vec<_>>();
        if configuration == CLIPPY_CONFIG {
            if let Some(directory) = self.directory_variable("CLIPPY_CONF_DIR") {
                directories.extend(self.root.join(directory).ancestors().map(Path::to_path_buf));
            }
        } else {
            directories.extend(self.home());
            directories.extend(self.config_directory().map(|path| path.join("rustfmt")));
        }
        for directory in directories {
            for name in configuration {
                let path = directory.join(name);
                entry(
                    out,
                    "rust-configuration",
                    path.as_os_str().as_encoded_bytes(),
                );
                entry(out, name, &contents(&path)?);
            }
        }
        // A file Git ignores, such as one in build output, is not in the commit.
        let mut args = vec![
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--",
        ];
        let pathspecs = configuration
            .iter()
            .map(|name| format!(":(glob)**/{name}"))
            .collect::<Vec<_>>();
        args.extend(pathspecs.iter().map(String::as_str));
        let ignored = pathspec_stdout(&self.root, &args)?;
        for (index, path) in ignored
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .enumerate()
        {
            if index >= IGNORED_LIMIT {
                return None;
            }
            let file = self.root.join(std::str::from_utf8(path).ok()?);
            let metadata = fs::symlink_metadata(file).ok()?;
            if !metadata.is_file() {
                return None;
            }
            entry(out, "ignored-rust-configuration", path);
            stat(out, &metadata)?;
        }
        Some(())
    }

    /// The user's configuration directory, where Go keeps `go env -w` settings and rustfmt
    /// looks for its configuration.
    fn config_directory(&self) -> Option<PathBuf> {
        if cfg!(windows) {
            self.directory_variable("APPDATA")
        } else if cfg!(target_os = "macos") {
            Some(self.home()?.join("Library/Application Support"))
        } else {
            self.directory_variable("XDG_CONFIG_HOME")
                .or_else(|| Some(self.home()?.join(".config")))
        }
    }

    /// Cargo also builds what path dependencies, patches and workspaces name, which the clean
    /// commit binds only when they are tracked inside this checkout. Declines otherwise.
    fn cargo_sources(&self) -> Option<()> {
        let tracked = tracked_files(&self.root)?;
        // An ignored manifest can join a workspace through a `members` glob.
        let ignored = git_stdout(
            &self.root,
            &[
                "ls-files",
                "-z",
                "--others",
                "--ignored",
                "--exclude-standard",
                "--",
                ":(glob)**/Cargo.toml",
            ],
        )?;
        if ignored
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .any(|path| {
                !path
                    .split(|byte| *byte == b'/')
                    .any(|part| part == b"target")
            })
        {
            return None;
        }
        let mut workspace_root = false;
        for manifest in tracked
            .iter()
            .filter(|path| path.rsplit('/').next() == Some("Cargo.toml"))
        {
            let bytes = contents(&self.root.join(manifest))?;
            let text = cargo_text(bytes.strip_prefix(&[1u8])?)?;
            let base = manifest.strip_suffix("Cargo.toml")?.trim_end_matches('/');
            if base.is_empty() {
                workspace_root = WORKSPACE_TABLE.is_match(text);
            }
            manifest_paths(text, base, &tracked)?;
        }
        // Without its own `[workspace]`, Cargo looks for one in every parent directory.
        let outer = self
            .root
            .ancestors()
            .skip(1)
            .any(|directory| fs::symlink_metadata(directory.join("Cargo.toml")).is_ok());
        (workspace_root || !outer).then_some(())
    }

    /// `go env -w` writes settings to a file instead of the environment.
    fn go(&self, out: &mut Vec<u8>) -> Option<()> {
        let file = match self.directory_variable("GOENV") {
            Some(path) if path.as_os_str() == "off" => None,
            Some(path) => Some(path),
            None => Some(self.config_directory()?.join("go/env")),
        };
        let settings = match file {
            Some(file) => {
                let settings = contents(&file)?;
                entry(out, "go-env", &settings);
                settings
            }
            None => vec![0],
        };
        self.go_sources(settings.strip_prefix(&[1u8]).unwrap_or_default())
    }

    /// `go test ./...` also builds what a local `replace`, a workspace or an alternate `go.mod`
    /// names, which the clean commit binds only when tracked inside this checkout. Declines
    /// otherwise, and on any workspace or `-modfile` and `-overlay` flags.
    fn go_sources(&self, settings: &[u8]) -> Option<()> {
        let settings = std::str::from_utf8(settings).ok()?;
        // The environment wins over the file that `go env -w` writes.
        let setting = |name: &str| -> Option<Option<String>> {
            match self.variable(name).filter(|value| !value.is_empty()) {
                Some(value) => Some(Some(value.to_str()?.to_owned())),
                None => Some(
                    settings
                        .lines()
                        .rev()
                        .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned),
                ),
            }
        };
        if setting("GOFLAGS")?
            .is_some_and(|flags| flags.contains("modfile") || flags.contains("overlay"))
        {
            return None;
        }
        match setting("GOWORK")?.as_deref() {
            Some("off") => {}
            Some(_) => return None,
            // Go looks for `go.work` in every parent directory.
            None => {
                if self
                    .root
                    .ancestors()
                    .any(|directory| fs::symlink_metadata(directory.join("go.work")).is_ok())
                {
                    return None;
                }
            }
        }
        let tracked = tracked_files(&self.root)?;
        if ["go.mod", "vendor/modules.txt"]
            .iter()
            .any(|path| self.untracked(&tracked, path))
        {
            return None;
        }
        for (base, text) in self.tracked_texts(&tracked, |name| name == "go.mod")? {
            go_replacements(&text, &base, &tracked)?;
        }
        Some(())
    }

    /// SwiftPM builds local package and target paths, and can fetch a package or mirror from
    /// a local URL. Declines unless each path is tracked inside this checkout.
    fn swift_sources(&self) -> Option<()> {
        let mirrors = ".swiftpm/configuration/mirrors.json";
        if fs::symlink_metadata(self.root.join(mirrors)).is_ok()
            || self
                .home()
                .is_some_and(|home| fs::symlink_metadata(home.join(mirrors)).is_ok())
        {
            return None;
        }
        let tracked = tracked_files(&self.root)?;
        if self.untracked(&tracked, "Package.swift") {
            return None;
        }
        let manifest = |name: &str| {
            name == "Package.swift"
                || (name.starts_with("Package@swift") && name.ends_with(".swift"))
        };
        for (base, text) in self.tracked_texts(&tracked, manifest)? {
            for captures in SWIFT_LOCATION.captures_iter(&text) {
                // Anything but a plain string literal, such as a computed path, declines.
                let value = quoted(&text[captures.get(0)?.end()..])?;
                if &captures[1] == "path" {
                    tracked_location(&inside(&base, value)?, &tracked).then_some(())?;
                } else {
                    REMOTE_URLS
                        .iter()
                        .any(|scheme| value.starts_with(scheme))
                        .then_some(())?;
                }
            }
        }
        Some(())
    }

    /// Package managers link or copy `file:`, `link:` and `portal:` sources, and workspaces
    /// can list packages. Declines unless each is tracked inside this checkout.
    fn node_sources(&self) -> Option<()> {
        if let Some(text) = contents(&self.root.join("pnpm-workspace.yaml"))?.strip_prefix(&[1u8]) {
            let text = std::str::from_utf8(text).ok()?;
            if LOCAL_PROTOCOLS
                .iter()
                .any(|protocol| text.contains(protocol))
                || YAML_OUTSIDE_ITEM.is_match(text)
            {
                return None;
            }
        }
        let tracked = tracked_files(&self.root)?;
        if self.untracked(&tracked, "package.json") {
            return None;
        }
        let manifest =
            |name: &str| matches!(name, "package.json" | "package.json5" | "package.yaml");
        for (base, text) in self.tracked_texts(&tracked, manifest)? {
            // A file no JSON parser reads, such as a fixture or `package.yaml`, only declines
            // when it mentions a local source at all.
            let Ok(manifest) = serde_json::from_str::<serde_json::Value>(&text) else {
                if LOCAL_PROTOCOLS
                    .iter()
                    .any(|protocol| text.contains(protocol))
                {
                    return None;
                }
                continue;
            };
            package_sources(&manifest, &base, &tracked)?;
            let workspaces = manifest
                .get("workspaces")
                .map(|workspaces| workspaces.get("packages").unwrap_or(workspaces));
            if let Some(workspaces) = workspaces {
                for pattern in workspaces.as_array()? {
                    inside(&base, pattern.as_str()?.trim_start_matches('!'))?;
                }
            }
        }
        Some(())
    }

    /// Whether `path` exists in the checkout without being tracked, such as when it is ignored.
    fn untracked(&self, tracked: &BTreeSet<String>, path: &str) -> bool {
        !tracked.contains(path) && fs::symlink_metadata(self.root.join(path)).is_ok()
    }

    /// The directory and text of every tracked file whose name `names` accepts, or `None` when
    /// one cannot be read as text.
    fn tracked_texts(
        &self,
        tracked: &BTreeSet<String>,
        names: impl Fn(&str) -> bool,
    ) -> Option<Vec<(String, String)>> {
        let mut texts = Vec::new();
        for path in tracked
            .iter()
            .filter(|path| path.rsplit('/').next().is_some_and(&names))
        {
            let bytes = contents(&self.root.join(path))?;
            let text = String::from_utf8(bytes.strip_prefix(&[1u8])?.to_vec()).ok()?;
            let base = path.rsplit_once('/').map_or("", |(base, _)| base);
            texts.push((base.to_owned(), text));
        }
        Some(texts)
    }

    /// On macOS, `/usr/bin/swift` runs the toolchain of the selected Xcode.
    fn swift(&self, out: &mut Vec<u8>, resolved: &Path) -> Option<()> {
        if !cfg!(target_os = "macos") || !resolved.starts_with("/usr/bin") {
            return Some(());
        }
        if self.variable("TOOLCHAINS").is_some() {
            return None;
        }
        let developer = self
            .directory_variable("DEVELOPER_DIR")
            .or_else(|| fs::read_link("/var/db/xcode_select_link").ok())?;
        let swift = [
            "Toolchains/XcodeDefault.xctoolchain/usr/bin/swift",
            "usr/bin/swift",
        ]
        .iter()
        .map(|relative| developer.join(relative))
        .find(|path| path.is_file())?;
        entry(out, "developer", developer.as_os_str().as_encoded_bytes());
        entry(out, "swift", &identity(&swift)?);
        Some(())
    }

    /// Node and the installed packages. Installed packages are ignored by Git, so a pass binds
    /// the record of the last install and declines when installed packages have none.
    fn node(&self, out: &mut Vec<u8>) -> Option<()> {
        let node = self.locate(Path::new("node"))?;
        entry(out, "node", &node.map_or_else(|| vec![0], |(_, id)| id));
        let mut recorded = false;
        for state in INSTALL_STATE {
            let identity = identity(&self.root.join(state))?;
            recorded |= identity != [0];
            entry(out, state, &identity);
        }
        (recorded || fs::symlink_metadata(self.root.join("node_modules")).is_err()).then_some(())?;
        self.node_sources()
    }
}

/// Every path the index tracks, or `None` when that cannot be read.
fn tracked_files(root: &Path) -> Option<BTreeSet<String>> {
    git_stdout(root, &["ls-files", "-z"])?
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8(path.to_vec()).ok())
        .collect()
}

/// Declines a `go.mod` in the directory `base` whose `replace` directives, single or in a block,
/// name a directory without a tracked `go.mod` inside the checkout. Module replacements are
/// fetched and verified by `go.sum`, so they stay reusable.
fn go_replacements(text: &str, base: &str, tracked: &BTreeSet<String>) -> Option<()> {
    let mut block = false;
    for line in text.lines() {
        let line = line.split_once("//").map_or(line, |(code, _)| code).trim();
        let spec = if block {
            if line == ")" {
                block = false;
                continue;
            }
            line
        } else {
            let Some(rest) = line.strip_prefix("replace") else {
                continue;
            };
            if !rest.is_empty() && !rest.starts_with([' ', '\t', '(']) {
                continue;
            }
            let rest = rest.trim_start();
            if let Some(rest) = rest.strip_prefix('(') {
                if !rest.trim().is_empty() {
                    return None;
                }
                block = true;
                continue;
            }
            rest
        };
        if spec.is_empty() {
            continue;
        }
        if spec.contains(['(', ')']) {
            return None;
        }
        let (_, target) = spec.split_once("=>")?;
        let target = target.split_whitespace().next()?;
        // A quoted path can hold spaces; never guess where it ends.
        if target.contains(['"', '`']) {
            return None;
        }
        let local = target.starts_with(['.', '/'])
            || target.contains('\\')
            || target.get(1..2) == Some(":");
        if local {
            let directory = inside(base, target)?;
            let manifest = if directory.is_empty() {
                "go.mod".to_owned()
            } else {
                format!("{directory}/go.mod")
            };
            tracked.contains(&manifest).then_some(())?;
        }
    }
    (!block).then_some(())
}

/// Package sources that name a file or directory instead of a registry.
const LOCAL_PROTOCOLS: [&str; 3] = ["file:", "link:", "portal:"];
/// The only Swift package URLs that cannot name a local repository.
const REMOTE_URLS: [&str; 4] = ["https://", "http://", "ssh://", "git@"];

/// Declines a package manifest in the directory `base` with a local source, as a key or a value
/// anywhere in it, that is not tracked inside the checkout.
fn package_sources(
    value: &serde_json::Value,
    base: &str,
    tracked: &BTreeSet<String>,
) -> Option<()> {
    match value {
        serde_json::Value::String(text) => package_source(text, base, tracked),
        serde_json::Value::Array(items) => items
            .iter()
            .try_for_each(|item| package_sources(item, base, tracked)),
        serde_json::Value::Object(fields) => fields.iter().try_for_each(|(key, item)| {
            package_source(key, base, tracked)?;
            package_sources(item, base, tracked)
        }),
        _ => Some(()),
    }
}

fn package_source(text: &str, base: &str, tracked: &BTreeSet<String>) -> Option<()> {
    if ["../", "./", "/", "~/"]
        .iter()
        .any(|prefix| text.starts_with(prefix))
    {
        tracked_location(&inside(base, text)?, tracked).then_some(())?;
    }
    for protocol in LOCAL_PROTOCOLS {
        if let Some(path) = text.strip_prefix(protocol) {
            tracked_location(&inside(base, path)?, tracked).then_some(())?;
        } else if text.contains(&format!("@{protocol}")) {
            // An alias such as `npm:name@file:../dep`.
            return None;
        }
    }
    Some(())
}

/// The variables a step inherits. It never sees the repository paths of the hook.
fn inherited(
    variables: impl Iterator<Item = (OsString, OsString)>,
) -> BTreeMap<OsString, OsString> {
    variables
        .filter(|(name, _)| {
            !crate::git::REPOSITORY_VARIABLES
                .iter()
                .any(|variable| name.as_os_str() == OsStr::new(variable))
        })
        .collect()
}

/// A key that names a file or directory Cargo reads, read without a TOML parser. A match inside
/// a string or comment can only make a step run, never make a pass reusable.
static CARGO_PATH_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)(?:^|[\s{,.])["']?(path|paths|include|workspace|build)["']?[ \t]*=[ \t]*"#)
        .expect("valid pattern")
});
static CARGO_MEMBERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:^|[\s{,.])["']?(?:members|default-members)["']?[ \t]*=[ \t]*\[([^\]]*)\]"#)
        .expect("valid pattern")
});
static CARGO_STRING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""([^"]*)"|'([^']*)'"#).expect("valid pattern"));
/// A Swift manifest argument that names a location, read without a Swift parser. A match inside
/// a string or comment can only make a step run.
static SWIFT_LOCATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(path|url)[ \t]*:[ \t]*").expect("valid pattern"));
/// A YAML list item that starts with an absolute, home, drive or parent path.
static YAML_OUTSIDE_ITEM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)^[ \t]*-[ \t]*['"]?(?:[/~\\]|\.\.|[A-Za-z]:)"#).expect("valid pattern")
});
static WORKSPACE_TABLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^[ \t]*\[[ \t]*workspace[ \t]*\]").expect("valid pattern"));

/// Escapes in a quoted key can conceal a path declaration.
fn cargo_text(bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(bytes)
        .ok()?
        .trim_start_matches('\u{feff}');
    (!text.contains('\\')).then_some(text)
}

/// Declines a Cargo configuration file, as [`contents`] reads it, that names any path, such as
/// `paths` overrides, a `[patch]` path or an `include`.
fn cargo_config_paths(file: &[u8]) -> Option<()> {
    let Some(text) = file.strip_prefix(&[1u8]) else {
        return Some(());
    };
    let text = cargo_text(text)?;
    CARGO_PATH_KEY
        .captures_iter(text)
        .all(|captures| !matches!(&captures[1], "path" | "paths" | "include"))
        .then_some(())
}

/// Declines a manifest in the directory `base` that names a path outside the tracked checkout,
/// such as a dependency, patch, target, build script, workspace or workspace member.
fn manifest_paths(text: &str, base: &str, tracked: &BTreeSet<String>) -> Option<()> {
    for captures in CARGO_PATH_KEY.captures_iter(text) {
        // `include` lists packaged files; `paths` only means something in configuration.
        if matches!(&captures[1], "include" | "paths") {
            continue;
        }
        let value = &text[captures.get(0)?.end()..];
        if value.starts_with("true") || value.starts_with("false") {
            continue;
        }
        tracked_location(&inside(base, quoted(value)?)?, tracked).then_some(())?;
    }
    for captures in CARGO_MEMBERS.captures_iter(text) {
        let list = &captures[1];
        // A `]` inside a glob ends the match early and leaves a string open.
        if list.matches(['"', '\'']).count() % 2 != 0 {
            return None;
        }
        for string in CARGO_STRING.captures_iter(list) {
            let member = string.get(1).or_else(|| string.get(2))?.as_str();
            inside(base, member)?;
        }
    }
    Some(())
}

/// The single-line string that starts `value`, or `None` for anything else or an escape.
fn quoted(value: &str) -> Option<&str> {
    let quote = value.chars().next().filter(|c| matches!(*c, '"' | '\''))?;
    let rest = &value[1..];
    if rest.starts_with(quote) {
        return None;
    }
    let text = &rest[..rest.find(quote)?];
    (!text.contains(['\\', '\n', '\r'])).then_some(text)
}

/// `target`, relative to the directory `base` of the checkout, as a checkout path, or `None`
/// when it is absolute or leaves the checkout.
fn inside(base: &str, target: &str) -> Option<String> {
    if target.starts_with('/') || target.contains('\\') || target.get(1..2) == Some(":") {
        return None;
    }
    let mut parts = base
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// Whether `path` is the checkout, a tracked file or a directory holding one.
fn tracked_location(path: &str, tracked: &BTreeSet<String>) -> bool {
    let prefix = format!("{path}/");
    path.is_empty()
        || tracked.contains(path)
        || tracked
            .range(prefix.clone()..)
            .next()
            .is_some_and(|file| file.starts_with(&prefix))
}

/// Appends one length-prefixed field, so that no two sequences of fields encode alike.
fn entry(out: &mut Vec<u8>, name: &str, value: &[u8]) {
    out.extend_from_slice(name.as_bytes());
    out.push(0);
    out.extend_from_slice(&(value.len() as u64).to_le_bytes());
    out.extend_from_slice(value);
}

fn absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// A file's contents, `[0]` when it does not exist, or `None` when it cannot be read.
fn contents(path: &Path) -> Option<Vec<u8>> {
    // Config paths can be controlled by the checkout. Never read devices or pipes.
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() <= 1024 * 1024 => {
            let mut bytes = vec![1];
            io::Read::read_to_end(&mut fs::File::open(path).ok()?, &mut bytes).ok()?;
            Some(bytes)
        }
        Ok(_) => None,
        Err(error) if absent(&error) => Some(vec![0]),
        Err(_) => None,
    }
}

/// Where a file really is and the metadata that changes when it is replaced or rewritten,
/// `[0]` when it does not exist, or `None` when that cannot be read.
fn identity(path: &Path) -> Option<Vec<u8>> {
    let canonical = match fs::canonicalize(path) {
        Ok(canonical) => canonical,
        Err(error) if absent(&error) => return Some(vec![0]),
        Err(_) => return None,
    };
    let mut out = vec![1];
    entry(&mut out, "path", canonical.as_os_str().as_encoded_bytes());
    stat(&mut out, &fs::metadata(&canonical).ok()?)?;
    Some(out)
}

/// The metadata that changes when a file is replaced or rewritten, never its contents.
fn stat(out: &mut Vec<u8>, metadata: &fs::Metadata) -> Option<()> {
    let modified = metadata
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    entry(out, "length", &metadata.len().to_le_bytes());
    entry(out, "modified", &modified.to_le_bytes());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        entry(out, "device", &metadata.dev().to_le_bytes());
        entry(out, "inode", &metadata.ino().to_le_bytes());
        entry(out, "mode", &metadata.mode().to_le_bytes());
        entry(out, "changed", &metadata.ctime().to_le_bytes());
        entry(out, "changed-ns", &metadata.ctime_nsec().to_le_bytes());
    }
    Some(())
}

#[cfg(unix)]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
}

/// Version managers' shims pick a tool from state that only running them would reveal.
fn shim(path: &Path) -> bool {
    let Ok(canonical) = fs::canonicalize(path) else {
        return true;
    };
    [path, canonical.as_path()].iter().any(|path| {
        path.components().any(|component| {
            matches!(
                component.as_os_str().to_str(),
                Some("shims" | ".volta" | "volta-shim" | ".proto" | "swiftly" | ".swiftly")
            )
        })
    })
}

/// Recognize only direct source checks. Never guess what a shell, arbitrary executable,
/// install script or package lifecycle hook might do.
pub(super) fn reusable_tool(root: &Path, step: &HookStepConfig) -> Option<SourceCheck> {
    if step.pass_hook_args
        || !step.env.is_empty()
        || step.working_directory.is_some()
        || guarded_name(step)
    {
        return None;
    }
    let program = step.command.to_str()?;
    let args = step.args.iter().map(String::as_str).collect::<Vec<_>>();
    let source_check = |words: &[&str]| -> Option<SourceCheck> {
        let tool = words.first()?;
        matches!(
            words,
            ["cargo", "test" | "clippy" | "check"]
                | [
                    "cargo",
                    "test" | "clippy" | "check",
                    "--locked" | "--workspace" | "--all"
                ]
                | ["cargo", "fmt", "--check"]
                | ["cargo", "fmt", "--all", "--", "--check"]
                | ["go", "test", "./..."]
                | ["swift", "test"]
                | ["tsc", "--noEmit"]
                | ["eslint", "."]
                | ["eslint", ".", "--max-warnings=0"]
                | ["biome", "check"]
                | ["pawl", "check"]
                | ["vitest", "run"]
        )
        .then(|| SourceCheck {
            tool: (*tool).to_owned(),
            rust_config: match words {
                ["cargo", "fmt", ..] => &RUSTFMT_CONFIG,
                ["cargo", "clippy", ..] => &CLIPPY_CONFIG,
                _ => &[],
            },
        })
    };
    if !PACKAGE_MANAGERS.contains(&program) {
        return source_check(
            &std::iter::once(program)
                .chain(args.iter().copied())
                .collect::<Vec<_>>(),
        );
    }
    let name = match args.as_slice() {
        ["exec", rest @ ..] if program == "pnpm" => return source_check(rest),
        // `bun test` is Bun's own test runner, not the `test` script.
        ["test"] if program == "bun" => return None,
        [name] | ["run", name] if matches!(*name, "test" | "lint" | "typecheck" | "type-check") => {
            *name
        }
        _ => return None,
    };
    let manifest = root.join("package.json");
    if !manifest.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        return None;
    }
    let manifest = fs::read(manifest)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())?;
    let scripts = &manifest["scripts"];
    if scripts.get(format!("pre{name}")).is_some() || scripts.get(format!("post{name}")).is_some() {
        return None;
    }
    let script = scripts[name]
        .as_str()
        .filter(|script| !script.contains(['\n', '\r']))?;
    source_check(&script.split_ascii_whitespace().collect::<Vec<_>>())
}

/// Reject index entries whose contents Git cannot describe in the parent repository.
fn reject_tracked_links(root: &Path) -> Result<(), &'static str> {
    let index = git_stdout(root, &["ls-files", "--stage", "-z"]).ok_or(UNREADABLE)?;
    for entry in index.split(|byte| *byte == 0) {
        if entry.starts_with(b"120000 ") {
            return Err("the commit tracks a symlink");
        }
        if entry.starts_with(b"160000 ") {
            return Err("the commit tracks a submodule or nested repository");
        }
    }
    Ok(())
}

/// Whether the work tree matches the index completely, though the index may differ from the
/// commit, or `None` when unreadable. Accepts only staged additions, modifications, deletions
/// and type changes with nothing unstaged, and declines conflicts, untracked files, submodule
/// changes, intent-to-add entries and assume-unchanged or skip-worktree flags.
fn index_matches_work_tree(root: &Path) -> Option<bool> {
    let status = git_stdout(
        root,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ],
    )?;
    let staged_only = status
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .all(|entry| matches!(entry, [b'A' | b'M' | b'D' | b'T', b' ', b' ', _, ..]));
    if !staged_only {
        return Some(false);
    }
    Some(crate::impact::hidden_index_entry(root).ok()?.is_none())
}

fn git_stdout(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let output = crate::git::output(root, args).ok()?;
    output.status.success().then_some(output.stdout)
}

/// Like [`git_stdout`], with the caller's Git configuration, so that ignore rules match what
/// `status` reports, but with `:(glob)` pathspecs read as globs whatever the environment says.
fn pathspec_stdout(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut command = crate::git::command(root);
    for variable in PATHSPEC_VARIABLES {
        command.env_remove(variable);
    }
    let output = command.args(args).output().ok()?;
    output.status.success().then_some(output.stdout)
}

/// Words in a step name that mark a guard whose value is running now, such as an audit that
/// consults an advisory database or a smoke test against a live service.
const GUARD_WORDS: [&str; 9] = [
    "audit",
    "live",
    "deploy",
    "secret",
    "security",
    "smoke",
    "publish",
    "credential",
    "device",
];

fn guarded_name(step: &HookStepConfig) -> bool {
    step.name.as_deref().is_some_and(|name| {
        let name = name.to_ascii_lowercase();
        GUARD_WORDS.iter().any(|word| name.contains(word))
    })
}

/// Why [`reusable_tool`] declines a step.
fn ineligible(step: &HookStepConfig) -> String {
    let reason = if step.pass_hook_args {
        "it receives the hook's arguments"
    } else if !step.env.is_empty() {
        "it sets its own environment variables"
    } else if step.working_directory.is_some() {
        "it sets a working directory"
    } else if guarded_name(step) {
        "its name identifies a guard that must run every time"
    } else {
        "only recognized source checks, such as `cargo test` or `eslint .`, are reused"
    };
    reason.to_owned()
}

/// Whether `tool` reads the tracked file `path` whatever the step's sources are, such as a
/// manifest, lockfile or tool configuration, including the driver `configuration` of a Cargo
/// check. Declared inputs must include each of them.
fn always_read(tool: &str, configuration: &[&str], node: bool, path: &str) -> bool {
    let (directory, name) = path.rsplit_once('/').unwrap_or(("", path));
    let parent = directory.rsplit('/').next().unwrap_or(directory);
    let tool_file = match tool {
        "cargo" => {
            matches!(
                name,
                "Cargo.toml" | "Cargo.lock" | "rust-toolchain" | "rust-toolchain.toml"
            ) || (parent == ".cargo" && matches!(name, "config" | "config.toml"))
                || configuration.contains(&name)
        }
        "go" => matches!(name, "go.mod" | "go.sum" | "go.work" | "go.work.sum"),
        "swift" => {
            matches!(name, "Package.swift" | "Package.resolved")
                || (name.starts_with("Package@swift") && name.ends_with(".swift"))
        }
        // Biome reads `.editorconfig` and, with `vcs.useIgnoreFile`, Git's ignore files.
        "biome" => matches!(name, ".editorconfig" | ".gitignore"),
        // Pawl's policy, its tracked `.pawl/baseline.json` and the engines it runs besides
        // ESLint and Biome, which no other Node command reads.
        "pawl" => {
            matches!(name, ".editorconfig" | ".gitignore" | ".prettierignore")
                || path == ".pawl/baseline.json"
                || [
                    "pawl.config.",
                    "oxlint.config.",
                    ".oxlintrc",
                    "prettier.config.",
                    ".prettierrc",
                ]
                .iter()
                .any(|prefix| name.starts_with(prefix))
        }
        _ => false,
    };
    let node_file = node
        && (matches!(
            name,
            "package.json"
                | "pnpm-lock.yaml"
                | "pnpm-workspace.yaml"
                | "package-lock.json"
                | "npm-shrinkwrap.json"
                | "yarn.lock"
                | "bun.lock"
                | "bun.lockb"
                | ".npmrc"
                | ".yarnrc.yml"
        ) || [
            "tsconfig",
            "jsconfig",
            "eslint.config.",
            ".eslintrc",
            "biome.json",
            "vitest.config.",
            "vitest.workspace.",
            "vite.config.",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix)));
    tool_file || node_file
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(64), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(command: &str, args: &[&str]) -> HookStepConfig {
        HookStepConfig {
            name: None,
            command: PathBuf::from(command),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            working_directory: None,
            env: BTreeMap::new(),
            pass_hook_args: false,
            covers: Vec::new(),
            inputs: Vec::new(),
            parser: crate::config::DiagnosticParser::default(),
        }
    }

    fn git(root: &Path, args: &[&str]) {
        let output = crate::git::output(root, args).unwrap();
        assert!(output.status.success(), "git {args:?} failed: {output:?}");
    }

    fn repository() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        git(temp.path(), &["init", "--quiet"]);
        fs::write(temp.path().join("file.txt"), "one\n").unwrap();
        commit(temp.path(), "first");
        temp
    }

    fn commit(root: &Path, message: &str) {
        git(root, &["add", "--all"]);
        git(
            root,
            &[
                "-c",
                "user.name=Quality",
                "-c",
                "user.email=quality@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--quiet",
                "--message",
                message,
            ],
        );
    }

    fn always_runs(root: &Path, step: &HookStepConfig) -> bool {
        reusable_tool(root, step).is_none()
    }

    fn write_executable(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn binary(directory: &Path, name: &str) -> PathBuf {
        directory.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
    }

    /// A rustup installation with one toolchain, outside any repository, so that no test
    /// depends on the tools of the machine that runs it.
    fn tools() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write_executable(&binary(&root.join("cargo/bin"), "cargo"), "proxy\n");
        write_executable(&binary(&root.join("cargo/bin"), "rustc"), "proxy\n");
        let toolchain = root.join("rustup/toolchains/stable/bin");
        write_executable(&binary(&toolchain, "cargo"), "cargo 1.0\n");
        write_executable(&binary(&toolchain, "rustc"), "rustc 1.0\n");
        fs::write(
            root.join("rustup/settings.toml"),
            "default_toolchain = \"stable\"\n",
        )
        .unwrap();
        fs::create_dir(root.join("home")).unwrap();
        temp
    }

    fn environment(tools: &Path) -> BTreeMap<OsString, OsString> {
        [
            ("PATH", tools.join("cargo/bin")),
            ("CARGO_HOME", tools.join("cargo")),
            ("RUSTUP_HOME", tools.join("rustup")),
            ("HOME", tools.join("home")),
        ]
        .into_iter()
        .map(|(name, value)| (OsString::from(name), value.into_os_string()))
        .collect()
    }

    fn reuse_at(root: &Path, tools: &Path, push: Option<&[u8]>) -> Reuse {
        Reuse {
            root: root.to_path_buf(),
            directory: root.join(".git/quality/passes"),
            lookup: true,
            push: push.map(<[u8]>::to_vec),
            environment: environment(tools),
            push_range: false,
            staged: false,
        }
    }

    /// Reuse as a pre-commit run prepares it.
    fn staged_at(root: &Path, tools: &Path) -> Reuse {
        Reuse {
            staged: true,
            ..reuse_at(root, tools, None)
        }
    }

    fn passed(step: &HookStepConfig) -> LocalCiStepResult {
        let mut result = super::super::step::reused_step(1, step, "pre-push", 0);
        result.output.clear();
        result
    }

    #[test]
    fn steps_that_guard_or_reach_outside_the_commit_always_run() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        assert!(!always_runs(root, &step("cargo", &["test", "--locked"])));
        assert!(always_runs(root, &step("pnpm", &["run", "pre-push"])));
        let guarded: [(&str, &[&str]); 7] = [
            ("sh", &["scripts/audit-rust.sh"]),
            ("pnpm", &["publish", "--dry-run"]),
            ("pnpm", &["exec", "wrangler", "deploy", "--dry-run"]),
            ("gitleaks", &["detect"]),
            ("pnpm", &["install", "--frozen-lockfile"]),
            ("pnpm", &["quality", "check"]),
            ("git", &["push", "--dry-run"]),
        ];
        for (command, args) in guarded {
            assert!(
                always_runs(root, &step(command, args)),
                "{command} {args:?}"
            );
        }
        let mut with_secret = step("cargo", &["test"]);
        with_secret
            .env
            .insert("GITHUB_TOKEN".to_owned(), "x".to_owned());
        assert!(always_runs(root, &with_secret));
    }

    #[test]
    fn only_direct_source_scripts_can_be_reused() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(
            root.join("package.json"),
            r#"{"scripts":{"pre-push":"pnpm run ci --full","ci":"node scripts/ci.mjs","lint":"eslint ."}}"#,
        )
        .unwrap();
        fs::create_dir(root.join("scripts")).unwrap();
        fs::write(root.join("scripts/ci.mjs"), "await fetch(url)\n").unwrap();
        assert!(always_runs(root, &step("pnpm", &["run", "pre-push"])));
        assert!(!always_runs(root, &step("pnpm", &["run", "lint"])));
        assert!(always_runs(root, &step("sh", &["scripts/ci.mjs"])));
        fs::write(
            root.join("package.json"),
            r#"{"scripts":{"test":"vitest run","pretest":"node live.mjs"}}"#,
        )
        .unwrap();
        assert!(always_runs(root, &step("pnpm", &["run", "test"])));

        // A changed-file check depends on the index even if the work tree is identical.
        assert!(always_runs(root, &step("pawl", &["check", "--changed"])));
        assert!(always_runs(
            root,
            &step("pnpm", &["exec", "pawl", "check", "--changed"])
        ));

        // `bun test` runs Bun's own test runner, whatever the `test` script says.
        fs::write(
            root.join("package.json"),
            r#"{"scripts":{"test":"vitest run"}}"#,
        )
        .unwrap();
        assert!(!always_runs(root, &step("pnpm", &["test"])));
        assert!(!always_runs(root, &step("bun", &["run", "test"])));
        assert!(always_runs(root, &step("bun", &["test"])));
    }

    #[test]
    fn a_guard_name_says_why_the_step_always_runs() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        let reuse = reuse_at(root, tools.path(), None);
        let mut guard = step("cargo", &["test"]);
        guard.name = Some("Security tests".to_owned());
        assert!(always_runs(root, &guard));
        let reason = reuse.explain(&guard, &[]).unwrap_err();
        assert!(reason.contains("guard"), "{reason}");
        assert!(!reason.contains("recognized"), "{reason}");
    }

    #[test]
    fn a_pass_is_reused_only_on_the_same_clean_commit_and_push() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        let check = step("cargo", &["test"]);
        let reuse = reuse_at(
            root,
            tools.path(),
            Some(b"refs/heads/main a refs/heads/main b\n"),
        );

        let key = reuse.key(&check, &[]).unwrap();
        assert_eq!(reuse.lookup(&key), None);
        reuse.settle(&key, &check, &[], &passed(&check));
        assert!(reuse.lookup(&key).is_some());

        // Another push, no push input or another step configuration is other evidence.
        let other_push = reuse_at(
            root,
            tools.path(),
            Some(b"refs/heads/main a refs/heads/other b\n"),
        );
        assert_ne!(other_push.key(&check, &[]).unwrap(), key);
        assert_ne!(
            reuse_at(root, tools.path(), None).key(&check, &[]).unwrap(),
            key
        );
        assert_ne!(
            reuse.key(&step("cargo", &["test", "--all"]), &[]).unwrap(),
            key
        );

        // A new ref, such as a fetched branch or tag, changes the key.
        git(root, &["tag", "v1"]);
        let tagged = reuse.key(&check, &[]).unwrap();
        assert_ne!(tagged, key);

        // Uncommitted edits make the checkout ineligible; a new commit changes the key.
        fs::write(root.join("file.txt"), "two\n").unwrap();
        assert_eq!(reuse.key(&check, &[]), None);
        fs::write(root.join("untracked.txt"), "new\n").unwrap();
        fs::write(root.join("file.txt"), "one\n").unwrap();
        assert_eq!(reuse.key(&check, &[]), None, "untracked files count");
        commit(root, "second");
        let committed = reuse.key(&check, &[]).unwrap();
        assert_ne!(committed, tagged);
    }

    /// A step can read ignored files, such as a value `include_str!` embeds or a fixture,
    /// which a clean status does not cover.
    #[test]
    fn a_changed_ignored_input_invalidates_a_pass() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        let check = step("cargo", &["test"]);
        let reuse = reuse_at(root, tools.path(), None);
        fs::create_dir_all(root.join("crates/a")).unwrap();
        fs::write(root.join(".gitignore"), "/target/\n/fixtures/\nvalue.txt\n").unwrap();
        fs::write(root.join("crates/a/.gitignore"), "local.txt\n").unwrap();
        commit(root, "ignore");
        fs::write(root.join("crates/a/value.txt"), "one\n").unwrap();
        fs::create_dir_all(root.join("fixtures/nested")).unwrap();
        fs::write(root.join("fixtures/nested/input.json"), "{}\n").unwrap();
        fs::write(root.join("crates/a/local.txt"), "one\n").unwrap();
        fs::create_dir_all(root.join("target/debug")).unwrap();

        let key = reuse.key(&check, &[]).unwrap();
        reuse.settle(&key, &check, &[], &passed(&check));
        assert!(reuse.lookup(&key).is_some());
        let mut seen = vec![key];
        for path in [
            "target/debug/output",
            "crates/a/value.txt",
            "fixtures/nested/input.json",
            "crates/a/local.txt",
        ] {
            fs::write(root.join(path), "changed\n").unwrap();
            let changed = reuse.key(&check, &[]).unwrap();
            assert!(!seen.contains(&changed), "{path}");
            assert_eq!(reuse.lookup(&changed), None, "{path}");
            seen.push(changed);
        }
        fs::write(root.join("fixtures/added.json"), "{}\n").unwrap();
        assert!(!seen.contains(&reuse.key(&check, &[]).unwrap()), "added");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("file.txt"), root.join("fixtures/link")).unwrap();
            let reason = reuse.explain(&check, &[]).unwrap_err();
            assert!(reason.contains("ignored path is a symlink"), "{reason}");
            assert!(!reason.contains("fixtures/link"), "{reason}");
        }
    }

    /// A clean checkout can still read changed source through a tracked symlink.
    #[cfg(unix)]
    #[test]
    fn a_tracked_symlink_declines_reuse() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        let outside = tempfile::tempdir().unwrap();
        let check = step("cargo", &["test"]);
        let reuse = reuse_at(root, tools.path(), None);
        assert!(reuse.key(&check, &[]).is_some());

        let target = outside.path().join("lib.rs");
        fs::write(&target, "pub fn one() {}\n").unwrap();
        fs::create_dir(root.join("src")).unwrap();
        std::os::unix::fs::symlink(&target, root.join("src/lib.rs")).unwrap();
        commit(root, "link");
        assert_eq!(reuse.key(&check, &[]), None);
    }

    /// A clean status does not cover ignored files inside a tracked gitlink.
    #[test]
    fn a_tracked_gitlink_declines_reuse() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        let check = step("cargo", &["test"]);
        let reuse = reuse_at(root, tools.path(), None);
        assert!(reuse.key(&check, &[]).is_some());

        let nested = root.join("vendor/nested");
        fs::create_dir_all(&nested).unwrap();
        git(&nested, &["init", "--quiet"]);
        fs::write(nested.join("lib.rs"), "pub fn one() {}\n").unwrap();
        commit(&nested, "nested");
        commit(root, "gitlink");
        let reason = reuse.explain(&check, &[]).unwrap_err();
        assert!(
            reason.contains("submodule or nested repository"),
            "{reason}"
        );
    }

    /// Cargo builds path dependencies, patches and workspaces that a clean commit does not bind
    /// when they are outside the checkout or ignored by Git.
    #[test]
    fn cargo_paths_outside_the_tracked_checkout_decline_reuse() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        let check = step("cargo", &["test", "--locked"]);
        let reuse = reuse_at(root, tools.path(), None);
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n\n[patch.crates-io]\nb = { path = \"crates/b\" }\n",
        )
        .unwrap();
        let internal = "[package]\nname = \"a\"\nbuild = \"build.rs\"\n\n[dependencies]\nb = { path = \"../b\", version = \"1\" }\nc.workspace = true\n";
        for (path, text) in [
            ("crates/a/Cargo.toml", internal),
            ("crates/a/build.rs", "fn main() {}\n"),
            ("crates/b/Cargo.toml", "[package]\nname = \"b\"\n"),
            (".gitignore", "/target/\n"),
        ] {
            fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            fs::write(root.join(path), text).unwrap();
        }
        commit(root, "workspace");
        assert!(reuse.key(&check, &[]).is_some(), "an internal workspace");

        // Manifests under an ignored `target`, such as `cargo package` writes, are not members.
        fs::create_dir_all(root.join("target/d")).unwrap();
        fs::write(root.join("target/d/Cargo.toml"), "[package]\n").unwrap();
        fs::create_dir_all(root.join("target/package/a")).unwrap();
        fs::write(root.join("target/package/a/Cargo.toml"), "[package]\n").unwrap();
        let external: [(&str, &str); 9] = [
            (
                "[dependencies]\nd = { path = \"../../../dep\" }\n",
                "a dependency",
            ),
            (
                "[dev-dependencies.d]\npath = \"/opt/dep\"\n",
                "a dev-dependency",
            ),
            (
                "[build-dependencies]\nd = { version = \"1\", path = '../../..' }\n",
                "a build-dependency",
            ),
            (
                "[target.'cfg(unix)'.dependencies]\nd.path = \"../../target/d\"\n",
                "an ignored target dependency",
            ),
            (
                "[patch.crates-io]\nd = { path = \"../../../dep\" }\n",
                "a patch",
            ),
            (
                "[package]\nworkspace = \"../../..\"\n",
                "an outer workspace",
            ),
            ("[lib]\npath = \"../../../lib.rs\"\n", "a target"),
            (
                "[workspace]\nmembers = [\n  \"../../../other\",\n]\n",
                "a workspace member",
            ),
            (
                "[dependencies]\nd = { path = \"..\\\\..\\\\dep\" }\n",
                "an escaped path",
            ),
        ];
        for (text, what) in external {
            fs::write(root.join("crates/a/Cargo.toml"), text).unwrap();
            commit(root, what);
            assert_eq!(reuse.key(&check, &[]), None, "{what}");
        }
        fs::write(root.join("crates/a/Cargo.toml"), internal).unwrap();
        commit(root, "internal");
        assert!(reuse.key(&check, &[]).is_some(), "ignored `target` is fine");

        // An ignored manifest can join through `members`; a configuration can name paths.
        fs::write(root.join(".gitignore"), "/target/\n/crates/e/\n").unwrap();
        fs::create_dir_all(root.join("crates/e")).unwrap();
        fs::write(root.join("crates/e/Cargo.toml"), "[package]\n").unwrap();
        commit(root, "ignored member");
        assert_eq!(reuse.key(&check, &[]), None, "an ignored member");
        fs::remove_dir_all(root.join("crates/e")).unwrap();
        assert!(reuse.key(&check, &[]).is_some());
        fs::create_dir_all(root.join(".cargo")).unwrap();
        fs::write(root.join(".cargo/config.toml"), "paths = [\"../dep\"]\n").unwrap();
        commit(root, "config");
        assert_eq!(reuse.key(&check, &[]), None, "a configured path override");
    }

    /// Without its own `[workspace]`, a package can belong to a workspace in a parent directory.
    #[test]
    fn a_cargo_workspace_above_the_checkout_declines_reuse() {
        let outer = tempfile::tempdir().unwrap();
        let tools = tools();
        let root = outer.path().join("repository");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "--quiet"]);
        fs::write(root.join("Cargo.toml"), "[package]\nname = \"a\"\n").unwrap();
        commit(&root, "package");
        let check = step("cargo", &["test"]);
        let reuse = reuse_at(&root, tools.path(), None);
        assert!(reuse.key(&check, &[]).is_some());
        fs::write(
            outer.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"repository\"]\n",
        )
        .unwrap();
        assert_eq!(reuse.key(&check, &[]), None);
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"a\"\n\n[workspace]\n",
        )
        .unwrap();
        commit(&root, "own workspace");
        assert!(reuse.key(&check, &[]).is_some());
    }

    #[test]
    fn failed_stale_damaged_and_focused_evidence_is_not_reused() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        let check = step("cargo", &["test"]);
        let reuse = reuse_at(root, tools.path(), None);
        let key = reuse.key(&check, &[]).unwrap();

        reuse.settle(&key, &check, &[], &passed(&check));
        let mut failed = passed(&check);
        failed.status = LocalCiStatus::Failed;
        reuse.settle(&key, &check, &[], &failed);
        assert_eq!(reuse.lookup(&key), None, "a failure forgets the pass");

        let stale = Record {
            schema_version: SCHEMA_VERSION,
            quality_version: env!("CARGO_PKG_VERSION").to_owned(),
            key: key.clone(),
            recorded_at_unix_ms: now_ms() - FRESH_FOR.as_millis() - 1,
        };
        fs::write(reuse.path(&key), serde_json::to_vec(&stale).unwrap()).unwrap();
        assert_eq!(reuse.lookup(&key), None, "an expired pass is not reused");

        let moved = Record {
            key: "0".repeat(64),
            recorded_at_unix_ms: now_ms(),
            ..stale
        };
        fs::write(reuse.path(&key), serde_json::to_vec(&moved).unwrap()).unwrap();
        assert_eq!(reuse.lookup(&key), None, "a record copied to another key");
        fs::write(reuse.path(&key), b"{").unwrap();
        assert_eq!(reuse.lookup(&key), None, "a damaged record");

        reuse.settle(&key, &check, &[], &passed(&check));
        let focused = Reuse {
            lookup: false,
            ..reuse_at(root, tools.path(), None)
        };
        assert_eq!(focused.lookup(&key), None, "`--step` always runs the step");
        assert!(reuse.lookup(&key).is_some());
    }

    #[test]
    fn the_inherited_environment_is_bound_but_never_stored() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        let check = step("cargo", &["test"]);
        let mut reuse = reuse_at(root, tools.path(), None);
        reuse
            .environment
            .insert("API_TOKEN".into(), "plaintext-token-value".into());
        let key = reuse.key(&check, &[]).unwrap();
        reuse.settle(&key, &check, &[], &passed(&check));
        let record = fs::read(reuse.path(&key)).unwrap();
        assert!(
            !record
                .windows(b"plaintext-token-value".len())
                .any(|window| window == b"plaintext-token-value"),
            "only a digest of the environment is written"
        );

        // The same PATH with other flags or values is other evidence.
        for (name, value) in [
            ("RUSTFLAGS", "-D warnings"),
            ("RUSTUP_TOOLCHAIN", "nightly"),
            ("API_TOKEN", "another-token"),
        ] {
            let mut changed = reuse_at(root, tools.path(), None);
            changed.environment.clone_from(&reuse.environment);
            changed.environment.insert(name.into(), value.into());
            assert_ne!(changed.key(&check, &[]).unwrap(), key, "{name}");
        }

        // The hook's repository paths never reach the step.
        let hook = inherited(
            reuse
                .environment
                .clone()
                .into_iter()
                .chain([("GIT_DIR".into(), "/elsewhere/.git".into())]),
        );
        assert_eq!(hook, reuse.environment);
    }

    #[test]
    fn a_changed_toolchain_changes_the_key_even_with_the_same_path() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        let check = step("cargo", &["test"]);
        let reuse = reuse_at(root, tools.path(), None);
        let mut seen = vec![reuse.key(&check, &[]).unwrap()];
        let mut changed = |change: &dyn Fn(&Path), what: &str| {
            change(tools.path());
            let key = reuse.key(&check, &[]).unwrap();
            assert!(!seen.contains(&key), "{what} did not change the key");
            seen.push(key);
        };
        changed(
            &|tools| {
                fs::write(
                    tools.join("rustup/settings.toml"),
                    "default_toolchain = \"nightly\"\n",
                )
                .unwrap();
            },
            "another default toolchain",
        );
        changed(
            &|tools| {
                write_executable(
                    &binary(&tools.join("rustup/toolchains/stable/bin"), "rustc"),
                    "rustc 1.1 updated\n",
                );
            },
            "an updated toolchain",
        );
        changed(
            &|tools| {
                write_executable(
                    &binary(&tools.join("rustup/toolchains/nightly/bin"), "rustc"),
                    "rustc nightly\n",
                );
            },
            "an installed toolchain",
        );
        changed(
            &|tools| {
                write_executable(&binary(&tools.join("cargo/bin"), "cargo"), "new proxy\n");
            },
            "a replaced cargo",
        );
        changed(
            &|tools| {
                fs::write(
                    tools.join("cargo/config.toml"),
                    "[build]\nrustflags = [\"-D\", \"warnings\"]\n",
                )
                .unwrap();
            },
            "Cargo configuration flags",
        );
    }

    /// `cargo fmt` and `cargo clippy` run rustfmt and Clippy, which change without rustc or
    /// cargo changing, inside a toolchain and as standalone installs on PATH.
    #[test]
    fn rustfmt_and_clippy_components_change_the_key_beside_the_same_rustc_and_cargo() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        let toolchain = tools.path().join("rustup/toolchains/stable/bin");
        let local = tools.path().join("local/bin");
        let mut reuse = reuse_at(root, tools.path(), None);
        let path = std::env::join_paths([tools.path().join("cargo/bin"), local.clone()]).unwrap();
        reuse.environment.insert("PATH".into(), path);
        for check in [
            step("cargo", &["fmt", "--check"]),
            step("cargo", &["clippy"]),
        ] {
            let mut previous = reuse.key(&check, &[]).unwrap();
            for component in ["cargo-fmt", "rustfmt", "cargo-clippy", "clippy-driver"] {
                for directory in [&toolchain, &local] {
                    let path = binary(directory, component);
                    let mut changed = |change: &dyn Fn(), what: &str| {
                        change();
                        let key = reuse.key(&check, &[]).unwrap();
                        assert_ne!(key, previous, "{what} {}", path.display());
                        previous = key;
                    };
                    changed(&|| write_executable(&path, "1.0\n"), "installed");
                    changed(
                        &|| {
                            fs::remove_file(&path).unwrap();
                            write_executable(&path, "1.1 replaced\n");
                        },
                        "replaced",
                    );
                    changed(&|| fs::remove_file(&path).unwrap(), "removed");
                }
            }
        }
    }

    #[test]
    fn a_toolchain_that_cannot_be_known_from_files_declines_reuse() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        let check = step("cargo", &["test"]);
        let with_path = |path: OsString| {
            let mut reuse = reuse_at(root, tools.path(), None);
            reuse.environment.insert("PATH".into(), path);
            reuse
        };
        assert!(
            with_path(tools.path().join("cargo/bin").into_os_string())
                .key(&check, &[])
                .is_some()
        );
        assert_eq!(
            with_path(tools.path().join("missing").into_os_string()).key(&check, &[]),
            None,
            "the command is not on PATH"
        );
        let relative =
            std::env::join_paths([PathBuf::from("bin"), tools.path().join("cargo/bin")]).unwrap();
        assert_eq!(
            with_path(relative).key(&check, &[]),
            None,
            "a relative PATH entry"
        );
        let shims = tools.path().join("mise/shims");
        write_executable(&binary(&shims, "cargo"), "shim\n");
        assert_eq!(
            with_path(shims.into_os_string()).key(&check, &[]),
            None,
            "a version manager's shim"
        );
    }

    #[test]
    fn installed_packages_are_bound_by_the_record_of_the_last_install() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        write_executable(&binary(&tools.path().join("cargo/bin"), "pnpm"), "pnpm\n");
        let reuse = reuse_at(root, tools.path(), None);
        let lint = step("pnpm", &["exec", "eslint", "."]);

        let none_installed = reuse.toolchain(&lint, "eslint", &[]).unwrap();
        fs::create_dir_all(root.join("node_modules/eslint")).unwrap();
        assert_eq!(
            reuse.toolchain(&lint, "eslint", &[]),
            None,
            "installed packages without a record of their install"
        );
        fs::write(root.join("node_modules/.modules.yaml"), "one\n").unwrap();
        let installed = reuse.toolchain(&lint, "eslint", &[]).unwrap();
        assert_ne!(installed, none_installed);
        fs::write(root.join("node_modules/.modules.yaml"), "after install\n").unwrap();
        assert_ne!(reuse.toolchain(&lint, "eslint", &[]).unwrap(), installed);
    }

    /// Writes `files`, commits them and reports whether `check` may reuse a pass.
    fn reusable_after(
        root: &Path,
        reuse: &Reuse,
        check: &HookStepConfig,
        files: &[(&str, &str)],
    ) -> bool {
        for (path, text) in files {
            fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            fs::write(root.join(path), text).unwrap();
        }
        commit(root, "sources");
        reuse.key(check, &[]).is_some()
    }

    #[test]
    fn go_replacements_and_workspaces_outside_the_checkout_decline_reuse() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        write_executable(&binary(&tools.path().join("cargo/bin"), "go"), "go\n");
        let check = step("go", &["test", "./..."]);
        let reuse = reuse_at(root, tools.path(), None);
        let module = "module example.com/a\n\ngo 1.22\n\nrequire example.com/c v1.0.0\n";
        let internal = format!(
            "{module}\nreplace example.com/b => ./b // tracked\n\nreplace (\n\texample.com/c v1.0.0 => example.com/d v1.2.0\n)\n"
        );
        assert!(reusable_after(
            root,
            &reuse,
            &check,
            &[
                ("go.mod", internal.as_str()),
                ("b/go.mod", "module example.com/b\n"),
                (".gitignore", "go.work\nvendor/\n"),
            ],
        ));
        let external = [
            ("replace example.com/e => ../e\n", "a single replacement"),
            (
                "replace (\n\texample.com/e v1.0.0 => /opt/e // local\n)\n",
                "a block replacement",
            ),
            (
                "replace(\n\texample.com/e => ../e\n)\n",
                "a block without a space",
            ),
            (
                "replace (\n\texample.com/e => ./missing\n)\n",
                "an untracked directory",
            ),
            ("replace example.com/e => \"../e\"\n", "a quoted path"),
            ("replace example.com/e => ..\\e\n", "a Windows path"),
            ("replace (\n\texample.com/e => ../e\n", "an unclosed block"),
        ];
        for (directive, what) in external {
            let text = format!("{module}\n{directive}");
            assert!(
                !reusable_after(root, &reuse, &check, &[("b/go.mod", text.as_str())]),
                "{what} in a nested module"
            );
            assert!(
                !reusable_after(
                    root,
                    &reuse,
                    &check,
                    &[
                        ("go.mod", text.as_str()),
                        ("b/go.mod", "module example.com/b\n")
                    ],
                ),
                "{what}"
            );
            assert!(reusable_after(
                root,
                &reuse,
                &check,
                &[("go.mod", internal.as_str())]
            ));
        }

        // An ignored workspace or vendor directory, and workspace or alternate manifest settings.
        fs::write(root.join("go.work"), "go 1.22\n\nuse .\n").unwrap();
        assert_eq!(reuse.key(&check, &[]), None, "an ignored go.work");
        let mut off = reuse_at(root, tools.path(), None);
        off.environment.insert("GOWORK".into(), "off".into());
        assert!(off.key(&check, &[]).is_some(), "GOWORK=off");
        fs::remove_file(root.join("go.work")).unwrap();
        fs::create_dir_all(root.join("vendor")).unwrap();
        fs::write(root.join("vendor/modules.txt"), "# example.com/c v1.0.0\n").unwrap();
        assert_eq!(reuse.key(&check, &[]), None, "an ignored vendor directory");
        fs::remove_dir_all(root.join("vendor")).unwrap();
        assert!(reuse.key(&check, &[]).is_some());
        let settings = tools.path().join("go.env");
        for (name, value, reusable) in [
            ("GOWORK", "/elsewhere/go.work", false),
            ("GOFLAGS", "-modfile=/elsewhere/go.mod", false),
            ("GOFLAGS", "-overlay=/elsewhere/overlay.json", false),
            ("GOFLAGS", "-mod=mod", true),
        ] {
            let mut changed = reuse_at(root, tools.path(), None);
            changed.environment.insert(name.into(), value.into());
            assert_eq!(
                changed.key(&check, &[]).is_some(),
                reusable,
                "{name}={value}"
            );
            fs::write(&settings, format!("{name}={value}\n")).unwrap();
            let mut written = reuse_at(root, tools.path(), None);
            written
                .environment
                .insert("GOENV".into(), settings.clone().into_os_string());
            assert_eq!(
                written.key(&check, &[]).is_some(),
                reusable,
                "{name}={value} in the Go environment file"
            );
        }
    }

    #[test]
    fn swift_package_paths_outside_the_checkout_decline_reuse() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        write_executable(&binary(&tools.path().join("cargo/bin"), "swift"), "swift\n");
        let check = step("swift", &["test"]);
        let reuse = reuse_at(root, tools.path(), None);
        let manifest = |dependency: &str, target: &str| {
            format!(
                "// swift-tools-version:5.9\nimport PackageDescription\n\nlet package = Package(\n    name: \"A\",\n    dependencies: [\n        .package(url: \"https://example.com/b.git\", from: \"1.0.0\"),\n        {dependency},\n    ],\n    targets: [.target(name: \"A\", path: \"{target}\")]\n)\n"
            )
        };
        let local = ".package(path: \"Packages/C\")";
        let package = |dependency: &str| manifest(dependency, "Sources/A");
        let internal = package(local);
        assert!(reusable_after(
            root,
            &reuse,
            &check,
            &[
                ("Package.swift", internal.as_str()),
                ("Sources/A/A.swift", "public struct A {}\n"),
                (
                    "Packages/C/Package.swift",
                    "// swift-tools-version:5.9\nimport PackageDescription\n\nlet package = Package(name: \"C\")\n",
                ),
                (".gitignore", ".swiftpm/\n"),
            ],
        ));
        for (dependency, what) in [
            (".package(path: \"../C\")", "a parent path"),
            (
                ".package(name: \"C\", path: \"/opt/C\")",
                "an absolute path",
            ),
            (".package(path: \"Packages/Missing\")", "an untracked path"),
            (".package(path: base + \"/C\")", "a computed path"),
            (
                ".package(url: \"file:///opt/C\", branch: \"main\")",
                "a file URL",
            ),
            (".package(url: \"../C\", branch: \"main\")", "a local URL"),
        ]
        .map(|(dependency, what)| (package(dependency), what))
        .into_iter()
        .chain([(manifest(local, "../Shared"), "a target path")])
        {
            assert!(
                !reusable_after(
                    root,
                    &reuse,
                    &check,
                    &[("Package.swift", dependency.as_str())]
                ),
                "{what}"
            );
            assert!(
                !reusable_after(
                    root,
                    &reuse,
                    &check,
                    &[
                        ("Package.swift", internal.as_str()),
                        ("Package@swift-5.9.swift", dependency.as_str()),
                    ],
                ),
                "{what} in a versioned manifest"
            );
            fs::remove_file(root.join("Package@swift-5.9.swift")).unwrap();
            assert!(reusable_after(root, &reuse, &check, &[]));
        }
        fs::create_dir_all(root.join(".swiftpm/configuration")).unwrap();
        fs::write(root.join(".swiftpm/configuration/mirrors.json"), "{}\n").unwrap();
        assert_eq!(reuse.key(&check, &[]), None, "a mirror configuration");
    }

    #[test]
    fn local_package_sources_outside_the_checkout_decline_reuse() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        write_executable(&binary(&tools.path().join("cargo/bin"), "pnpm"), "pnpm\n");
        let check = step("pnpm", &["exec", "eslint", "."]);
        let reuse = reuse_at(root, tools.path(), None);
        let internal = r#"{"name":"a","description":"Read the file: notes","workspaces":["packages/*","!packages/c"],"devDependencies":{"b":"link:packages/b","c":"file:./packages/c.tgz","d":"workspace:*","e":"npm:e@^1"}}"#;
        assert!(reusable_after(
            root,
            &reuse,
            &check,
            &[
                ("package.json", internal),
                ("packages/b/package.json", r#"{"name":"b"}"#),
                ("packages/c.tgz", "archive\n"),
                ("pnpm-workspace.yaml", "packages:\n  - 'packages/*'\n"),
                ("fixtures/broken/package.json", "{ \"name\": \n"),
            ],
        ));
        for (manifest, what) in [
            (
                r#"{"dependencies":{"d":"../d"}}"#,
                "a relative path outside",
            ),
            (r#"{"dependencies":{"d":"link:../d"}}"#, "a link outside"),
            (r#"{"dependencies":{"d":"file:../d"}}"#, "a file outside"),
            (
                r#"{"dependencies":{"d":"portal:/opt/d"}}"#,
                "an absolute portal",
            ),
            (r#"{"dependencies":{"d":"file:///opt/d"}}"#, "a file URL"),
            (
                r#"{"dependencies":{"d":"link:packages/missing"}}"#,
                "an untracked link",
            ),
            (
                r#"{"dependencies":{"d":"npm:d@file:../d"}}"#,
                "an aliased file",
            ),
            (r#"{"pnpm":{"overrides":{"d":"link:../d"}}}"#, "an override"),
            (r#"{"resolutions":{"d@file:../d":"1"}}"#, "a resolution key"),
            (
                r#"{"workspaces":{"packages":["../../../shared/*"]}}"#,
                "an outer workspace",
            ),
        ] {
            assert!(
                !reusable_after(
                    root,
                    &reuse,
                    &check,
                    &[("packages/b/package.json", manifest)]
                ),
                "{what}"
            );
            assert!(reusable_after(
                root,
                &reuse,
                &check,
                &[("packages/b/package.json", r#"{"name":"b"}"#)],
            ));
        }
        for (workspace, what) in [
            (
                "packages:\n  - '../shared/*'\n",
                "an outer workspace package",
            ),
            (
                "packages:\n  - /opt/shared\n",
                "an absolute workspace package",
            ),
            ("overrides:\n  d: link:../d\n", "a workspace override"),
        ] {
            assert!(
                !reusable_after(root, &reuse, &check, &[("pnpm-workspace.yaml", workspace)]),
                "{what}"
            );
        }
        assert!(reusable_after(
            root,
            &reuse,
            &check,
            &[("pnpm-workspace.yaml", "packages:\n  - 'packages/*'\n")],
        ));
        assert!(
            !reusable_after(
                root,
                &reuse,
                &check,
                &[("fixtures/broken/package.json", "{ \"d\": \"link:../d\"\n")],
            ),
            "an unparsed manifest with a local source"
        );
    }

    fn with_inputs(mut check: HookStepConfig, inputs: &[&str]) -> HookStepConfig {
        check.inputs = inputs.iter().map(|input| (*input).to_owned()).collect();
        check
    }

    /// A Cargo project whose sources are under `src`, beside a `docs` directory.
    fn cargo_project(root: &Path) {
        for (path, text) in [
            ("Cargo.toml", "[package]\nname = \"a\"\n\n[workspace]\n"),
            ("Cargo.lock", "version = 4\n"),
            ("src/lib.rs", "pub fn one() {}\n"),
            ("docs/guide.md", "one\n"),
            (".gitignore", "/target/\n/src/generated/\n"),
        ] {
            fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            fs::write(root.join(path), text).unwrap();
        }
        commit(root, "project");
    }

    #[test]
    fn declared_inputs_reuse_a_pass_on_another_commit_with_the_same_inputs() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        cargo_project(root);
        let check = with_inputs(
            step("cargo", &["test"]),
            &["src/", "Cargo.toml", "Cargo.lock"],
        );
        let reuse = reuse_at(
            root,
            tools.path(),
            Some(b"refs/heads/main a refs/heads/main b\n"),
        );
        let key = reuse.key(&check, &[]).unwrap();
        reuse.settle(&key, &check, &[], &passed(&check));
        let plain = step("cargo", &["test"]);
        let plain_key = reuse.key(&plain, &[]).unwrap();

        // Another commit, a new ref, other push input and build output outside the inputs.
        fs::write(root.join("docs/guide.md"), "two\n").unwrap();
        commit(root, "docs");
        git(root, &["tag", "v1"]);
        fs::create_dir_all(root.join("target/debug")).unwrap();
        fs::write(root.join("target/debug/output"), "built\n").unwrap();
        let other_push = reuse_at(
            root,
            tools.path(),
            Some(b"refs/heads/main c refs/heads/main a\n"),
        );
        assert_eq!(other_push.key(&check, &[]).as_deref(), Some(key.as_str()));
        assert!(other_push.lookup(&key).is_some());

        // Without declared inputs, another commit is other evidence.
        assert_ne!(reuse.key(&plain, &[]).unwrap(), plain_key);

        // A changed, added or ignored input, or a changed toolchain, is other evidence.
        fs::write(root.join("src/lib.rs"), "pub fn two() {}\n").unwrap();
        commit(root, "source");
        let changed = reuse.key(&check, &[]).unwrap();
        assert_ne!(changed, key);
        fs::write(root.join("src/extra.rs"), "\n").unwrap();
        commit(root, "added");
        let added = reuse.key(&check, &[]).unwrap();
        assert_ne!(added, changed);
        fs::create_dir_all(root.join("src/generated")).unwrap();
        fs::write(root.join("src/generated/table.rs"), "\n").unwrap();
        let generated = reuse.key(&check, &[]).unwrap();
        assert_ne!(generated, added, "an ignored file among the inputs");
        write_executable(
            &binary(&tools.path().join("rustup/toolchains/stable/bin"), "rustc"),
            "rustc 1.1\n",
        );
        assert_ne!(
            reuse.key(&check, &[]).unwrap(),
            generated,
            "a new toolchain"
        );
    }

    #[test]
    fn declared_inputs_fail_closed_and_say_why() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        cargo_project(root);
        let reuse = reuse_at(root, tools.path(), None);
        let reason = |check: &HookStepConfig, reuse: &Reuse| reuse.explain(check, &[]).unwrap_err();

        let missing_lock = with_inputs(step("cargo", &["test"]), &["src", "Cargo.toml"]);
        assert!(reason(&missing_lock, &reuse).contains("`Cargo.lock`"));
        let manifests = with_inputs(step("cargo", &["test"]), &["missing/**", "Cargo.*"]);
        assert!(
            reuse.key(&manifests, &[]).is_some(),
            "manifests alone are inputs"
        );
        let none = with_inputs(step("cargo", &["test"]), &["missing/**"]);
        assert!(reason(&none, &reuse).contains("no tracked file"));

        let check = with_inputs(step("cargo", &["test"]), &["src", "Cargo.*"]);
        let exposed = Reuse {
            push_range: true,
            ..reuse_at(root, tools.path(), None)
        };
        assert!(reason(&check, &exposed).contains("push range"));

        fs::write(root.join("docs/guide.md"), "edited\n").unwrap();
        assert!(reason(&check, &reuse).contains("uncommitted"));
        fs::write(root.join("docs/guide.md"), "one\n").unwrap();

        let mut custom = check.clone();
        custom
            .env
            .insert("RUSTFLAGS".to_owned(), "-D warnings".to_owned());
        assert!(reason(&custom, &reuse).contains("environment"));
        assert!(
            reason(&with_inputs(step("sh", &["ci.sh"]), &["src"]), &reuse).contains("recognized")
        );

        let key = reuse.key(&check, &[]).unwrap();
        assert!(reuse.recorded(&key).unwrap_err().contains("no pass"));
        let focused = Reuse {
            lookup: false,
            ..reuse_at(root, tools.path(), None)
        };
        assert!(focused.recorded(&key).unwrap_err().contains("--step"));
    }

    #[test]
    fn a_pre_commit_pass_on_staged_inputs_is_reused_after_the_commit() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        cargo_project(root);
        let check = with_inputs(step("cargo", &["test"]), &["src/", "Cargo.*"]);
        let staged = staged_at(root, tools.path());
        let pushed = reuse_at(
            root,
            tools.path(),
            Some(b"refs/heads/main a refs/heads/main b\n"),
        );

        // Staged changes, including a deletion outside the inputs, with a matching work tree.
        fs::write(root.join("src/lib.rs"), "pub fn two() {}\n").unwrap();
        fs::write(root.join("src/extra.rs"), "\n").unwrap();
        git(root, &["add", "src"]);
        git(root, &["rm", "--quiet", "docs/guide.md"]);
        let key = staged.key(&check, &[]).unwrap();
        staged.settle(&key, &check, &[], &passed(&check));
        assert!(staged.lookup(&key).is_some());
        assert!(
            pushed
                .explain(&check, &[])
                .unwrap_err()
                .contains("uncommitted"),
            "pre-push still requires a clean commit"
        );

        commit(root, "staged");
        assert_eq!(pushed.key(&check, &[]).as_deref(), Some(key.as_str()));
        assert!(pushed.lookup(&key).is_some());
        assert_eq!(staged.key(&check, &[]).as_deref(), Some(key.as_str()));

        // A pre-commit step without declared inputs never takes part.
        let plain = step("cargo", &["test"]);
        assert!(!staged.applies(&plain));
        assert!(pushed.applies(&plain));
        assert!(
            staged
                .explain(&plain, &[])
                .unwrap_err()
                .contains("declared")
        );
    }

    #[test]
    fn a_work_tree_that_differs_from_the_index_runs_pre_commit_steps() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        cargo_project(root);
        let check = with_inputs(step("cargo", &["test"]), &["src/", "Cargo.*"]);
        let staged = staged_at(root, tools.path());
        let reason = |staged: &Reuse| staged.explain(&check, &[]).unwrap_err();
        assert!(staged.key(&check, &[]).is_some(), "a clean checkout");

        // Partial staging: the index holds one version and the work tree another.
        fs::write(root.join("src/lib.rs"), "pub fn two() {}\n").unwrap();
        git(root, &["add", "src/lib.rs"]);
        assert!(staged.key(&check, &[]).is_some());
        fs::write(root.join("src/lib.rs"), "pub fn three() {}\n").unwrap();
        assert!(reason(&staged).contains("differs from the index"));
        // An unstaged change outside the inputs counts too.
        fs::write(root.join("src/lib.rs"), "pub fn two() {}\n").unwrap();
        fs::write(root.join("docs/guide.md"), "edited\n").unwrap();
        assert!(reason(&staged).contains("differs from the index"));
        fs::write(root.join("docs/guide.md"), "one\n").unwrap();
        assert!(staged.key(&check, &[]).is_some());

        for (path, what) in [
            ("notes.txt", "an untracked file"),
            ("src/new.rs", "intent to add"),
        ] {
            fs::write(root.join(path), "\n").unwrap();
            if what == "intent to add" {
                git(root, &["add", "--intent-to-add", path]);
            }
            assert!(reason(&staged).contains("differs from the index"), "{what}");
            if what == "intent to add" {
                git(root, &["rm", "--quiet", "--cached", path]);
            }
            fs::remove_file(root.join(path)).unwrap();
            assert!(staged.key(&check, &[]).is_some(), "{what} removed");
        }

        git(root, &["update-index", "--skip-worktree", "docs/guide.md"]);
        assert!(reason(&staged).contains("hidden"), "a skip-worktree entry");
        git(
            root,
            &["update-index", "--no-skip-worktree", "docs/guide.md"],
        );
        git(
            root,
            &["update-index", "--assume-unchanged", "docs/guide.md"],
        );
        assert!(
            reason(&staged).contains("hidden"),
            "an assume-unchanged entry"
        );
        git(
            root,
            &["update-index", "--no-assume-unchanged", "docs/guide.md"],
        );

        // A conflicted path, entered in the index as stages 1 to 3.
        let blob = crate::git::output(root, &["rev-parse", "HEAD:docs/guide.md"]).unwrap();
        let blob = String::from_utf8(blob.stdout).unwrap();
        let blob = blob.trim_end();
        let entries = format!(
            "0 {zero}\tdocs/guide.md\n100644 {blob} 1\tdocs/guide.md\n100644 {blob} 2\tdocs/guide.md\n100644 {blob} 3\tdocs/guide.md\n",
            zero = "0".repeat(blob.len())
        );
        let mut update = crate::git::command(root);
        update
            .args(["update-index", "--index-info"])
            .stdin(std::process::Stdio::piped());
        let mut child = update.spawn().unwrap();
        io::Write::write_all(&mut child.stdin.take().unwrap(), entries.as_bytes()).unwrap();
        assert!(child.wait().unwrap().success());
        assert!(
            reason(&staged).contains("differs from the index"),
            "a conflict"
        );
    }

    /// A changed Pawl policy must not reuse a pass whose declared inputs left it out.
    #[test]
    fn declared_inputs_must_include_the_pawl_policy() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        write_executable(&binary(&tools.path().join("cargo/bin"), "pawl"), "pawl\n");
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/index.ts"), "export {}\n").unwrap();
        fs::write(root.join("pawl.config.json"), "{}\n").unwrap();
        commit(root, "pawl");
        let reuse = reuse_at(root, tools.path(), None);

        let narrow = with_inputs(step("pawl", &["check"]), &["src/"]);
        let reason = reuse.explain(&narrow, &[]).unwrap_err();
        assert!(reason.contains("`pawl.config.json`"), "{reason}");
        let covered = with_inputs(step("pawl", &["check"]), &["src/", "pawl.config.json"]);
        assert!(reuse.key(&covered, &[]).is_some());
    }

    /// A changed Pawl baseline must not reuse a pass whose declared inputs left it out.
    #[test]
    fn declared_inputs_must_include_the_tracked_pawl_baseline() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        write_executable(&binary(&tools.path().join("cargo/bin"), "pawl"), "pawl\n");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/index.ts"), "export {}\n").unwrap();
        // A similar-looking file elsewhere is not Pawl's baseline.
        fs::write(root.join("src/baseline.json"), "{}\n").unwrap();
        commit(root, "sources");
        let reuse = reuse_at(root, tools.path(), None);
        let narrow = with_inputs(step("pawl", &["check"]), &["src/"]);
        assert!(
            reuse.key(&narrow, &[]).is_some(),
            "no baseline is tracked yet"
        );

        fs::create_dir(root.join(".pawl")).unwrap();
        fs::write(root.join(".pawl/baseline.json"), "{}\n").unwrap();
        commit(root, "baseline");
        let reuse = reuse_at(root, tools.path(), None);
        let reason = reuse.explain(&narrow, &[]).unwrap_err();
        assert!(reason.contains("`.pawl/baseline.json`"), "{reason}");
        let covered = with_inputs(step("pawl", &["check"]), &["src/", ".pawl/baseline.json"]);
        assert!(reuse.key(&covered, &[]).is_some());
    }

    #[test]
    fn tool_files_that_declared_inputs_must_include() {
        for (tool, node, path) in [
            ("cargo", false, "Cargo.lock"),
            ("cargo", false, "crates/a/Cargo.toml"),
            ("cargo", false, ".cargo/config.toml"),
            ("go", false, "go.sum"),
            ("swift", false, "Package@swift-5.9.swift"),
            ("eslint", true, "eslint.config.js"),
            ("tsc", true, "packages/a/tsconfig.build.json"),
            ("vitest", true, "pnpm-lock.yaml"),
            ("pawl", true, "pawl.config.json"),
            ("pawl", true, "pawl.config.ts"),
            ("pawl", true, ".oxlintrc.json"),
            ("pawl", true, "packages/a/.prettierrc"),
            ("pawl", true, ".prettierignore"),
            ("pawl", true, ".editorconfig"),
            ("pawl", true, "packages/a/.gitignore"),
            ("pawl", true, ".pawl/baseline.json"),
            ("biome", true, ".editorconfig"),
            ("biome", true, ".gitignore"),
        ] {
            assert!(always_read(tool, &[], node, path), "{tool} {path}");
        }
        for (tool, node, path) in [
            ("cargo", false, "config.toml"),
            ("cargo", false, "package.json"),
            ("cargo", false, "rustfmt.toml"),
            ("cargo", false, "clippy.toml"),
            ("go", false, "Cargo.toml"),
            ("eslint", true, "src/index.ts"),
            // Pawl's engines and Biome's settings are not inputs of other Node commands.
            ("eslint", true, "pawl.config.json"),
            ("tsc", true, ".oxlintrc.json"),
            ("vitest", true, ".prettierrc"),
            ("eslint", true, ".editorconfig"),
            ("tsc", true, ".gitignore"),
            // Only Pawl's own baseline at the root, not similar names or other tools' baselines.
            ("eslint", true, ".pawl/baseline.json"),
            ("pawl", true, "baseline.json"),
            ("pawl", true, ".pawl/cache.json"),
            ("pawl", true, ".pawl/baseline.json.bak"),
            ("pawl", true, ".pawl/nested/baseline.json"),
            ("pawl", true, "packages/a/.pawl/baseline.json"),
            ("pawl", true, "pawl/baseline.json"),
            ("pawl", true, ".quality-baseline.json"),
        ] {
            assert!(!always_read(tool, &[], node, path), "{tool} {path}");
        }
        for (configuration, path) in [
            (&RUSTFMT_CONFIG, "rustfmt.toml"),
            (&RUSTFMT_CONFIG, "crates/a/.rustfmt.toml"),
            (&CLIPPY_CONFIG, "clippy.toml"),
            (&CLIPPY_CONFIG, "crates/a/.clippy.toml"),
        ] {
            assert!(always_read("cargo", configuration, false, path), "{path}");
        }
        assert!(!always_read("cargo", &RUSTFMT_CONFIG, false, "clippy.toml"));
        assert!(!always_read(
            "cargo",
            &CLIPPY_CONFIG,
            false,
            ".rustfmt.toml"
        ));
    }

    /// `cargo fmt` and `cargo clippy` find their configuration above the checkout, in the
    /// user's directories and in ignored directories, which a clean commit does not bind.
    /// Declared inputs keep the ignored files out of every other part of the key.
    #[test]
    fn driver_configuration_outside_the_commit_changes_only_its_own_key() {
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().join("repository");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "--quiet"]);
        fs::write(root.join(".gitignore"), "/local/\n").unwrap();
        commit(&root, "first");
        let tools = tools();
        let conf = tools.path().join("clippy-conf");
        fs::create_dir(&conf).unwrap();
        let mut reuse = reuse_at(&root, tools.path(), None);
        reuse
            .environment
            .insert("CLIPPY_CONF_DIR".into(), conf.clone().into_os_string());
        let checks = [
            step("cargo", &["fmt", "--check"]),
            step("cargo", &["clippy"]),
            step("cargo", &["test"]),
        ]
        .map(|check| with_inputs(check, &[".gitignore"]));
        let keys = || {
            checks
                .iter()
                .map(|check| reuse.key(check, &[]).unwrap())
                .collect::<Vec<_>>()
        };
        let mut previous = keys();
        let mut changed = |path: PathBuf, text: &str, reader: usize| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            let current = keys();
            for (index, (before, after)) in previous.iter().zip(&current).enumerate() {
                if index == reader {
                    assert_ne!(before, after, "{}", path.display());
                } else {
                    assert_eq!(before, after, "{}", path.display());
                }
            }
            previous = current;
        };
        changed(outer.path().join("rustfmt.toml"), "max_width = 80\n", 0);
        changed(outer.path().join("rustfmt.toml"), "max_width = 90\n", 0);
        changed(
            tools.path().join("home/.rustfmt.toml"),
            "tab_spaces = 4\n",
            0,
        );
        changed(root.join("local/.rustfmt.toml"), "tab_spaces = 2\n", 0);
        changed(outer.path().join("clippy.toml"), "msrv = \"1.70\"\n", 1);
        changed(conf.join("clippy.toml"), "msrv = \"1.80\"\n", 1);
        changed(root.join("local/.clippy.toml"), "msrv = \"1.81\"\n", 1);

        #[cfg(unix)]
        {
            let link = root.join("local/clippy.toml");
            std::os::unix::fs::symlink(conf.join("clippy.toml"), link).unwrap();
            assert_eq!(reuse.key(&checks[1], &[]), None, "an ignored symlink");
            assert!(
                reuse.key(&checks[0], &[]).is_some(),
                "rustfmt never reads it"
            );
        }
    }

    /// Declared inputs of `cargo fmt` and `cargo clippy` must include the tracked driver
    /// configuration, which `cargo test` never reads.
    #[test]
    fn declared_inputs_must_include_tracked_driver_configuration() {
        let temp = repository();
        let root = temp.path();
        let tools = tools();
        cargo_project(root);
        fs::write(root.join("rustfmt.toml"), "max_width = 100\n").unwrap();
        fs::write(root.join(".clippy.toml"), "msrv = \"1.80\"\n").unwrap();
        commit(root, "drivers");
        let reuse = reuse_at(root, tools.path(), None);
        let inputs = ["src/", "Cargo.toml", "Cargo.lock"];
        for (args, missing) in [
            (&["fmt", "--check"][..], "`rustfmt.toml`"),
            (&["clippy"][..], "`.clippy.toml`"),
        ] {
            let narrow = with_inputs(step("cargo", args), &inputs);
            let reason = reuse.explain(&narrow, &[]).unwrap_err();
            assert!(reason.contains(missing), "{reason}");
        }
        assert!(
            reuse
                .key(&with_inputs(step("cargo", &["test"]), &inputs), &[])
                .is_some()
        );
        let covered = with_inputs(
            step("cargo", &["fmt", "--check"]),
            &["src/", "Cargo.toml", "Cargo.lock", "rustfmt.toml"],
        );
        assert!(reuse.key(&covered, &[]).is_some());
    }
}
