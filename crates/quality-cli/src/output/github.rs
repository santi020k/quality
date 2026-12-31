//! GitHub annotations and the step summary.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};

use super::{changed_scope, github_workspace, report_path, timing_summary};
use crate::cli::Severity;
use crate::runner::{DoctorReport, RunReport, Status};

pub(super) fn print_github_run(
    report: &RunReport,
    report_level: Severity,
    fail_level: Severity,
    root: &Path,
) -> Result<()> {
    let workspace = github_workspace();
    let mut annotations = 0;
    for result in &report.results {
        for diagnostic in &result.diagnostics {
            if !report_level.includes(&diagnostic.severity) {
                continue;
            }
            annotations += 1;
            let command = github_level(&diagnostic.severity);
            let mut properties = Vec::new();
            if let Some(path) = &diagnostic.path {
                properties.push(format!(
                    "file={}",
                    escape_github_property(&report_path(root, path, workspace.as_deref()))
                ));
            }
            if let Some(line) = diagnostic.line.filter(|line| *line > 0) {
                properties.push(format!("line={line}"));
            }
            if let Some(column) = diagnostic.column.filter(|column| *column > 0) {
                properties.push(format!("col={column}"));
            }
            let title = diagnostic
                .rule
                .as_ref()
                .map(|rule| format!("{} ({rule})", result.name))
                .unwrap_or_else(|| result.name.clone());
            properties.push(format!("title={}", escape_github_property(&title)));
            println!(
                "::{command} {}::{}",
                properties.join(","),
                escape_github_data(&diagnostic.message)
            );
        }
    }

    // A cached pass counts: it is the result of an earlier run of the same inputs.
    let passed = report
        .results
        .iter()
        .filter(|result| {
            (result.executed || result.cached) && matches!(result.status, Status::Passed)
        })
        .count();
    let executed = report
        .results
        .iter()
        .filter(|result| result.executed || result.cached)
        .count();
    if report.failed_at(fail_level) {
        println!(
            "::notice title=quality::{} from {}; {} passed",
            crate::term::plural(annotations, "annotation"),
            crate::term::plural(executed, "tool"),
            passed
        );
    } else {
        let detail = report
            .scope
            .as_ref()
            .and_then(changed_scope)
            .map(|(_, files)| format!(" for {}", crate::term::plural(files, "changed file")))
            .unwrap_or_default();
        println!(
            "::notice title=quality::{} passed{}",
            if executed == 1 {
                "The quality tool".to_owned()
            } else {
                format!("All {executed} quality tools")
            },
            detail
        );
    }
    if report.suppressed > 0 {
        println!(
            "::notice title=quality baseline::{} suppressed",
            crate::term::plural(report.suppressed, "existing finding")
        );
    }
    write_github_summary(report, report_level, fail_level)?;
    Ok(())
}

pub(super) fn write_github_summary(
    report: &RunReport,
    report_level: Severity,
    fail_level: Severity,
) -> Result<()> {
    let Ok(path) = std::env::var("GITHUB_STEP_SUMMARY") else {
        return Ok(());
    };
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("could not open GitHub step summary {path}"))?;
    writeln!(file, "## Quality report\n")?;
    if let Some((base, files)) = report.scope.as_ref().and_then(changed_scope) {
        writeln!(
            file,
            "Checked **{} changed files** against `{}`.\n",
            files, base
        )?;
    }
    if let Some(scope) = &report.scope {
        write_selection_summary(&mut file, scope)?;
    }
    if let Some(validation) = &report.validation {
        for disabled in validation
            .disabled
            .iter()
            .filter(|item| item.newly_disabled == Some(true))
        {
            let reason = disabled
                .reason
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .replace('`', "'");
            writeln!(file, "**Newly disabled** `{}` — `{reason}`\n", disabled.id)?;
        }
    }
    writeln!(file, "| Adapter | Result | Findings | Duration |")?;
    writeln!(file, "| --- | --- | ---: | ---: |")?;
    // Slowest first: the top rows are where the run spends its time.
    let mut ordered: Vec<_> = report.results.iter().collect();
    ordered.sort_by_key(|result| std::cmp::Reverse(result.duration_ms));
    for result in ordered {
        let findings = result
            .diagnostics
            .iter()
            .filter(|diagnostic| report_level.includes(&diagnostic.severity))
            .count();
        let status = if RunReport::result_failed_at(result, fail_level) {
            "❌ Failed"
        } else {
            match result.status {
                Status::Passed if result.cached => "♻️ Cached",
                Status::Passed => "✅ Passed",
                Status::Failed => "⚠️ Findings",
                Status::Missing => "➖ Optional",
            }
        };
        writeln!(
            file,
            "| {} | {status} | {findings} | {:.2}s |",
            escape_markdown_cell(&result.name),
            result.duration_ms as f64 / 1000.0
        )?;
    }
    for skipped in &report.skipped {
        writeln!(
            file,
            "| {} | ⏭️ Skipped: {} | 0 | – |",
            escape_markdown_cell(&skipped.name),
            escape_markdown_cell(&skipped.reason)
        )?;
    }
    for unchanged in &report.unchanged {
        writeln!(
            file,
            "| {} | ➖ Unchanged: {} | 0 | – |",
            escape_markdown_cell(&unchanged.name),
            escape_markdown_cell(&unchanged.reason)
        )?;
    }
    writeln!(file, "\n{}", timing_summary(report))?;
    if report.suppressed > 0 {
        writeln!(
            file,
            "\n{} baseline findings were suppressed.",
            report.suppressed
        )?;
    }
    Ok(())
}

fn escape_markdown_cell(value: &str) -> String {
    value.replace('|', "\\|").replace('\n', " ")
}

fn write_selection_summary(file: &mut impl Write, scope: &crate::runner::RunScope) -> Result<()> {
    if !scope.only.is_empty() {
        writeln!(file, "Selected adapters: `{}`.\n", scope.only.join("`, `"))?;
    }
    if !scope.exclude.is_empty() {
        writeln!(
            file,
            "Excluded adapters: `{}`.\n",
            scope.exclude.join("`, `")
        )?;
    }
    Ok(())
}

pub(super) fn print_github_doctor(report: &DoctorReport) {
    let mut missing = 0;
    for entry in &report.tools {
        if entry.enabled && entry.required && !entry.available {
            missing += 1;
            let message = entry
                .guidance
                .as_deref()
                .unwrap_or("Required tool is missing");
            println!(
                "::error title={}::{}",
                escape_github_property(&format!("{} is missing", entry.name)),
                escape_github_data(message)
            );
        }
    }
    for finding in &report.deployment_findings {
        println!(
            "::error title=Deployment policy::{}",
            escape_github_data(finding)
        );
    }
    if let Some(notice) = report.hooks_notice() {
        println!(
            "::warning title=quality doctor::{}",
            escape_github_data(&notice)
        );
    }
    if missing == 0 && report.deployment_findings.is_empty() {
        println!("::notice title=quality doctor::All required tools are available");
    }
}

fn github_level(severity: &str) -> &str {
    match severity {
        "error" => "error",
        "warning" => "warning",
        _ => "notice",
    }
}

fn escape_github_data(value: &str) -> String {
    value
        .replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

fn escape_github_property(value: &str) -> String {
    escape_github_data(value)
        .replace(':', "%3A")
        .replace(',', "%2C")
}
