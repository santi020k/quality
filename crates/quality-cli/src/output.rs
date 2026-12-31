use std::path::Path;

use anyhow::Result;

use crate::cli::{DoctorFormat, OutputFormat, Severity};
use crate::runner::{DoctorReport, Operation, RunReport, Status};

mod agent;
mod editor;
mod github;
mod pretty;
mod sarif;

use agent::{render_agent_doctor, render_agent_run};
use editor::{render_editor_doctor, render_editor_run};
use github::{print_github_doctor, print_github_run, write_github_summary};
use pretty::{print_pretty_run, print_rich_doctor, print_rich_run};
use sarif::to_sarif;
pub use sarif::write_sarif;

/// A JSON report with the outcome every Quality 5 report carries: `ok` is true exactly when the
/// command exits with success. The report keeps its own fields, including `schema_version`.
#[derive(serde::Serialize)]
pub(crate) struct Outcome<'a, T: serde::Serialize> {
    pub ok: bool,
    #[serde(flatten)]
    pub report: &'a T,
}

impl<'a, T: serde::Serialize> Outcome<'a, T> {
    pub fn new(ok: bool, report: &'a T) -> Self {
        Self { ok, report }
    }
}

/// The JSON that `quality check`, `format`, and `fix` print with `--format json`.
pub(crate) fn run_json(report: &RunReport, fail_level: Severity) -> Result<String> {
    Ok(serde_json::to_string_pretty(&Outcome::new(
        !report.failed_at(fail_level),
        report,
    ))?)
}

/// The validation section of a `quality check` report, or nothing for other commands.
fn validation_text(report: &RunReport, markdown: bool) -> String {
    report
        .validation
        .as_ref()
        .map(|validation| crate::runner::validation::render(validation, markdown))
        .unwrap_or_default()
}

/// The JSON that `quality doctor --format json` prints.
pub(crate) fn doctor_json(report: &DoctorReport) -> Result<String> {
    Ok(serde_json::to_string_pretty(&Outcome::new(
        !report.has_errors(),
        report,
    ))?)
}

pub fn print_run(
    report: &RunReport,
    operation: Operation,
    format: OutputFormat,
    report_level: Severity,
    fail_level: Severity,
    root: &Path,
) -> Result<()> {
    match format {
        OutputFormat::Pretty => {
            print!("{}", validation_text(report, false));
            if crate::term::terminal().rich {
                print_rich_run(report, report_level, fail_level, root);
            } else {
                print_pretty_run(report, report_level, fail_level);
            }
            // The job summary carries per-task timing for runs that keep readable logs.
            // Nobody asked for it, so a summary that cannot be written does not change
            // the outcome of the checks; `--format github` still treats it as an error.
            if std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
                && let Err(error) = write_github_summary(report, report_level, fail_level)
            {
                eprintln!("Warning: could not write the GitHub step summary: {error:#}");
            }
        }
        OutputFormat::Agent => print!(
            "{}",
            render_agent_run(report, operation, report_level, fail_level)
        ),
        OutputFormat::Json => println!("{}", run_json(report, fail_level)?),
        OutputFormat::Sarif => println!(
            "{}",
            serde_json::to_string_pretty(&to_sarif(report, report_level, root))?
        ),
        OutputFormat::Github => print_github_run(report, report_level, fail_level, root)?,
        OutputFormat::Editor => {
            let directory = std::env::current_dir()
                .ok()
                .map(|directory| directory.canonicalize().unwrap_or(directory));
            let rebase = directory
                .as_deref()
                .filter(|directory| *directory != root)
                .map(|directory| (root, directory));
            print!(
                "{}",
                render_editor_run(report, report_level, fail_level, rebase)
            );
        }
    }
    Ok(())
}

