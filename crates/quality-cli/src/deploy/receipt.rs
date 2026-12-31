//! Publication receipts let a retried job finish a deployment that already published,
//! without publishing again.
//!
//! # Wiring (opt-in; nothing changes unless these are set)
//!
//! First attempt, the normal `quality deploy run --environment production --target ID`:
//!
//! - `QUALITY_DEPLOY_RECEIPT_DIR=<dir>`: after every step of a target succeeds, and
//!   before its check, Quality writes `<dir>/<target>.json`. It is only written for
//!   `production` when the site artifact was verified against `QUALITY_ARTIFACT_DIGEST`,
//!   because the receipt is bound to that digest. Upload `<dir>` as a run artifact with
//!   `if: always()` so a failed check or record still leaves it.
//!
//! Retry of the same run (`Re-run failed jobs`, so `GITHUB_RUN_ID` is unchanged and
//! `GITHUB_RUN_ATTEMPT` is higher):
//!
//! - Download the receipt artifact of this run into `<dir>`, restore and keep the site
//!   artifact as before, and run the same command with
//!   `--verify-only` and `QUALITY_DEPLOY_RECEIPT_DIR=<dir>`.
//! - Quality then never builds, never writes the revision file and never runs a step. It
//!   accepts each selected target only when its receipt matches this repository,
//!   `production`, the target, `GITHUB_SHA` (= the planned head), `GITHUB_RUN_ID`, an
//!   earlier `GITHUB_RUN_ATTEMPT`, the trusted `QUALITY_ARTIFACT_DIGEST` job output, and
//!   the current tip of `main` on GitHub. Anything missing, unreadable, stale or
//!   different stops the run before any check or record.
//! - It then runs the target's production `check` (a `revision_url` is required) and
//!   records the deployment unless GitHub already has it at that commit.
//! - A target the plan no longer selects, because the earlier attempt recorded it, is
//!   simply not run.
//!
//! The receipt carries no secret. It is trusted because every field must equal what this
//! job knows independently; the artifact digest comes from a trusted job output, not from
//! any downloaded file.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::github::PRODUCTION;

pub const RECEIPT_DIR_VARIABLE: &str = "QUALITY_DEPLOY_RECEIPT_DIR";
/// The branch whose tip a retried publication must still be.
pub const MAIN: &str = "main";
const KIND: &str = "quality-deploy-publication";
const SCHEMA_VERSION: u32 = 1;
const MAX_SIZE: u64 = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub schema_version: u32,
    pub kind: String,
    pub repository: String,
    pub environment: String,
    pub target: String,
    pub revision: String,
    pub run_id: String,
    pub run_attempt: u32,
    pub artifact_digest: String,
}

/// What this job knows about itself without reading any receipt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub repository: String,
    pub environment: String,
    pub revision: String,
    pub run_id: String,
    pub run_attempt: u32,
    pub artifact_digest: String,
}

impl Identity {
    /// Reads the workflow run from the environment. `repository` is the one Quality
    /// records deployments in, and must agree with `GITHUB_REPOSITORY`.
    pub fn from_env(repository: &str, environment: &str, head: &str) -> Result<Self> {
        let variable = |name: &str| {
            std::env::var(name)
                .ok()
                .filter(|value| !value.is_empty())
                .with_context(|| format!("missing {name}"))
        };
        let actions = variable("GITHUB_REPOSITORY")?;
        ensure!(
            actions.eq_ignore_ascii_case(repository),
            "GITHUB_REPOSITORY does not match the repository deployments are recorded in"
        );
        ensure!(
            variable("GITHUB_SHA")?.eq_ignore_ascii_case(head),
            "the checked-out revision does not match GITHUB_SHA"
        );
        let run_attempt = variable("GITHUB_RUN_ATTEMPT")?
            .parse::<u32>()
            .ok()
            .filter(|attempt| *attempt >= 1)
            .context("GITHUB_RUN_ATTEMPT must be a positive number")?;
        let identity = Self {
            repository: repository.to_owned(),
            environment: environment.to_owned(),
            revision: head.to_ascii_lowercase(),
            run_id: variable("GITHUB_RUN_ID")?,
            run_attempt,
            artifact_digest: variable("QUALITY_ARTIFACT_DIGEST")?,
        };
        identity.validate()?;
        Ok(identity)
    }

    fn validate(&self) -> Result<()> {
        ensure!(is_sha(&self.revision), "invalid Git revision");
        ensure!(
            !self.run_id.is_empty()
                && !self.run_id.starts_with('0')
                && self.run_id.bytes().all(|c| c.is_ascii_digit()),
            "invalid workflow run ID"
        );
        ensure!(
            self.artifact_digest.len() == 64
                && self.artifact_digest.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid QUALITY_ARTIFACT_DIGEST"
        );
        Ok(())
    }

