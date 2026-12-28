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
mod step;
mod workflows;

pub use history::{print_comparison, print_history, print_history_run, retain_report};
use step::{HookRepository, StepEnvironment, execute_step, skipped_step, step_name};
pub use workflows::{plan, print_plan};

/// `quality ci local` reports. Version 2 requires `ok` in the public JSON.
const REPORT_SCHEMA_VERSION: u8 = 2;
/// Runs retained before Quality 5 carry version 1. They have the same fields, so they still load.
const LEGACY_REPORT_SCHEMA_VERSION: u8 = 1;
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
    /// Retained history keeps the plain report; reading ignores `ok`, so either form loads.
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
        if show_progress {
            eprintln!(
                "Running step {number}/{}: {}",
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
        failed = result.status == LocalCiStatus::Failed;
        results.push(result);
    }

    let status = if failed {
        LocalCiStatus::Failed
    } else if results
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

pub fn write_report(report: &LocalCiReport, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("could not create report directory {}", parent.display()))?;
    }
    let serialized = serde_json::to_vec_pretty(&report.outcome())?;
    crate::atomic::write(path, &serialized)
        .with_context(|| format!("could not write local CI report to {}", path.display()))
}