pub fn print_doctor(report: &DoctorReport, format: DoctorFormat) -> Result<()> {
    match format {
        DoctorFormat::Pretty if crate::term::terminal().rich => {
            print_rich_doctor(report, crate::term::terminal());
        }
        DoctorFormat::Editor => print!("{}", render_editor_doctor(report)),
        DoctorFormat::Pretty => {
            println!("Project: {}", report.root);
            println!("Config:  {}", report.config);
            println!();
            // Logs keep whole names; the column grows to fit them, up to a point.
            let width = report
                .tools
                .iter()
                .map(|entry| crate::term::visible_width(&entry.name))
                .max()
                .unwrap_or(0)
                .clamp(14, 40);
            for entry in &report.tools {
                if !entry.enabled {
                    let reason = if report.left_to_pawl(entry) {
                        "run by Pawl"
                    } else if entry.detected {
                        "disabled"
                    } else {
                        "not detected"
                    };
                    println!("  – {:<width$} {reason}", entry.name);
                } else if !entry.check_enabled {
                    let reason = if entry.format_or_fix_available {
                        "check disabled; format/fix available"
                    } else {
                        "check disabled"
                    };
                    println!("  – {:<width$} {reason}", entry.name);
                } else if entry.available {
                    println!("  ✓ {:<width$} {}", entry.name, entry.command);
                } else if entry.required {
                    println!("  ✗ {:<width$} missing", entry.name);
                    if let Some(guidance) = &entry.guidance {
                        println!("    {guidance}");
                    }
                } else {
                    println!("  ! {:<width$} missing (optional)", entry.name);
                }
            }
            if let Some(notice) = report.hooks_notice() {
                println!();
                println!("  ! {notice}");
            }
            if !report.deployment_findings.is_empty() {
                println!();
                println!("Deployment policy:");
                for finding in &report.deployment_findings {
                    println!("  ✗ {}", terminal_line(finding));
                }
                println!(
                    "    Run `{}` after fixing these findings.",
                    crate::runner::DEPLOY_AUDIT_COMMAND
                );
            }
            if let Some(preset) = &report.preset {
                println!();
                match preset.state.as_str() {
                    "current" => println!(
                        "Preset:  {} (catalog {}, current)",
                        preset.profile, preset.catalog_version
                    ),
                    "update-available" => {
                        println!(
                            "Preset:  {} (catalog {} → {}, update available)",
                            preset.profile, preset.catalog_version, preset.current_catalog_version
                        );
                        for issue in &preset.issues {
                            println!("  ! {issue}");
                        }
                        println!("    Run `quality preset update --dry-run` to review changes.");
                    }
                    _ => {
                        println!("Preset:  incompatible");
                        for issue in &preset.issues {
                            println!("  ✗ {issue}");
                        }
                    }
                }
            }
        }
        DoctorFormat::Agent => print!("{}", render_agent_doctor(report)),
        DoctorFormat::Json => {
            println!("{}", doctor_json(report)?)
        }
        DoctorFormat::Github => print_github_doctor(report),
    }
    if !matches!(format, DoctorFormat::Json) {
        if matches!(format, DoctorFormat::Pretty | DoctorFormat::Agent)
            && !report.config_improvements.is_empty()
        {
            println!("\nConfiguration improvements");
            for hint in report.config_improvements.iter().take(10) {
                println!("- {hint}");
            }
            if report.config_improvements.len() > 10 {
                println!("Run `quality doctor --format json` for all suggestions.");
            }
        }
        for item in &report.environment {
            println!("Environment: {item}");
        }
    }
    Ok(())
}