    pub fn receipt(&self, target: &str) -> Receipt {
        Receipt {
            schema_version: SCHEMA_VERSION,
            kind: KIND.to_owned(),
            repository: self.repository.clone(),
            environment: self.environment.clone(),
            target: target.to_owned(),
            revision: self.revision.clone(),
            run_id: self.run_id.clone(),
            run_attempt: self.run_attempt,
            artifact_digest: self.artifact_digest.clone(),
        }
    }
}

/// The receipt directory, resolved against the repository root.
pub fn directory(root: &Path) -> Option<PathBuf> {
    std::env::var_os(RECEIPT_DIR_VARIABLE)
        .filter(|value| !value.is_empty())
        .map(|value| root.join(value))
}

fn file(directory: &Path, target: &str) -> Result<PathBuf> {
    ensure!(
        !target.is_empty()
            && !target.starts_with('.')
            && target
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)),
        "`{target}` cannot name a receipt file"
    );
    Ok(directory.join(format!("{target}.json")))
}

/// Writes the receipt for a target whose steps all succeeded.
pub fn write(directory: &Path, identity: &Identity, target: &str) -> Result<PathBuf> {
    ensure!(
        identity.environment == PRODUCTION,
        "receipts are only written for {PRODUCTION}"
    );
    identity.validate()?;
    if !directory.exists() {
        std::fs::create_dir_all(directory)
            .with_context(|| format!("could not create {}", directory.display()))?;
    }
    ensure!(
        directory.symlink_metadata()?.is_dir(),
        "the receipt directory must be a directory, not a link"
    );
    let path = file(directory, target)?;
    ensure!(!path.is_symlink(), "the receipt file cannot be a link");
    let mut json = serde_json::to_vec_pretty(&identity.receipt(target))?;
    json.push(b'\n');
    crate::atomic::write(&path, &json)?;
    Ok(path)
}

/// Reads one target's receipt. A missing, linked, oversized or malformed file is an
/// error, never an empty answer.
pub fn load(directory: &Path, target: &str) -> Result<Receipt> {
    let missing = || {
        format!(
            "no publication receipt for `{target}` in {}; without one, a verify-only retry cannot tell that it was published",
            directory.display()
        )
    };
    ensure!(
        directory.symlink_metadata().with_context(missing)?.is_dir(),
        "the receipt directory must be a directory, not a link"
    );
    let path = file(directory, target)?;
    let metadata = path.symlink_metadata().with_context(missing)?;
    ensure!(
        metadata.is_file(),
        "the receipt for `{target}` must be a regular file"
    );
    ensure!(
        metadata.len() <= MAX_SIZE,
        "the receipt for `{target}` is too large"
    );
    let mut text = String::new();
    File::open(&path)?
        .take(MAX_SIZE + 1)
        .read_to_string(&mut text)
        .with_context(|| format!("could not read the receipt for `{target}`"))?;
    serde_json::from_str(&text)
        .with_context(|| format!("the receipt for `{target}` is not a Quality publication receipt"))
}

/// Accepts a receipt only when it proves that this run already published exactly this
/// artifact of the current `main` tip to production for `target`.
pub fn accept(receipt: &Receipt, current: &Identity, target: &str, main_tip: &str) -> Result<()> {
    let differs = |field: &str| format!("the receipt for `{target}` has a different {field}");
    ensure!(
        receipt.schema_version == SCHEMA_VERSION && receipt.kind == KIND,
        "the receipt for `{target}` is not a supported Quality publication receipt"
    );
    ensure!(
        current.environment == PRODUCTION && receipt.environment == PRODUCTION,
        "verify-only retries are only for {PRODUCTION}"
    );
    ensure!(receipt.target == target, differs("target"));
    ensure!(
        receipt.repository.eq_ignore_ascii_case(&current.repository),
        differs("repository")
    );
    ensure!(receipt.run_id == current.run_id, differs("workflow run"));
    ensure!(
        receipt.run_attempt < current.run_attempt,
        "the receipt for `{target}` is not from an earlier attempt of this run"
    );
    ensure!(
        is_sha(&receipt.revision) && receipt.revision.eq_ignore_ascii_case(&current.revision),
        differs("revision")
    );
    ensure!(
        receipt
            .artifact_digest
            .eq_ignore_ascii_case(&current.artifact_digest),
        differs("artifact digest")
    );
    ensure!(
        main_tip.eq_ignore_ascii_case(&current.revision),
        "`{MAIN}` has moved to {}, so this revision is stale; the run for the newer commit deploys it",
        main_tip.chars().take(12).collect::<String>()
    );
    Ok(())
}

