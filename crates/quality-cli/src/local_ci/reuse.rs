//! Reusing a pre-push step's pass when the same step runs again on identical inputs.
//!
//! A pass is evidence only for this clone: records live in the Git directory, which Git never
//! transfers and a CI checkout never restores, and CI runs neither read nor write them. A record
//! binds the Quality release, platform, cache salt, the step's configuration and `PATH`, the
//! checked-out commit with a clean work tree, every ref, and Git's exact push input. It expires
//! after [`FRESH_FOR`], and a failure or a changed checkout removes it.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{LocalCiStatus, LocalCiStepResult, RunMode, pre_push};
use crate::config::{Config, HookStepConfig};

const SCHEMA_VERSION: u8 = 1;
/// Bound how long a pass remains valid even with the same commit and toolchain.
const FRESH_FOR: Duration = Duration::from_secs(60 * 60);

pub(super) struct Reuse {
    root: PathBuf,
    directory: PathBuf,
    /// Whether recorded passes may serve this run. A focused `--step` run only records.
    lookup: bool,
    /// Git's push input, or `None` when the steps receive none.
    push: Option<Vec<u8>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema_version: u8,
    quality_version: String,
    key: String,
    recorded_at_unix_ms: u128,
}

impl Reuse {
    /// Reuse for a pre-push run outside CI whose cache is enabled, or `None`.
    pub(super) fn prepare(
        root: &Path,
        config: &Config,
        hook_name: &str,
        mode: &RunMode,
        input: &pre_push::HookInput,
    ) -> Option<Self> {
        if hook_name != "pre-push"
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
        })
    }

    /// The key of a step on the current checkout, or `None` when its pass must not be reused.
    pub(super) fn key(&self, step: &HookStepConfig, hook_args: &[OsString]) -> Option<String> {
        if always_runs(&self.root, step) {
            return None;
        }
        let head = pre_push::clean_head(&self.root)?;
        // Steps can read the branch, tags or remote-tracking refs, such as a merge base.
        let symbolic = git_stdout(&self.root, &["rev-parse", "--symbolic-full-name", "HEAD"])?;
        let refs = git_stdout(&self.root, &["show-ref", "--head"])?;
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
        let salt = std::env::var_os(crate::cache::SALT_VARIABLE).unwrap_or_default();
        field("salt", salt.as_encoded_bytes());
        field(
            "path",
            std::env::var_os("PATH")
                .unwrap_or_default()
                .as_encoded_bytes(),
        );
        field("step", serde_json::to_string(step).ok()?.as_bytes());
        field("args", format!("{passed_args:?}").as_bytes());
        field("head", head.as_bytes());
        field("symbolic", &symbolic);
        field("refs", &refs);
        match &self.push {
            Some(records) => field("push", records),
            None => field("no-push", &[]),
        }
        Some(hex(&hasher.finalize()))
    }

    /// How long ago a still-fresh pass was recorded under `key`.
    pub(super) fn lookup(&self, key: &str) -> Option<u128> {
        if !self.lookup {
            return None;
        }
        let path = self.path(key);
        if !fs::symlink_metadata(&path).ok()?.is_file() {
            return None;
        }
        let record: Record = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
        let age = now_ms().checked_sub(record.recorded_at_unix_ms)?;
        (record.schema_version == SCHEMA_VERSION
            && record.quality_version == env!("CARGO_PKG_VERSION")
            && record.key == key
            && age <= FRESH_FOR.as_millis())
        .then_some(age)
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
}

/// Only known source checks can be reused. Never guess what a shell, arbitrary
/// executable, install script or package lifecycle hook might do.
fn always_runs(root: &Path, step: &HookStepConfig) -> bool {
    if step.pass_hook_args || !step.env.is_empty() || step.working_directory.is_some() {
        return true;
    }
    if step.name.as_deref().is_some_and(|name| {
        let name = name.to_ascii_lowercase();
        [
            "audit",
            "live",
            "deploy",
            "secret",
            "security",
            "smoke",
            "publish",
            "credential",
            "device",
        ]
        .iter()
        .any(|word| name.contains(word))
    }) {
        return true;
    }
    let Some(program) = step.command.to_str() else {
        return true;
    };
    let args = step.args.iter().map(String::as_str).collect::<Vec<_>>();
    let source_check = |words: &[&str]| {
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
    };
    if !matches!(program, "pnpm" | "npm" | "yarn" | "bun") {
        return !source_check(&std::iter::once(program).chain(args).collect::<Vec<_>>());
    }
    let name = match args.as_slice() {
        ["exec", rest @ ..] if program == "pnpm" => return !source_check(rest),
        [name] | ["run", name] if matches!(*name, "test" | "lint" | "typecheck" | "type-check") => {
            *name
        }
        _ => return true,
    };
    let manifest = root.join("package.json");
    if !manifest.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        return true;
    }
    let Some(manifest) = fs::read(manifest)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    else {
        return true;
    };
    let scripts = &manifest["scripts"];
    scripts.get(format!("pre{name}")).is_some()
        || scripts.get(format!("post{name}")).is_some()
        || !scripts[name].as_str().is_some_and(|script| {
            !script.contains(['\n', '\r'])
                && source_check(&script.split_ascii_whitespace().collect::<Vec<_>>())
        })
}

fn git_stdout(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let output = crate::git::output(root, args).ok()?;
    output.status.success().then_some(output.stdout)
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
    use std::collections::BTreeMap;

    fn step(command: &str, args: &[&str]) -> HookStepConfig {
        HookStepConfig {
            name: None,
            command: PathBuf::from(command),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            working_directory: None,
            env: BTreeMap::new(),
            pass_hook_args: false,
            covers: Vec::new(),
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

    fn reuse_at(root: &Path, push: Option<&[u8]>) -> Reuse {
        Reuse {
            root: root.to_path_buf(),
            directory: root.join(".git/quality/passes"),
            lookup: true,
            push: push.map(<[u8]>::to_vec),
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
    }

    #[test]
    fn a_pass_is_reused_only_on_the_same_clean_commit_and_push() {
        let temp = repository();
        let root = temp.path();
        let check = step("cargo", &["test"]);
        let reuse = reuse_at(root, Some(b"refs/heads/main a refs/heads/main b\n"));

        let key = reuse.key(&check, &[]).unwrap();
        assert_eq!(reuse.lookup(&key), None);
        reuse.settle(&key, &check, &[], &passed(&check));
        assert!(reuse.lookup(&key).is_some());

        // Another push, no push input or another step configuration is other evidence.
        let other_push = reuse_at(root, Some(b"refs/heads/main a refs/heads/other b\n"));
        assert_ne!(other_push.key(&check, &[]).unwrap(), key);
        assert_ne!(reuse_at(root, None).key(&check, &[]).unwrap(), key);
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

    #[test]
    fn failed_stale_damaged_and_focused_evidence_is_not_reused() {
        let temp = repository();
        let root = temp.path();
        let check = step("cargo", &["test"]);
        let reuse = reuse_at(root, None);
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
            ..reuse_at(root, None)
        };
        assert_eq!(focused.lookup(&key), None, "`--step` always runs the step");
        assert!(reuse.lookup(&key).is_some());
    }
}
