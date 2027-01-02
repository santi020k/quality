use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::cli::CiOutputFormat;
use crate::config::Config;
use crate::diagnostics::Diagnostic;

mod history;
mod pre_push;
mod reuse;
mod step;
mod workflows;

pub use history::{print_comparison, print_history, print_history_run, retain_report};
use step::{HookRepository, StepEnvironment, execute_step, reused_step, skipped_step, step_name};
pub use workflows::{plan, print_plan};

/// `quality ci local` reports. Version 2 requires `ok` in the public JSON.
pub(crate) const REPORT_SCHEMA_VERSION: u8 = 2;
/// Runs retained before Quality 5 carry version 1. They have the same fields, so they still load.
pub(crate) const LEGACY_REPORT_SCHEMA_VERSION: u8 = 1;
/// `quality ci history` lists and comparisons, whose contract did not change.
const HISTORY_SCHEMA_VERSION: u8 = 1;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LocalCiReport {
    pub schema_version: u8,
    pub hook: String,
    pub started_at_unix_ms: u128,
    pub duration_ms: u128,
    pub status: LocalCiStatus,
    pub steps: Vec<LocalCiStepResult>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalCiStatus {
    Passed,
    Failed,
    Skipped,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LocalCiStepResult {
    pub number: usize,
    pub name: String,
    pub status: LocalCiStatus,
    pub duration_ms: u128,
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub output_truncated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<Diagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rerun: Option<String>,
}

impl LocalCiReport {
    pub fn passed(&self) -> bool {
        self.status == LocalCiStatus::Passed
    }

    /// The public JSON form: the report with `ok`, which is true exactly when the run passed.
    /// Reading ignores `ok`, so retained runs from either schema version load.
    fn outcome(&self) -> crate::output::Outcome<'_, Self> {
        crate::output::Outcome::new(self.passed(), self)
    }
}

pub enum RunMode {
    Hook,
    Local { step: Option<usize> },
}

pub fn execute(
    root: &Path,
    config: &Config,
    hook_name: &str,
    mode: RunMode,
    hook_args: &[OsString],
    max_output_bytes: usize,
    show_progress: bool,
) -> Result<LocalCiReport> {
    if std::env::var_os("QUALITY_LOCAL_CI").is_some() {
        anyhow::bail!(
            "recursive local CI invocation blocked; remove `quality ci local` or `quality hooks run` from the configured hook command"
        );
    }
    let hook = config
        .hooks
        .get(hook_name)
        .with_context(|| format!("hook `{hook_name}` is not configured in quality.yml"))?;
    let selected_step = match mode {
        RunMode::Hook => None,
        RunMode::Local { step } => step,
    };
    if let Some(number) = selected_step
        && (number == 0 || number > hook.steps.len())
    {
        anyhow::bail!(
            "step {number} does not exist in hook `{hook_name}`; choose 1 through {}",
            hook.steps.len()
        );
    }

    let started_at_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let started = Instant::now();
    let mut failed = false;
    let mut results = Vec::with_capacity(hook.steps.len());
    let environment = StepEnvironment {
        input: pre_push::HookInput::prepare(hook_name, hook, &mode)?,
        repository: HookRepository::from_environment(root),
    };
    let ci_steps = if hook_name == "pre-push"
        && matches!(mode, RunMode::Hook)
        && let Some(branch) = environment.input.push_destination(root, hook_args)
    {
        crate::workflow::ci_steps(root, hook, branch)
    } else {
        Default::default()
    };
    let reuse = reuse::Reuse::prepare(root, config, hook_name, &mode, &environment.input);

    for (index, step) in hook.steps.iter().enumerate() {
        let number = index + 1;
        if selected_step.is_some_and(|selected| selected != number) || failed {
            results.push(skipped_step(
                number,
                step,
                hook_name,
                step.pass_hook_args && !hook_args.is_empty(),
            ));
            continue;
        }
        if ci_steps.contains(&index) {
            let mut delegated = skipped_step(number, step, hook_name, false);
            delegated.output = format!(
                "CI runs `{}` after push. Deployment policy passed locally.",
                delegated.command
            );
            if show_progress {
                eprintln!("quality: {}", delegated.output);
            }
            results.push(delegated);
            continue;
        }
        let key = reuse
            .as_ref()
            .filter(|reuse| reuse.applies(step))
            .map(|reuse| (reuse, reuse.explain(step, hook_args)));
        // Why a step that could have reused a pass runs, for the progress line.
        let rerun_reason = match &key {
            Some((reuse, Ok(key))) => match reuse.recorded(key) {
                Ok(age_ms) => {
                    if show_progress {
                        let scope = if step.inputs.is_empty() {
                            "on this commit"
                        } else {
                            "with the same declared inputs"
                        };
                        eprintln!(
                            "Reusing step {number}/{}: {} (passed {}s ago {scope})",
                            hook.steps.len(),
                            step_name(step),
                            age_ms / 1000
                        );
                    }
                    results.push(reused_step(number, step, hook_name, age_ms));
                    continue;
                }
                Err(reason) => Some(reason.to_owned()),
            },
            Some((_, Err(reason))) => Some(reason.clone()),
            None => None,
        };
        if show_progress {
            let note = rerun_reason
                .map(|reason| format!(" (not reused: {reason})"))
                .unwrap_or_default();
            eprintln!(
                "Running step {number}/{}: {}{note}",
                hook.steps.len(),
                step_name(step)
            );
        }
        let result = execute_step(
            root,
            hook_name,
            number,
            step,
            hook_args,
            max_output_bytes,
            &environment,
        );
        if let Some((reuse, Ok(key))) = &key {
            reuse.settle(key, step, hook_args, &result);
        }
        failed = result.status == LocalCiStatus::Failed;
        results.push(result);
    }

    let status = if failed {
        LocalCiStatus::Failed
    } else if ci_steps.is_empty()
        && results
            .iter()
            .all(|result| result.status == LocalCiStatus::Skipped)
    {
        LocalCiStatus::Skipped
    } else {
        LocalCiStatus::Passed
    };
    Ok(LocalCiReport {
        schema_version: REPORT_SCHEMA_VERSION,
        hook: hook_name.to_owned(),
        started_at_unix_ms,
        duration_ms: started.elapsed().as_millis(),
        status,
        steps: results,
    })
}

pub fn print_report(report: &LocalCiReport, format: CiOutputFormat) -> Result<()> {
    match format {
        CiOutputFormat::Json => println!("{}", serde_json::to_string_pretty(&report.outcome())?),
        CiOutputFormat::Pretty => {
            println!("Local CI ({})", report.hook);
            println!();
            let term = crate::term::terminal();
            for step in &report.steps {
                let seconds = step.duration_ms as f64 / 1000.0;
                match step.status {
                    LocalCiStatus::Passed => {
                        println!(
                            "  {} {:<36} {:>8.2}s",
                            term.mark(crate::term::Mark::Pass),
                            step.name,
                            seconds
                        )
                    }
                    LocalCiStatus::Skipped => println!(
                        "  {} {:<36}  skipped",
                        term.mark(crate::term::Mark::Skip),
                        step.name
                    ),
                    LocalCiStatus::Failed => {
                        println!(
                            "  {} {:<36} {:>8.2}s",
                            term.mark(crate::term::Mark::Fail),
                            step.name,
                            seconds
                        );
                        if let Some(failure) = &step.failure {
                            println!("    {failure}");
                        }
                        for diagnostic in step.diagnostics.iter().take(20) {
                            let location =
                                match (&diagnostic.path, diagnostic.line, diagnostic.column) {
                                    (Some(path), Some(line), Some(column)) => {
                                        format!("{path}:{line}:{column}")
                                    }
                                    (Some(path), Some(line), None) => format!("{path}:{line}"),
                                    (Some(path), None, None) => path.clone(),
                                    _ => step.name.clone(),
                                };
                            let rule = diagnostic
                                .rule
                                .as_ref()
                                .map(|rule| format!(" [{rule}]"))
                                .unwrap_or_default();
                            println!(
                                "    {location} {}: {}{rule}",
                                diagnostic.severity, diagnostic.message
                            );
                        }
                        if step.diagnostics.len() > 20 {
                            println!("    … and {} more diagnostics", step.diagnostics.len() - 20);
                        }
                        if !step.output.trim().is_empty() {
                            println!();
                            let lines = step.output.trim_end().lines().collect::<Vec<_>>();
                            let omitted = lines.len().saturating_sub(80);
                            if omitted > 0 {
                                println!("    … {omitted} earlier output lines omitted");
                            }
                            for line in lines.iter().skip(omitted) {
                                println!("    {line}");
                            }
                            if step.output_truncated {
                                println!("    … output truncated");
                            }
                        }
                        if let Some(rerun) = &step.rerun {
                            println!();
                            println!("    Rerun: {rerun}");
                        }
                    }
                }
            }
            println!();
            for line in summary_lines(report) {
                println!("{line}");
            }
            let seconds = report.duration_ms as f64 / 1000.0;
            match report.status {
                LocalCiStatus::Passed => println!("Local CI passed in {seconds:.2}s wall time."),
                LocalCiStatus::Failed => println!("Local CI failed in {seconds:.2}s wall time."),
                LocalCiStatus::Skipped => println!("Local CI skipped in {seconds:.2}s wall time."),
            }
        }
    }
    Ok(())
}

/// Focused lines printed just above the wall-time line, which stays last. A failure names the
/// step that stopped the run, how many later steps did not run and the rerun for that step only,
/// so it stays visible after long output. Runs of two or more steps name the slowest one.
fn summary_lines(report: &LocalCiReport) -> Vec<String> {
    let mut lines = Vec::new();
    let total = report.steps.len();
    if let Some(index) = report
        .steps
        .iter()
        .position(|step| step.status == LocalCiStatus::Failed)
    {
        let step = &report.steps[index];
        let exit = step
            .exit_code
            .map(|code| format!(" with exit code {code}"))
            .unwrap_or_default();
        let later = report.steps[index + 1..]
            .iter()
            .filter(|step| step.status == LocalCiStatus::Skipped)
            .count();
        let later = match later {
            0 => String::new(),
            1 => ". One later step did not run".to_owned(),
            count => format!(". {count} later steps did not run"),
        };
        lines.push(format!(
            "Stopped at step {}/{total} ({}){exit} after {:.2}s{later}.",
            step.number,
            step.name,
            step.duration_ms as f64 / 1000.0
        ));
        if let Some(rerun) = &step.rerun {
            lines.push(format!("Retry only this step: {rerun}"));
        }
    }
    let ran = report
        .steps
        .iter()
        .filter(|step| step.status != LocalCiStatus::Skipped);
    if ran.clone().count() >= 2
        && let Some(slowest) = ran.max_by_key(|step| step.duration_ms)
    {
        let share = slowest
            .duration_ms
            .saturating_mul(100)
            .checked_div(report.duration_ms)
            .unwrap_or(0)
            .min(100);
        lines.push(format!(
            "Slowest step: {} ({}) {:.2}s, {share}% of wall time.",
            slowest.number,
            slowest.name,
            slowest.duration_ms as f64 / 1000.0
        ));
    }
    lines
}

pub fn write_report(report: &LocalCiReport, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("could not create report directory {}", parent.display()))?;
    }
    let serialized = serde_json::to_vec_pretty(&report.outcome())?;
    crate::atomic::write(path, &serialized)
        .with_context(|| format!("could not write local CI report to {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(number: usize, status: LocalCiStatus, duration_ms: u128) -> LocalCiStepResult {
        LocalCiStepResult {
            number,
            name: format!("step-{number}"),
            status,
            duration_ms,
            command: String::new(),
            working_directory: None,
            exit_code: (status == LocalCiStatus::Failed).then_some(7),
            output: String::new(),
            output_truncated: false,
            diagnostics: Vec::new(),
            failure: None,
            rerun: (status == LocalCiStatus::Failed)
                .then(|| format!("quality ci local --hook pre-push --step {number}")),
        }
    }

    fn report(duration_ms: u128, steps: Vec<LocalCiStepResult>) -> LocalCiReport {
        LocalCiReport {
            schema_version: REPORT_SCHEMA_VERSION,
            hook: "pre-push".to_owned(),
            started_at_unix_ms: 0,
            duration_ms,
            status: LocalCiStatus::Passed,
            steps,
        }
    }

    #[test]
    fn a_failure_names_the_stopping_step_its_rerun_and_the_slowest_step() {
        let lines = summary_lines(&report(
            4000,
            vec![
                step(1, LocalCiStatus::Passed, 3000),
                step(2, LocalCiStatus::Failed, 1000),
                step(3, LocalCiStatus::Skipped, 0),
                step(4, LocalCiStatus::Skipped, 0),
            ],
        ));
        assert_eq!(
            lines,
            [
                "Stopped at step 2/4 (step-2) with exit code 7 after 1.00s. 2 later steps did not run.",
                "Retry only this step: quality ci local --hook pre-push --step 2",
                "Slowest step: 1 (step-1) 3.00s, 75% of wall time.",
            ]
        );
    }

    #[test]
    fn single_and_empty_runs_print_no_timing_summary() {
        assert!(summary_lines(&report(10, vec![step(1, LocalCiStatus::Passed, 10)])).is_empty());
        assert!(summary_lines(&report(0, Vec::new())).is_empty());
        let lines = summary_lines(&report(
            0,
            vec![
                step(1, LocalCiStatus::Failed, 0),
                step(2, LocalCiStatus::Skipped, 0),
            ],
        ));
        assert_eq!(
            lines[0],
            "Stopped at step 1/2 (step-1) with exit code 7 after 0.00s. One later step did not run."
        );
        assert_eq!(lines.len(), 2);
    }
}