fn is_sha(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|c| c.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const OTHER: &str = "fedcba9876543210fedcba9876543210fedcba98";

    fn identity(attempt: u32) -> Identity {
        Identity {
            repository: "owner/site".to_owned(),
            environment: PRODUCTION.to_owned(),
            revision: HEAD.to_owned(),
            run_id: "4242".to_owned(),
            run_attempt: attempt,
            artifact_digest: "a".repeat(64),
        }
    }

    fn rejected(receipt: &Receipt, main: &str) -> String {
        accept(receipt, &identity(2), "web", main)
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn accepts_an_earlier_attempt_of_the_same_publication() {
        let receipt = identity(1).receipt("web");
        accept(&receipt, &identity(2), "web", HEAD).unwrap();
        accept(&receipt, &identity(5), "web", &HEAD.to_ascii_uppercase()).unwrap();
    }

    #[test]
    fn rejects_every_field_that_differs() {
        let good = identity(1).receipt("web");
        type Mutation = (fn(&mut Receipt), &'static str);
        let cases: [Mutation; 9] = [
            (|r| r.target = "docs".to_owned(), "different target"),
            (
                |r| r.repository = "other/site".to_owned(),
                "different repository",
            ),
            (|r| r.run_id = "4243".to_owned(), "different workflow run"),
            (|r| r.run_attempt = 2, "not from an earlier attempt"),
            (|r| r.revision = OTHER.to_owned(), "different revision"),
            (
                |r| r.artifact_digest = "b".repeat(64),
                "different artifact digest",
            ),
            (
                |r| r.environment = "staging".to_owned(),
                "only for production",
            ),
            (|r| r.kind = "something".to_owned(), "not a supported"),
            (|r| r.schema_version = 2, "not a supported"),
        ];
        for (change, expected) in cases {
            let mut receipt = good.clone();
            change(&mut receipt);
            let error = rejected(&receipt, HEAD);
            assert!(error.contains(expected), "{expected}: {error}");
        }
    }

    #[test]
    fn rejects_a_revision_that_main_has_moved_past() {
        let error = rejected(&identity(1).receipt("web"), OTHER);
        assert!(error.contains("stale"), "{error}");
    }

    #[test]
    fn only_production_can_verify() {
        let mut current = identity(2);
        current.environment = "staging".to_owned();
        let receipt = identity(1).receipt("web");
        assert!(accept(&receipt, &current, "web", HEAD).is_err());
        let directory = tempfile::tempdir().unwrap();
        assert!(write(directory.path(), &current, "web").is_err());
    }

    #[test]
    fn writes_and_reads_a_receipt() {
        let directory = tempfile::tempdir().unwrap();
        let path = write(directory.path(), &identity(1), "web").unwrap();
        assert_eq!(path, directory.path().join("web.json"));
        assert_eq!(
            load(directory.path(), "web").unwrap(),
            identity(1).receipt("web")
        );
    }

    #[test]
    fn fails_closed_on_missing_or_untrusted_files() {
        let directory = tempfile::tempdir().unwrap();
        let error = load(directory.path(), "web").unwrap_err().to_string();
        assert!(error.contains("no publication receipt"), "{error}");
        assert!(load(&directory.path().join("absent"), "web").is_err());

        std::fs::write(directory.path().join("web.json"), "{").unwrap();
        assert!(load(directory.path(), "web").is_err());

        let mut extra = serde_json::to_value(identity(1).receipt("web")).unwrap();
        extra["published"] = serde_json::Value::Bool(true);
        std::fs::write(directory.path().join("web.json"), extra.to_string()).unwrap();
        assert!(load(directory.path(), "web").is_err(), "unknown fields");

        let list = serde_json::to_string(&[identity(1).receipt("web")]).unwrap();
        std::fs::write(directory.path().join("web.json"), list).unwrap();
        assert!(load(directory.path(), "web").is_err(), "ambiguous list");

        std::fs::write(
            directory.path().join("web.json"),
            " ".repeat(usize::try_from(MAX_SIZE).unwrap() + 1),
        )
        .unwrap();
        assert!(load(directory.path(), "web").is_err(), "oversized");

        assert!(load(directory.path(), "../web").is_err());
        assert!(load(directory.path(), ".hidden").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_linked_receipts() {
        let directory = tempfile::tempdir().unwrap();
        let real = directory.path().join("real.json");
        write(directory.path(), &identity(1), "real").unwrap();
        std::os::unix::fs::symlink(&real, directory.path().join("web.json")).unwrap();
        assert!(load(directory.path(), "web").is_err());
        assert!(write(directory.path(), &identity(1), "web").is_err());
    }

    #[test]
    fn identities_are_validated() {
        let mut bad = identity(1);
        bad.artifact_digest = "short".to_owned();
        assert!(bad.validate().is_err());
        let mut bad = identity(1);
        bad.run_id = "01".to_owned();
        assert!(bad.validate().is_err());
        let mut bad = identity(1);
        bad.revision = "HEAD".to_owned();
        assert!(bad.validate().is_err());
    }
}
