use std::fs::File;
use std::io::{self, IsTerminal, Read};
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result};
use tempfile::NamedTempFile;

use super::RunMode;
use crate::config::HookConfig;
use crate::git::output as git;

#[derive(Default)]
pub(super) struct HookInput {
    updates: Option<NamedTempFile>,
    expose_range: bool,
    range_record: Option<Vec<u8>>,
}

impl HookInput {
    pub(super) fn prepare(event: &str, hook: &HookConfig, mode: &RunMode) -> Result<Self> {
        let mut input = Self {
            expose_range: hook.expose_push_range,
            ..Self::default()
        };
        if event != "pre-push"
            || !matches!(mode, RunMode::Hook)
            || (hook.steps.len() == 1 && !input.expose_range)
            || io::stdin().is_terminal()
        {
            return Ok(input);
        }

        // Git provides a finite stream. Spool it once so that even a step
        // leaving a background reader cannot consume the next step's records.
        let mut updates =
            NamedTempFile::new().context("could not create temporary pre-push input")?;
        let bytes = io::copy(&mut io::stdin().lock(), &mut updates)
            .context("could not capture Git pre-push input")?;
        // Only the optional single-update inspection needs memory. Every
        // byte is still replayed for large pushes and unusual ref names.
        if input.expose_range && bytes <= 64 * 1024 {
            let mut record = Vec::new();
            updates.reopen()?.read_to_end(&mut record)?;
            input.range_record = Some(record);
        }
        input.updates = Some(updates);
        Ok(input)
    }

    pub(super) fn configure(&self, root: &Path, command: &mut Command) -> io::Result<()> {
        if self.expose_range {
            command
                .env_remove("QUALITY_PUSH_BASE")
                .env_remove("QUALITY_PUSH_HEAD");
            // A previous step can change the checkout even when it succeeds.
            if let Some((base, head)) = self
                .range_record
                .as_deref()
                .and_then(|record| verified_range(root, record))
            {
                command
                    .env("QUALITY_PUSH_BASE", base)
                    .env("QUALITY_PUSH_HEAD", head);
            }
        }
        // Open a new, read-only file description for each child. Cloned
        // descriptors share an offset, which would lose later readers' input.
        let stdin = match &self.updates {
            Some(updates) => Stdio::from(File::open(updates.path())?),
            None => Stdio::inherit(),
        };
        command.stdin(stdin);
        Ok(())
    }
}

fn verified_range(root: &Path, record: &[u8]) -> Option<(String, String)> {
    let line = std::str::from_utf8(record).ok()?.strip_suffix('\n')?;
    let mut fields = line.split(' ');
    let (local, head, remote, base) = (
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
    );
    if fields.next().is_some()
        || line.bytes().any(|byte| byte.is_ascii_control())
        || !(local == "HEAD" || local.starts_with("refs/heads/"))
        || !remote.starts_with("refs/heads/")
        || !matches!(head.len(), 40 | 64)
        || base.len() != head.len()
        || ![head, base].iter().all(|id| {
            id.bytes().all(|byte| byte.is_ascii_hexdigit()) && id.bytes().any(|byte| byte != b'0')
        })
    {
        return None;
    }
    let checkout = git(root, &["rev-parse", "--verify", "HEAD"]).ok()?;
    if !checkout.status.success() || std::str::from_utf8(&checkout.stdout).ok()?.trim_end() != head
    {
        return None;
    }
    if !git(root, &["merge-base", "--is-ancestor", base, head])
        .ok()?
        .status
        .success()
    {
        return None;
    }
    let status = git(
        root,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ],
    )
    .ok()?;
    // Index flags can hide edits from `status`; such a checkout gets full checks.
    (status.status.success()
        && status.stdout.is_empty()
        && crate::impact::hidden_index_entry(root).ok()?.is_none())
    .then(|| (base.to_owned(), head.to_owned()))
}
