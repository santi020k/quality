//! Machine-readable reports for `quality deploy build`, `run`, and `record`.
//!
//! Each report has `schema_version` and `ok`. While one is produced, progress and the
//! output of builds and steps go to standard error, so standard output holds only the JSON.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use serde::Serialize;

use super::plan::{DeployPlan, SCHEMA_VERSION};
use super::run::Outcome;

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Operation {
    Build,
    Run,
    Record,
}

/// What happened to the shared build of a `run`.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum BuildState {
    /// Nothing needed a deployment, so nothing was built.
    None,
    /// `--skip-build` used the files of an earlier `quality deploy build`.
    Prebuilt,
    Passed,
    /// Nothing was deployed.
    Failed,
}

/// `quality deploy build --format json`.
#[derive(Debug, Serialize)]
pub struct BuildReport<'a> {
    pub schema_version: u8,
    pub ok: bool,
    pub operation: Operation,
    pub environment: &'a str,
    pub head: &'a str,
    /// The targets that need a deployment, which the build covered.
    pub selected: &'a BTreeSet<String>,
    pub plan: &'a DeployPlan,
}

/// `quality deploy run --format json`.
#[derive(Debug, Serialize)]
pub struct RunReport<'a> {
    pub schema_version: u8,
    pub ok: bool,
    pub operation: Operation,
    pub environment: &'a str,
    pub head: &'a str,
    pub selected: &'a BTreeSet<String>,
    pub build: BuildState,
    /// Whether each deployment is recorded on GitHub. `--no-record` turns it off.
    pub record: bool,
    pub targets: Vec<TargetOutcome>,
    /// Selected targets that were not deployed. The next run includes them.
    pub pending: Vec<String>,
    pub plan: &'a DeployPlan,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Deployed,
    Failed,
    /// A target it comes after was not deployed.
    Skipped,
}

#[derive(Debug, Serialize)]
pub struct TargetOutcome {
    pub id: String,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Why a deployment failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The target that was not deployed, so this one was skipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<String>,
}

/// `quality deploy record --format json`.
#[derive(Debug, Serialize)]
pub struct RecordReport<'a> {
    pub schema_version: u8,
    pub ok: bool,
    pub operation: Operation,
    pub environment: &'a str,
    /// The recorded commit.
    pub revision: &'a str,
    pub targets: &'a [String],
}

impl<'a> RunReport<'a> {
    pub fn new(
        plan: &'a DeployPlan,
        selected: &'a BTreeSet<String>,
        build: BuildState,
        record: bool,
        outcomes: &BTreeMap<String, Outcome>,
    ) -> Self {
        let targets: Vec<TargetOutcome> = outcomes
            .iter()
            .map(|(id, outcome)| {
                let (status, duration_ms, reason, blocked_by) = match outcome {
                    Outcome::Deployed(time) => (
                        Status::Deployed,
                        Some(u64::try_from(time.as_millis()).unwrap_or(u64::MAX)),
                        None,
                        None,
                    ),
                    Outcome::Failed(reason) => (Status::Failed, None, Some(reason.clone()), None),
                    Outcome::Skipped(other) => (Status::Skipped, None, None, Some(other.clone())),
                };
                TargetOutcome {
                    id: id.clone(),
                    status,
                    duration_ms,
                    reason,
                    blocked_by,
                }
            })
            .collect();
        let pending: Vec<String> = match build {
            BuildState::Failed => selected.iter().cloned().collect(),
            _ => outcomes
                .iter()
                .filter(|(_, outcome)| !outcome.deployed())
                .map(|(id, _)| id.clone())
                .collect(),
        };
        Self {
            schema_version: SCHEMA_VERSION,
            ok: pending.is_empty(),
            operation: Operation::Run,
            environment: &plan.environment,
            head: &plan.head,
            selected,
            build,
            record,
            targets,
            pending,
            plan,
        }
    }
}

pub fn print(report: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(report)?);
    Ok(())
}
