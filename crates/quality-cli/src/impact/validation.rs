//! Run the release branch's impact graph without cached passes. Result files carry
//! only measurements, never commands or credentials, and cannot qualify a release.
use std::collections::BTreeSet;
use std::fs;
use std::io::Write as _;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{
    ImpactPlan, MAX_JSON_BYTES, create_plan, ensure_artifact_destinations, ensure_execution_source,
    execute_plan, load_config, plan_results,
};
use crate::cli::{CiOutputFormat, ImpactComparison, ValidationArgs};
use crate::runner::{ExecutionSettings, FailureKind, RunReport, Status};

use crate::flaky::{Cause, Sample, Status as Outcome, validate};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Measurement {
    test: String,
    status: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cause: Option<Cause>,
}

fn measurements(path: &Path) -> Result<Vec<Measurement>> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_file() && metadata.len() <= MAX_JSON_BYTES,
        "test results must be a regular file up to 16 MiB"
    );
    let data = fs::read_to_string(path)?;
    let mut seen = BTreeSet::new();
    let mut records = Vec::new();
    for line in data.lines() {
        let row: Measurement =
            serde_json::from_str(line).context("invalid QUALITY_TEST_RESULTS record")?;
        ensure!(
            row.test != "[command]"
                && !row.test.chars().any(char::is_control)
                && seen.insert(row.test.clone()),
            "a test name is reserved, unsafe or repeated in one attempt"
        );
        records.push(row);
    }
    ensure!(!records.is_empty(), "empty QUALITY_TEST_RESULTS file");
    Ok(records)
}

fn samples(
    plan: &ImpactPlan,
    report: &RunReport,
    dir: &Path,
    environment: &str,
    attempt: &str,
) -> Result<Vec<Sample>> {
    let mut samples = Vec::new();
    for (index, node) in plan.selected.iter().enumerate() {
        let command = report.results.iter().find(|r| r.tool == node.id);
        let path = dir.join(index.to_string());
        let mut results = if path.try_exists()? {
            measurements(&path).with_context(|| format!("invalid test output for {}", node.id))?
        } else {
            vec![]
        };
        let status = match command {
            None => Outcome::Skipped,
            Some(r) if matches!(r.status, Status::Passed) => Outcome::Passed,
            Some(r) if matches!(r.failure_kind, Some(FailureKind::Code)) => Outcome::Failed,
            Some(_) => Outcome::InfraError,
        };
        // Only the runner's timeout diagnostic is evidence of a timeout. Never
        // classify a slow assertion or a failed command by matching its output.
        let timed_out = status == Outcome::InfraError
            && command.is_some_and(|result| {
                result
                    .diagnostics
                    .iter()
                    .any(|d| d.rule.as_deref() == Some("tool-timeout"))
            });
        if timed_out
            || results.is_empty()
            || (status != Outcome::Passed && !results.iter().any(|r| r.status == Outcome::Failed))
        {
            results.push(Measurement {
                test: "[command]".into(),
                status,
                cause: timed_out.then_some(Cause::Timeout),
                duration_ms: command.map(|r| r.duration_ms as u64),
            });
        }
        for result in results {
            let sample = Sample {
                revision: plan.source.head.clone().context("no release revision")?,
                environment: environment.to_owned(),
                suite: node.id.clone(),
                attempt: attempt.to_owned(),
                test: result.test,
                status: result.status,
                duration_ms: result.duration_ms,
                cause: result.cause,
            };
            validate(&sample)?;
            samples.push(sample);
        }
    }
    Ok(samples)
}

pub(crate) fn run(root: &Path, args: ValidationArgs) -> Result<bool> {
    let (path, config) = load_config(root, &args.config)?;
    let plan = create_plan(
        root,
        path,
        config,
        args.base.as_deref(),
        "HEAD",
        ImpactComparison::Direct,
        args.full || args.base.is_none(),
    )?;
    let history = root.join(&args.history);
    let artifacts = std::slice::from_ref(&history);
    ensure!(
        args.environment.chars().count() <= 200
            && !args.environment.trim().is_empty()
            && !args.environment.chars().any(char::is_control),
        "a printable --environment label is required"
    );
    ensure!(
        !history.try_exists()?,
        "choose a new --history path to preserve earlier samples"
    );
    ensure_artifact_destinations(artifacts)?;
    ensure_execution_source(root, &plan, artifacts)?;
    let settings = ExecutionSettings {
        jobs: args
            .execution
            .jobs
            .map_or_else(|| ExecutionSettings::default().jobs, |n| n.get()),
        job_budget: args.execution.job_budget.map(|n| n.get()),
        timeout_seconds: args.execution.timeout_seconds.map(|n| n.get()),
        max_output_bytes: args.execution.max_output_bytes.get(),
        cache: false,
        require_checks: false,
    };
    let mut passed = true;
    let mut records = Vec::new();
    let mut attempts = Vec::new();
    let work = tempfile::tempdir()?;
    let run = work
        .path()
        .file_name()
        .context("missing run identifier")?
        .to_string_lossy();
    for index in 1..=args.repeat {
        let dir = work.path().join(index.to_string());
        fs::create_dir(&dir)?;
        let (report, _) = execute_plan(root, &plan, settings, true, Some(&dir))?;
        ensure_execution_source(root, &plan, artifacts)?;
        let attempt = format!("{run}-{index}");
        let rows = samples(&plan, &report, &dir, &args.environment, &attempt)?;
        passed &= !report.failed()
            && !rows.iter().any(|r| {
                matches!(
                    r.status,
                    Outcome::Failed | Outcome::InfraError | Outcome::Cancelled
                )
            });
        records.extend(rows);
        attempts.push(plan_results(&plan, &report)?);
        if matches!(args.format, CiOutputFormat::Pretty) {
            println!(
                "Release validation {index}/{} ({})",
                args.repeat,
                plan.mode.label()
            );
            crate::output::print_run(
                &report,
                crate::runner::Operation::Check,
                crate::cli::OutputFormat::Pretty,
                crate::cli::Severity::Info,
                crate::cli::Severity::Info,
                root,
            )?;
        }
    }
    ensure_artifact_destinations(artifacts)?;
    ensure!(
        !history.try_exists()?,
        "history destination was created during validation"
    );
    let data = serde_json::to_vec_pretty(&records)?;
    ensure!(
        data.len() as u64 <= MAX_JSON_BYTES,
        "test history exceeds 16 MiB"
    );
    let parent = history.parent().context("missing history directory")?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(&data)?;
    file.persist_noclobber(&history)
        .context("could not save a new history file")?;
    match args.format {
        CiOutputFormat::Pretty => println!(
            "{} samples written to {}. Validation {}.",
            records.len(),
            history.display(),
            if passed { "passed" } else { "failed" }
        ),
        CiOutputFormat::Json => println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "schema_version":1,"ok":passed,"revision":plan.source.head,"mode":plan.mode,"reasons":plan.reasons,
                "environment":args.environment,"attempts":attempts,"samples":records.len(),"history":args.history
            }))?
        ),
    }
    Ok(passed)
}