/// Untrusted text on one terminal line: control characters, escape sequences
/// included, become spaces and each run of whitespace becomes one space.
fn terminal_line(value: &str) -> String {
    value
        .split(|character: char| character.is_control() || character.is_whitespace())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The run's wall time and the summed time of its tasks, in seconds.
fn run_seconds(report: &RunReport) -> (f64, f64) {
    let tasks: u128 = report.results.iter().map(|result| result.duration_ms).sum();
    (report.duration_ms as f64 / 1000.0, tasks as f64 / 1000.0)
}

/// Wall time for the run next to the summed task time it replaced.
fn timing_summary(report: &RunReport) -> String {
    let (wall, tasks) = run_seconds(report);
    let cached = report.cached();
    format!(
        "Time: {wall:.2}s wall, {tasks:.2}s across {}{}.",
        crate::term::plural(report.results.len(), "tool"),
        if cached == 0 {
            String::new()
        } else {
            format!(" ({cached} cached)")
        }
    )
}

/// How the tools of a run came out at the fail level. A tool whose findings all fall
/// below the fail level counts as passed, as it does for the exit status.
struct Tally {
    passed: usize,
    failed: usize,
    optional: usize,
}

fn tally(report: &RunReport, fail_level: Severity) -> Tally {
    let failed = report
        .results
        .iter()
        .filter(|result| RunReport::result_failed_at(result, fail_level))
        .count();
    let optional = report
        .results
        .iter()
        .filter(|result| matches!(result.status, Status::Missing) && result.guidance.is_none())
        .count();
    Tally {
        passed: report.results.len() - failed - optional,
        failed,
        optional,
    }
}

fn report_path(root: &Path, path: &str, workspace: Option<&Path>) -> String {
    let resolved = root.join(path);
    let path = workspace
        .and_then(|workspace| resolved.strip_prefix(workspace).ok())
        .unwrap_or_else(|| Path::new(path))
        .to_string_lossy()
        .into_owned();
    #[cfg(windows)]
    let path = path.replace('\\', "/");
    path
}

fn github_workspace() -> Option<std::path::PathBuf> {
    std::env::var_os("GITHUB_WORKSPACE").map(|workspace| {
        let workspace = std::path::PathBuf::from(workspace);
        workspace.canonicalize().unwrap_or(workspace)
    })
}

fn changed_scope(scope: &crate::runner::RunScope) -> Option<(&str, usize)> {
    Some((scope.base.as_deref()?, scope.files?))
}

fn selection_description(scope: &crate::runner::RunScope) -> String {
    let mut parts = Vec::new();
    if !scope.only.is_empty() {
        parts.push(format!("only {}", scope.only.join(", ")));
    }
    if !scope.exclude.is_empty() {
        parts.push(format!("excluding {}", scope.exclude.join(", ")));
    }
    parts.join("; ")
}

#[cfg(test)]
mod tests {
    use super::pretty::rich_timing;
    use super::*;
    use crate::diagnostics::Diagnostic;
    use crate::runner::FailureKind;
    use crate::runner::ToolResult;

    pub(super) fn tool_result(executed: bool) -> crate::runner::ToolResult {
        ToolResult {
            tool: "example".to_owned(),
            name: "Example".to_owned(),
            status: if executed {
                Status::Passed
            } else {
                Status::Missing
            },
            executed,
            failure_kind: None,
            duration_ms: 0,
            command: "example".to_owned(),
            diagnostics: Vec::new(),
            output: String::new(),
            output_truncated: false,
            guidance: (!executed).then(|| "install example".to_owned()),
            cached: false,
            owns_baseline: false,
            baseline_safe: executed,
        }
    }

    #[test]
    fn findings_below_the_fail_level_do_not_count_as_failures() {
        let mut warned = tool_result(true);
        warned.status = Status::Failed;
        warned.failure_kind = Some(FailureKind::Code);
        warned.diagnostics.push(Diagnostic {
            tool: "example".to_owned(),
            path: Some("a.ts".to_owned()),
            line: Some(2),
            column: Some(3),
            severity: "warning".to_owned(),
            message: "Unexpected console statement.".to_owned(),
            rule: Some("no-console".to_owned()),
        });
        let report = RunReport::new(
            vec![warned, tool_result(true)],
            None,
            crate::runner::ExecutionSettings::default(),
        );
        let at_error = tally(&report, Severity::Error);
        assert_eq!(
            (at_error.passed, at_error.failed, at_error.optional),
            (2, 0, 0)
        );
        assert!(!report.failed_at(Severity::Error));
        let at_warning = tally(&report, Severity::Warning);
        assert_eq!((at_warning.passed, at_warning.failed), (1, 1));
        assert!(report.failed_at(Severity::Warning));

        let mut missing = tool_result(false);
        missing.guidance = None;
        let report = RunReport::new(
            vec![missing, tool_result(false)],
            None,
            crate::runner::ExecutionSettings::default(),
        );
        let counted = tally(&report, Severity::Error);
        assert_eq!(
            (counted.passed, counted.failed, counted.optional),
            (0, 1, 1)
        );
    }

    pub(super) fn doctor_report(deployment_findings: Vec<String>) -> DoctorReport {
        DoctorReport {
            environment: Vec::new(),
            schema_version: crate::runner::OK_REPORT_SCHEMA_VERSION,
            root: "/project".to_owned(),
            config: "quality.yml".to_owned(),
            tools: Vec::new(),
            preset: None,
            pawl: false,
            inactive_hooks: Vec::new(),
            config_improvements: Vec::new(),
            deployment_findings,
        }
    }

    #[test]
    fn doctor_json_omits_empty_deployment_findings_and_fails_on_any() {
        let value: serde_json::Value =
            serde_json::from_str(&doctor_json(&doctor_report(Vec::new())).unwrap()).unwrap();
        assert_eq!(value["ok"], true);
        assert!(value.get("deployment_findings").is_none());

        let blocked = doctor_report(vec!["Deploys skip the audit.".to_owned()]);
        let value: serde_json::Value =
            serde_json::from_str(&doctor_json(&blocked).unwrap()).unwrap();
        assert_eq!(value["ok"], false);
        assert_eq!(
            value["deployment_findings"],
            serde_json::json!(["Deploys skip the audit."])
        );
    }

    #[test]
    fn deployment_failures_report_code_errors_outside_the_baseline() {
        let report = RunReport::deployment_failure(
            vec!["First finding.".to_owned(), "Second finding.".to_owned()],
            crate::runner::ExecutionSettings::default(),
        );
        assert_eq!(report.results.len(), 1);
        let result = &report.results[0];
        assert_eq!(result.tool, crate::runner::DEPLOY_AUDIT_TOOL);
        assert!(matches!(result.status, Status::Failed));
        assert!(matches!(result.failure_kind, Some(FailureKind::Code)));
        assert!(result.executed && !result.baseline_safe && !result.owns_baseline);
        assert!(result.output.is_empty());
        assert_eq!(
            result
                .diagnostics
                .iter()
                .map(|diagnostic| (diagnostic.severity.as_str(), diagnostic.message.as_str()))
                .collect::<Vec<_>>(),
            [("error", "First finding."), ("error", "Second finding.")]
        );
        assert!(result.diagnostics.iter().all(|diagnostic| {
            diagnostic.path.is_none() && diagnostic.line.is_none() && diagnostic.column.is_none()
        }));
        assert_eq!((report.summary.failed, report.summary.errors), (1, 2));
        assert!(report.summary.files.is_empty());
        for level in [Severity::Info, Severity::Warning, Severity::Error] {
            assert!(report.failed_at(level));
        }
    }

    #[test]
    fn terminal_lines_drop_control_sequences() {
        assert_eq!(terminal_line("a\u{1b}[2J\n  b\tc"), "a [2J b c");
    }

    #[test]
    fn run_json_is_version_two_and_carries_ok() {
        let report = RunReport::new(
            vec![tool_result(true)],
            None,
            crate::runner::ExecutionSettings::default(),
        );
        let value: serde_json::Value =
            serde_json::from_str(&run_json(&report, Severity::Error).unwrap()).unwrap();
        assert_eq!(value["schema_version"], 2);
        assert_eq!(value["ok"], true);
    }

    #[test]
    fn the_full_view_ends_with_wall_and_summed_task_time() {
        let mut slow = tool_result(true);
        slow.duration_ms = 1_500;
        let mut quick = tool_result(true);
        quick.duration_ms = 750;
        let mut cached = tool_result(true);
        cached.cached = true;
        let mut report = RunReport::new(
            vec![slow, quick, cached],
            None,
            crate::runner::ExecutionSettings::default(),
        );
        report.duration_ms = 1_600;
        assert_eq!(
            rich_timing(&report),
            "Ran 3 tools in 1.60s wall, 2.25s of task time, 1 from cache."
        );
        assert_eq!(
            timing_summary(&report),
            "Time: 1.60s wall, 2.25s across 3 tools (1 cached)."
        );
    }
}
