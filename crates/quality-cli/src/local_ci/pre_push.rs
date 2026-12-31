use std::ffi::OsString;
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
        if event != "pre-push" || !matches!(mode, RunMode::Hook) || io::stdin().is_terminal() {
            return Ok(input);
        }

        // Git provides a finite stream. Spool it once so that even a step
        // leaving a background reader cannot consume the next step's records,
        // and so that a reused pass is bound to exactly these records.
        let mut updates =
            NamedTempFile::new().context("could not create temporary pre-push input")?;
        let bytes = io::copy(&mut io::stdin().lock(), &mut updates)
            .context("could not capture Git pre-push input")?;
        // Only the optional single-update inspection needs memory. Every
        // byte is still replayed for large pushes and unusual ref names.
        if bytes <= 64 * 1024 {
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

    /// Never defer checks for an unrelated checkout, tag or multi-ref push, or for a push whose
    /// destination is not GitHub, where no workflow runs afterwards.
    pub(super) fn push_destination(&self, root: &Path, hook_args: &[OsString]) -> Option<&str> {
        let record = self.range_record.as_deref()?;
        // Git passes the remote name and URL. Any push, including one from a launcher that
        // predates `QUALITY_HOOK`, must name a GitHub destination before CI owns a step.
        let pushing = !hook_args.is_empty()
            || crate::hooks::launched_by_git("pre-push")
            || std::env::var_os("GIT_EXEC_PATH").is_some();
        let github = hook_args
            .get(1)
            .and_then(|url| url.to_str())
            .is_some_and(github_remote);
        if pushing && !github {
            return None;
        }
        if record.is_empty() {
            // Manual previews can only assume coverage from all-branch workflows.
            return (!pushing).then_some("");
        }
        let line = std::str::from_utf8(record).ok()?.strip_suffix('\n')?;
        let fields = line.split(' ').collect::<Vec<_>>();
        let [local, head, remote, base] = fields.as_slice() else {
            return None;
        };
        let branch = remote.strip_prefix("refs/heads/")?;
        (!branch.is_empty()
            && (*local == "HEAD" || local.starts_with("refs/heads/"))
            && !line.contains(['\r', '\n'])
            && base.len() == head.len()
            && base.bytes().all(|b| b.is_ascii_hexdigit())
            && clean_head(root).as_deref() == Some(*head)
            && !actions_may_skip(root, base, head))
        .then_some(branch)
    }

    /// Oversized input is still replayed, but is never loaded for reuse.
    pub(super) fn records(&self) -> Option<Option<Vec<u8>>> {
        if self.updates.is_some() {
            self.range_record.clone().map(Some)
        } else {
            Some(None)
        }
    }
}

/// Only explicit GitHub destinations can hand checks to Actions. SSH aliases, mirrors and
/// local paths containing "github.com" do not establish where the push goes.
fn github_remote(url: &str) -> bool {
    let (authority, path) = if let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("ssh://"))
    {
        let Some((authority, path)) = rest.split_once('/') else {
            return false;
        };
        let authority = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        let host = match authority.split_once(':') {
            Some((host, port)) if port.parse::<u16>().is_ok() => host,
            Some(_) => return false,
            None => authority,
        };
        (host, path)
    } else {
        let Some((authority, path)) = url.split_once(':') else {
            return false;
        };
        if authority.contains('/') {
            return false;
        }
        (
            authority
                .rsplit_once('@')
                .map_or(authority, |(_, host)| host),
            path,
        )
    };
    if !authority.eq_ignore_ascii_case("github.com") {
        return false;
    }
    let path = path.strip_suffix('/').unwrap_or(path);
    let path = path.strip_suffix(".git").unwrap_or(path);
    let Some((owner, name)) = path.split_once('/') else {
        return false;
    };
    [owner, name].iter().all(|part| {
        !part.is_empty()
            && !matches!(*part, "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    })
}

/// Keep checks local if the range is uncertain or too large to inspect cheaply.
/// A remote-tracking ref can belong to a different destination, so a new branch
/// must account for its history even if some commits are already on a mirror.
fn actions_may_skip(root: &Path, base: &str, head: &str) -> bool {
    let Ok(shallow) = git(root, &["rev-parse", "--is-shallow-repository"]) else {
        return true;
    };
    if !shallow.status.success() || shallow.stdout.trim_ascii() != b"false" {
        return true;
    }
    let range = if base.bytes().all(|byte| byte == b'0') {
        head.to_owned()
    } else {
        format!("{base}..{head}")
    };
    let Ok(log) = git(
        root,
        &["log", "-z", "--format=%B", "--max-count=101", &range, "--"],
    ) else {
        return true;
    };
    // An empty range (for example a rewind) cannot establish coverage of HEAD.
    !log.status.success()
        || log.stdout.is_empty()
        || log.stdout.iter().filter(|byte| **byte == 0).count() > 100
        || suppresses_actions(&String::from_utf8_lossy(&log.stdout))
}

fn suppresses_actions(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    [
        "[skip ci]",
        "[ci skip]",
        "[no ci]",
        "[skip actions]",
        "[actions skip]",
        "skip-checks: true",
        "skip-checks:true",
    ]
    .iter()
    .any(|marker| message.contains(marker))
}

/// The commit checked out at `root` when the work tree, the index and submodules match it
/// exactly. Index flags can hide edits from `status`, so such a checkout has none.
pub(super) fn clean_head(root: &Path) -> Option<String> {
    let checkout = git(root, &["rev-parse", "--verify", "HEAD"]).ok()?;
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
    (checkout.status.success()
        && status.status.success()
        && status.stdout.is_empty()
        && crate::impact::hidden_index_entry(root).ok()?.is_none())
    .then(|| String::from_utf8(checkout.stdout).ok())
    .flatten()
    .map(|head| head.trim_end().to_owned())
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
    // A checkout with edits, or with index flags that hide them, gets full checks.
    (clean_head(root)? == head
        && git(root, &["merge-base", "--is-ancestor", base, head])
            .ok()?
            .status
            .success())
    .then(|| (base.to_owned(), head.to_owned()))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;

    use super::{HookInput, github_remote, suppresses_actions};

    fn git(root: &Path, args: &[&str]) -> String {
        let output = crate::git::output(root, args).unwrap();
        assert!(output.status.success(), "git {args:?} failed: {output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    }

    fn commit(root: &Path, message: &str) -> String {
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
                "--allow-empty",
                "--message",
                message,
            ],
        );
        git(root, &["rev-parse", "HEAD"])
    }

    fn destination(root: &Path, base: &str, head: &str) -> Option<String> {
        let input = HookInput {
            range_record: Some(format!("HEAD {head} refs/heads/main {base}\n").into_bytes()),
            ..HookInput::default()
        };
        let args = [
            OsString::from("origin"),
            OsString::from("https://github.com/owner/name.git"),
        ];
        input.push_destination(root, &args).map(str::to_owned)
    }

    #[test]
    fn skip_markers_keep_local_checks() {
        for message in [
            "fix [skip ci]",
            "[CI SKIP] fix",
            "fix [No Ci]",
            "[skip actions]",
            "[Actions Skip]",
            "fix\n\n\nskip-checks: true",
            "fix\n\n\nSKIP-CHECKS:TRUE",
        ] {
            assert!(suppresses_actions(message), "{message}");
        }
        for message in ["fix ci", "skip ci", "[skip]", "skip-checks: false"] {
            assert!(!suppresses_actions(message), "{message}");
        }
    }

    #[test]
    fn pushes_that_skip_actions_keep_local_checks() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        git(root, &["init", "--quiet"]);
        let first = commit(root, "first");
        let zero = "0".repeat(first.len());
        assert_eq!(destination(root, &zero, &first).as_deref(), Some("main"));
        let skipped = commit(root, "second [skip ci]");
        let head = commit(root, "third");

        let missing = "1".repeat(head.len());

        // An earlier pushed commit or the head itself can suppress the workflow.
        assert_eq!(destination(root, &first, &head), None);
        assert_eq!(destination(root, &skipped, &head).as_deref(), Some("main"));
        // A new branch with no remote-tracking refs pushes its whole history.
        assert_eq!(destination(root, &zero, &head), None);
        // History that cannot be read fails closed.
        assert_eq!(destination(root, &missing, &head), None);

        let head = commit(root, "fourth\n\n\nSkip-Checks: true");
        assert_eq!(destination(root, &skipped, &head), None);
        let previous = head;
        let head = commit(root, "fifth");
        assert_eq!(destination(root, &previous, &head).as_deref(), Some("main"));

        git(root, &["update-ref", "refs/remotes/origin/main", &previous]);
        assert_eq!(destination(root, &zero, &head), None);
    }

    #[test]
    fn only_github_push_urls_defer_to_ci() {
        for url in [
            "https://github.com/owner/name.git",
            "https://github.com/owner/name",
            "https://token@github.com/owner/name.git/",
            "https://GitHub.com:443/owner/name",
            "ssh://git@github.com/owner/name.git",
            "ssh://git@github.com:22/owner/name.git",
            "git@github.com:owner/name.git",
        ] {
            assert!(github_remote(url), "{url}");
        }
        for url in [
            "",
            "origin",
            "/srv/mirror.git",
            "../mirror",
            "./github.com:owner/name",
            "/srv/github.com/owner/name.git",
            "file:///srv/github.com/owner/name.git",
            "C:/github.com/owner/name",
            "https://github.com.evil.test/owner/name",
            "https://github.company.com/owner/name",
            "https://evil.test/github.com/owner/name",
            "https://github.com-work/owner/name",
            "https://github.com/owner",
            "https://github.com/owner/name/extra",
            "https://github.com/../name",
            "git://github.com/owner/name.git",
            "gitlab.com:owner/name.git",
            "git@github.com-work:owner/name.git",
            "git@github.com-other.example:owner/name.git",
        ] {
            assert!(!github_remote(url), "{url}");
        }
    }
}
