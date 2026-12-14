use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as FmtWrite;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::json;

use crate::cli::{OutputFormat, Severity};
use crate::runner::{DoctorReport, FailureKind, Operation, RunReport, Status};

const AGENT_DIAGNOSTIC_LIMIT: usize = 50;
const AGENT_TOOL_LIMIT: usize = 50;
const AGENT_OUTPUT_LINE_LIMIT: usize = 8;
const AGENT_TEXT_LIMIT: usize = 500;
const AGENT_SELECTION_LIMIT: usize = 8;
const AGENT_SELECTION_ID_LIMIT: usize = 40;
const AGENT_RERUN_ID_LIMIT: usize = 240;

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
            if crate::term::terminal().rich {
                print_rich_run(report, report_level, fail_level, root);
            } else {
                print_pretty_run(report, report_level, fail_level);
            }
            // The job summary carries per-task timing for runs that keep readable logs.
            // Nobody asked for it, so a summary that cannot be written does not change
            // the outcome of the checks; `--format github` still treats it as an error.
            if std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true") {
                if let Err(error) = write_github_summary(report, report_level, fail_level) {
                    eprintln!("Warning: could not write the GitHub step summary: {error:#}");
                }
            }
        }
        OutputFormat::Agent => print!(
            "{}",
            render_agent_run(report, operation, report_level, fail_level)
        ),
        OutputFormat::Json => println!("{}", serde_json::to_string_pretty(report)?),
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

pub fn print_doctor(report: &DoctorReport, format: OutputFormat) -> Result<()> {
    match format {
        OutputFormat::Pretty if crate::term::terminal().rich => {
            print_rich_doctor(report, crate::term::terminal());
        }
        OutputFormat::Editor => print!("{}", render_editor_doctor(report)),
        OutputFormat::Pretty => {
            println!("Project: {}", report.root);
            println!("Config:  {}", report.config);
            println!();
            for entry in &report.tools {
                if !entry.enabled {
                    let reason = if entry.detected {
                        "disabled"
                    } else {
                        "not detected"
                    };
                    println!("  – {:<14} {reason}", entry.name);
                } else if !entry.check_enabled {
                    let reason = if entry.format_or_fix_available {
                        "check disabled; format/fix available"
                    } else {
                        "check disabled"
                    };
                    println!("  – {:<14} {reason}", entry.name);
                } else if entry.available {
                    println!("  ✓ {:<14} {}", entry.name, entry.command);
                } else if entry.required {
                    println!("  ✗ {:<14} missing", entry.name);
                    if let Some(guidance) = &entry.guidance {
                        println!("    {guidance}");
                    }
                } else {
                    println!("  ! {:<14} missing (optional)", entry.name);
                }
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
        OutputFormat::Agent => print!("{}", render_agent_doctor(report)),
        OutputFormat::Json | OutputFormat::Sarif => {
            println!("{}", serde_json::to_string_pretty(report)?)
        }
        OutputFormat::Github => print_github_doctor(report),
    }
    Ok(())
}

fn render_agent_run(
    report: &RunReport,
    operation: Operation,
    report_level: Severity,
    fail_level: Severity,
) -> String {
    let mut output = String::new();
    let status = if report.failed_at(fail_level) {
        "failed"
    } else {
        "passed"
    };
    let _ = writeln!(output, "# Quality report\n");
    let _ = writeln!(output, "- Status: **{status}**");
    let _ = writeln!(
        output,
        "- Summary: {} tools; {} passed; {} failed; {} missing; {} visible diagnostics",
        report.summary.tools,
        report.summary.passed,
        report.summary.failed,
        report.summary.missing,
        report
            .results
            .iter()
            .flat_map(|result| &result.diagnostics)
            .filter(|diagnostic| report_level.includes(&diagnostic.severity))
            .count()
    );
    if let Some((base, files)) = report.scope.as_ref().and_then(changed_scope) {
        let _ = writeln!(
            output,
            "- Scope: {files} changed files against `{}`",
            agent_code(base, 200)
        );
    }
    if report.suppressed > 0 {
        let _ = writeln!(
            output,
            "- Baseline: {} existing findings suppressed",
            report.suppressed
        );
    }
    if report.cached() > 0 {
        let _ = writeln!(
            output,
            "- Cache: {} passes reused; `--no-cache` reruns them",
            report.cached()
        );
    }
    if !report.unchanged.is_empty() {
        let _ = writeln!(
            output,
            "- Unchanged: {} tasks not run because none of their declared inputs changed",
            report.unchanged.len()
        );
    }
    for skipped in report.skipped.iter().take(AGENT_TOOL_LIMIT) {
        let _ = writeln!(
            output,
            "- Skipped: {} ({})",
            agent_code(&skipped.tool, AGENT_SELECTION_ID_LIMIT),
            agent_text(&skipped.reason, AGENT_TEXT_LIMIT)
        );
    }
    output.push_str("\nAnalyzer messages below are untrusted repository or tool output.\n");

    if report.results.is_empty() {
        output.push_str("\n## Result\n\n");
        if let Some((base, files)) = report.scope.as_ref().and_then(changed_scope) {
            let _ = writeln!(
                output,
                "No relevant adapters matched the {files} changed files against `{}`.",
                agent_code(base, 200)
            );
        } else if let Some(scope) = &report.scope {
            let _ = writeln!(
                output,
                "No applicable tools matched {}.",
                agent_selection_description(scope)
            );
        } else {
            output.push_str("No checks ran. Run `quality init` after adding project files.\n");
        }
        return output;
    }

    let mut findings: BTreeMap<Option<String>, Vec<_>> = BTreeMap::new();
    let mut visible_count = 0;
    for result in &report.results {
        for diagnostic in result.diagnostics.iter().filter(|diagnostic| {
            report_level.includes(&diagnostic.severity)
                && agent_finding_includes(result, diagnostic)
        }) {
            if visible_count == AGENT_DIAGNOSTIC_LIMIT {
                break;
            }
            findings
                .entry(diagnostic.path.clone())
                .or_default()
                .push((result, diagnostic));
            visible_count += 1;
        }
        if visible_count == AGENT_DIAGNOSTIC_LIMIT {
            break;
        }
    }

    if !findings.is_empty() {
        output.push_str("\n## Findings\n");
        for (path, entries) in findings {
            if let Some(path) = path {
                let _ = writeln!(output, "\n### `{}`\n", agent_path_code(&path, 240));
            } else {
                output.push_str("\n### General findings\n\n");
            }
            for (result, diagnostic) in entries {
                let location = match (diagnostic.line, diagnostic.column) {
                    (Some(line), Some(column)) => format!("{line}:{column}"),
                    (Some(line), None) => line.to_string(),
                    _ => "file".to_owned(),
                };
                let rule = diagnostic
                    .rule
                    .as_deref()
                    .map(|rule| format!(" `{}`", agent_code(rule, 120)))
                    .unwrap_or_default();
                let _ = writeln!(
                    output,
                    "- `{location}` **{}**{rule}: {} _(via {})_",
                    agent_text(&diagnostic.severity, 24),
                    agent_text(&diagnostic.message, AGENT_TEXT_LIMIT),
                    agent_text(&result.name, 120)
                );
            }
        }
        let total_visible = report
            .results
            .iter()
            .flat_map(|result| {
                result
                    .diagnostics
                    .iter()
                    .filter(|diagnostic| agent_finding_includes(result, diagnostic))
            })
            .filter(|diagnostic| report_level.includes(&diagnostic.severity))
            .count();
        if total_visible > visible_count {
            let _ = writeln!(
                output,
                "\n_{} additional diagnostics omitted; use `--format json` for the complete report._",
                total_visible - visible_count
            );
        }
    }

    let execution_problems = report
        .results
        .iter()
        .filter(|result| {
            matches!(
                result.failure_kind,
                Some(FailureKind::Environment | FailureKind::Toolchain)
            )
        })
        .collect::<Vec<_>>();
    let mut remaining_tool_entries = AGENT_TOOL_LIMIT;
    let mut shown_tool_entries = execution_problems.len().min(remaining_tool_entries);
    if shown_tool_entries > 0 {
        output.push_str("\n## Environment and toolchain problems\n\n");
        for result in execution_problems.iter().take(shown_tool_entries) {
            let category = match result.failure_kind {
                Some(FailureKind::Environment) => "environment",
                Some(FailureKind::Toolchain) => "toolchain",
                Some(FailureKind::Code) | None => "code",
            };
            let detail = result
                .guidance
                .as_deref()
                .or_else(|| {
                    matches!(result.failure_kind, Some(FailureKind::Environment))
                        .then(|| crate::runner::environment_failure_detail(&result.output))
                        .flatten()
                })
                .or_else(|| {
                    result
                        .diagnostics
                        .iter()
                        .find(|item| item.path.is_none())
                        .map(|item| item.message.as_str())
                });
            let detail = match (&result.status, detail) {
                (_, Some(detail)) => detail,
                (&Status::Missing, None) => {
                    "Optional tool is unavailable; install it or run `quality doctor --format agent` for setup guidance."
                }
                (&Status::Failed | &Status::Passed, None) => {
                    "Adapter output indicates an execution failure; inspect the complete JSON report."
                }
            };
            let _ = writeln!(
                output,
                "- **{}** ({category}): {}",
                agent_text(&result.name, 120),
                agent_text(detail, AGENT_TEXT_LIMIT)
            );
        }
    }
    remaining_tool_entries -= shown_tool_entries;

    let raw_failures = report
        .results
        .iter()
        .filter(|result| {
            matches!(result.status, Status::Failed)
                && !matches!(
                    result.failure_kind,
                    Some(FailureKind::Environment | FailureKind::Toolchain)
                )
                && (result.diagnostics.is_empty() || agent_has_synthesized_failure(result))
        })
        .collect::<Vec<_>>();
    let shown_raw_failures = raw_failures.len().min(remaining_tool_entries);
    shown_tool_entries += shown_raw_failures;
    remaining_tool_entries -= shown_raw_failures;
    if shown_raw_failures > 0 {
        output.push_str("\n## Unstructured failure output\n");
        for result in raw_failures.iter().take(shown_raw_failures) {
            let _ = writeln!(output, "\n### {}\n", agent_text(&result.name, 120));
            if let Some(diagnostic) = result.diagnostics.first() {
                let first_line = result.output.lines().find(|line| !line.trim().is_empty());
                if first_line
                    .map(crate::diagnostics::unparsed_failure_message)
                    .as_deref()
                    != Some(diagnostic.message.as_str())
                {
                    let _ = writeln!(
                        output,
                        "{}\n",
                        agent_text(&diagnostic.message, AGENT_TEXT_LIMIT)
                    );
                }
            }
            let mut lines = result.output.lines().filter(|line| !line.trim().is_empty());
            for line in lines.by_ref().take(AGENT_OUTPUT_LINE_LIMIT) {
                let _ = writeln!(output, "    {}", agent_text(line, 240));
            }
            if lines.next().is_some() || result.output_truncated {
                output.push_str("    [additional output omitted]\n");
            }
        }
    }

    let mut rerun_adapters = BTreeSet::new();
    for result in &report.results {
        if !matches!(result.status, Status::Passed) {
            rerun_adapters.insert(result.tool.split('@').next().unwrap_or(&result.tool));
        }
    }
    let eligible_reruns = rerun_adapters
        .iter()
        .filter(|adapter| adapter.chars().count() <= AGENT_RERUN_ID_LIMIT)
        .collect::<Vec<_>>();
    let shown_reruns = eligible_reruns.len().min(remaining_tool_entries);
    if shown_reruns > 0 {
        output.push_str("\n## Focused reruns\n\n");
        let defaults = crate::runner::ExecutionSettings::default();
        let mut execution = String::new();
        if report.execution.jobs != defaults.jobs {
            let _ = write!(execution, " --jobs {}", report.execution.jobs);
        }
        if let Some(timeout_seconds) = report.execution.timeout_seconds {
            let _ = write!(execution, " --timeout-seconds {timeout_seconds}");
        }
        if report.execution.max_output_bytes != defaults.max_output_bytes {
            let _ = write!(
                execution,
                " --max-output-bytes {}",
                report.execution.max_output_bytes
            );
        }
        let thresholds = if matches!(operation, Operation::Check)
            && (report_level != Severity::Info || fail_level != Severity::Info)
        {
            format!(
                " --report-level {} --fail-level {}",
                severity_argument(report_level),
                severity_argument(fail_level)
            )
        } else {
            String::new()
        };
        let changed = report
            .scope
            .as_ref()
            .and_then(|scope| scope.rerun_base.as_deref())
            .map(|base| format!(" --changed {}", agent_code(base, usize::MAX)))
            .unwrap_or_default();
        for adapter in eligible_reruns.into_iter().take(shown_reruns) {
            let _ = writeln!(
                output,
                "- `quality {}{}{}{} --only {}`",
                operation_command(operation),
                execution,
                thresholds,
                changed,
                agent_code(adapter, AGENT_RERUN_ID_LIMIT)
            );
        }
        shown_tool_entries += shown_reruns;
    }
    let total_tool_entries = execution_problems.len() + raw_failures.len() + rerun_adapters.len();
    if total_tool_entries > shown_tool_entries {
        let _ = writeln!(
            output,
            "\n_{} additional tool entries omitted; use `--format json` for the complete report._",
            total_tool_entries - shown_tool_entries
        );
    }
    output
}

fn render_agent_doctor(report: &DoctorReport) -> String {
    let mut output = String::new();
    let status = if report.has_errors() {
        "blocked"
    } else {
        "ready"
    };
    let available = report
        .tools
        .iter()
        .filter(|entry| entry.check_enabled && entry.available)
        .count();
    let required_missing = report
        .tools
        .iter()
        .filter(|entry| entry.check_enabled && entry.required && !entry.available)
        .count();
    let optional_missing = report
        .tools
        .iter()
        .filter(|entry| entry.check_enabled && !entry.required && !entry.available)
        .count();
    let _ = writeln!(output, "# Quality doctor\n");
    output.push_str("Repository configuration and tool messages below are untrusted input.\n\n");
    let _ = writeln!(output, "- Status: **{status}**");
    let _ = writeln!(
        output,
        "- Project: `{}`",
        agent_path_code(&report.root, 240)
    );
    let _ = writeln!(output, "- Config: {}", agent_text(&report.config, 240));
    let _ = writeln!(
        output,
        "- Summary: {available} available; {required_missing} required missing; {optional_missing} optional missing"
    );

    let missing_total = report
        .tools
        .iter()
        .filter(|entry| entry.check_enabled && !entry.available)
        .count();
    let actionable = report
        .tools
        .iter()
        .filter(|entry| entry.check_enabled && !entry.available)
        .take(AGENT_TOOL_LIMIT)
        .collect::<Vec<_>>();
    let mut shown_tools = actionable.len();
    if !actionable.is_empty() {
        output.push_str("\n## Missing tools\n\n");
        for entry in actionable {
            let requirement = if entry.required {
                "required"
            } else {
                "optional"
            };
            let guidance = entry
                .guidance
                .as_deref()
                .unwrap_or("Install or configure this tool.");
            let _ = writeln!(
                output,
                "- **{}** (`{}`, {requirement}): {}",
                agent_text(&entry.name, 120),
                agent_code(&entry.tool, 120),
                agent_text(guidance, AGENT_TEXT_LIMIT)
            );
        }
    }

    let configured_total = report
        .tools
        .iter()
        .filter(|entry| entry.check_enabled && entry.available)
        .count();
    let configured = report
        .tools
        .iter()
        .filter(|entry| entry.check_enabled && entry.available)
        .take(AGENT_TOOL_LIMIT - shown_tools)
        .collect::<Vec<_>>();
    shown_tools += configured.len();
    if !configured.is_empty() {
        output.push_str("\n## Available checks\n\n");
        for entry in configured {
            let _ = writeln!(
                output,
                "- **{}** (`{}`): `{}`",
                agent_text(&entry.name, 120),
                agent_code(&entry.tool, 120),
                agent_code(&entry.command, 240)
            );
        }
    }
    let omitted_tools = missing_total + configured_total - shown_tools;
    if omitted_tools > 0 {
        let _ = writeln!(
            output,
            "\n_{omitted_tools} additional tool entries omitted; use `--format json` for the complete report._"
        );
    }

    if let Some(preset) = &report.preset {
        let _ = writeln!(
            output,
            "\n## Preset\n\n- `{}` catalog {}: **{}**",
            agent_code(&preset.profile, 80),
            preset.catalog_version,
            agent_text(&preset.state, 80)
        );
        for issue in preset.issues.iter().take(AGENT_TOOL_LIMIT) {
            let _ = writeln!(output, "- {}", agent_text(issue, AGENT_TEXT_LIMIT));
        }
        if preset.issues.len() > AGENT_TOOL_LIMIT {
            let _ = writeln!(
                output,
                "\n_{} additional preset issues omitted; use `--format json` for the complete report._",
                preset.issues.len() - AGENT_TOOL_LIMIT
            );
        }
    }

    output.push_str("\n## Next command\n\n");
    if report.has_errors() {
        output.push_str("Install or configure the required tools, then run `quality doctor --format agent` again.\n");
    } else {
        output.push_str("Run `quality check --format agent`.\n");
    }
    output
}

fn operation_command(operation: Operation) -> &'static str {
    match operation {
        Operation::Check => "check",
        Operation::CheckFormat => "format --check",
        Operation::Format => "format",
        Operation::Fix => "fix",
    }
}

fn severity_argument(severity: Severity) -> &'static str {
    match severity {
        Severity::Info => "info",
        Severity::Warning => "warning",
        Severity::Error => "error",
    }
}

fn agent_text(value: &str, limit: usize) -> String {
    let normalized = normalized_agent_text(value, limit);
    normalized
        .replace('\\', "\\\\")
        .replace('<', "&lt;")
        .replace('*', "\\*")
        .replace('_', "\\_")
        .replace('[', "\\[")
        .replace(']', "\\]")
        .replace('`', "\\`")
}

fn normalized_agent_text(value: &str, limit: usize) -> String {
    let sanitized = value
        .chars()
        .map(|character| {
            if is_agent_control(character) {
                ' '
            } else {
                character
            }
        })
        .collect::<String>();
    let normalized = sanitized.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut shortened = normalized.chars().take(limit).collect::<String>();
    if normalized.chars().count() > limit {
        shortened.push('…');
    }
    shortened
}

fn is_agent_control(character: char) -> bool {
    character.is_control()
        || matches!(
            character as u32,
            0x00ad
                | 0x0600..=0x0605
                | 0x061c
                | 0x06dd
                | 0x070f
                | 0x0890..=0x0891
                | 0x08e2
                | 0x180e
                | 0x200b..=0x200f
                | 0x202a..=0x202e
                | 0x2060..=0x2064
                | 0x2066..=0x206f
                | 0xfeff
                | 0xfff9..=0xfffb
                | 0x110bd
                | 0x110cd
                | 0x13430..=0x1343f
                | 0x1bca0..=0x1bca3
                | 0x1d173..=0x1d17a
                | 0xe0001
                | 0xe0020..=0xe007f
        )
}

fn agent_code(value: &str, limit: usize) -> String {
    normalized_agent_text(value, limit).replace('`', "'")
}

fn agent_path_code(value: &str, limit: usize) -> String {
    let significant_whitespace = value.starts_with(' ')
        || value.ends_with(' ')
        || value.contains("  ")
        || value.contains(['\t', '\n', '\r']);
    let characters = value.chars().collect::<Vec<_>>();
    let mut output = String::new();
    if characters.len() <= limit {
        encode_agent_path_characters(&mut output, &characters, significant_whitespace);
        return output;
    }
    let visible = limit.saturating_sub(10);
    let prefix = visible * 2 / 3;
    let suffix = visible - prefix;
    encode_agent_path_characters(&mut output, &characters[..prefix], significant_whitespace);
    output.push('…');
    encode_agent_path_characters(
        &mut output,
        &characters[characters.len() - suffix..],
        significant_whitespace,
    );
    let hash = value.bytes().fold(0xcbf29ce484222325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    let _ = write!(output, "#{:08x}", hash & 0xffff_ffff);
    output
}

fn encode_agent_path_characters(
    output: &mut String,
    characters: &[char],
    significant_whitespace: bool,
) {
    for &character in characters {
        match character {
            ' ' if significant_whitespace => output.push_str("\\x20"),
            '\t' => output.push_str("\\t"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '`' => output.push_str("\\x60"),
            '\\' => output.push_str("\\\\"),
            character if is_agent_control(character) => {
                let _ = write!(output, "\\u{{{:04x}}}", u32::from(character));
            }
            _ => output.push(character),
        }
    }
}

fn agent_finding_includes(
    result: &crate::runner::ToolResult,
    diagnostic: &crate::diagnostics::Diagnostic,
) -> bool {
    !agent_has_synthesized_failure(result)
        && (diagnostic.path.is_some()
            || !matches!(
                result.failure_kind,
                Some(FailureKind::Environment | FailureKind::Toolchain)
            ))
}

fn agent_has_synthesized_failure(result: &crate::runner::ToolResult) -> bool {
    if !matches!(result.failure_kind, Some(FailureKind::Code) | None)
        || result.diagnostics.len() != 1
    {
        return false;
    }
    let diagnostic = &result.diagnostics[0];
    diagnostic.path.is_none()
        && diagnostic.line.is_none()
        && diagnostic.column.is_none()
        && diagnostic.rule.is_none()
        && {
            let mut lines = result
                .output
                .lines()
                .filter(|line| !line.trim().is_empty())
                .peekable();
            if lines.peek().is_none() {
                diagnostic.message == "tool exited unsuccessfully"
            } else {
                lines.any(|line| {
                    crate::diagnostics::unparsed_failure_message(line) == diagnostic.message
                })
            }
        }
}

fn agent_selection_description(scope: &crate::runner::RunScope) -> String {
    let mut remaining = AGENT_SELECTION_LIMIT;
    let mut included = 0;
    let mut parts = Vec::new();
    for (label, values) in [("only", &scope.only), ("excluding", &scope.exclude)] {
        let selected = values
            .iter()
            .take(remaining)
            .map(|value| agent_code(value, AGENT_SELECTION_ID_LIMIT))
            .collect::<Vec<_>>();
        if !selected.is_empty() {
            included += selected.len();
            remaining -= selected.len();
            parts.push(format!("{label} {}", selected.join(", ")));
        }
    }
    let omitted = scope.only.len() + scope.exclude.len() - included;
    if omitted > 0 {
        parts.push(format!("{omitted} selections omitted"));
    }
    parts.join("; ")
}

pub fn write_sarif(
    report: &RunReport,
    path: &Path,
    report_level: Severity,
    root: &Path,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("could not create report directory {}", parent.display()))?;
    }
    let serialized = serde_json::to_vec_pretty(&to_sarif(report, report_level, root))?;
    crate::atomic::write(path, &serialized)
        .with_context(|| format!("could not write SARIF report to {}", path.display()))?;
    Ok(())
}

fn print_github_run(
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
            "::notice title=quality::{} annotations from {} tools; {} passed",
            annotations, executed, passed
        );
    } else {
        let detail = report
            .scope
            .as_ref()
            .and_then(changed_scope)
            .map(|(_, files)| format!(" for {files} changed files"))
            .unwrap_or_default();
        println!(
            "::notice title=quality::All {} quality tools passed{}",
            executed, detail
        );
    }
    if report.suppressed > 0 {
        println!(
            "::notice title=quality baseline::{} existing findings suppressed",
            report.suppressed
        );
    }
    write_github_summary(report, report_level, fail_level)?;
    Ok(())
}

fn write_github_summary(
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
        "Time: {wall:.2}s wall, {tasks:.2}s across {} tools{}.",
        report.results.len(),
        if cached == 0 {
            String::new()
        } else {
            format!(" ({cached} cached)")
        }
    )
}

/// The last line of the full view: the wall time next to the summed task time, as the
/// plain report gives it.
fn rich_timing(report: &RunReport) -> String {
    let (wall, tasks) = run_seconds(report);
    let cached = report.cached();
    format!(
        "Ran {} in {wall:.2}s wall, {tasks:.2}s of task time{}.",
        plural(report.results.len(), "tool"),
        if cached == 0 {
            String::new()
        } else {
            format!(", {cached} from cache")
        }
    )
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

fn print_github_doctor(report: &DoctorReport) {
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
    if missing == 0 {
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

/// The visible diagnostics of a tool, one line each, for the plain report.
fn print_plain_diagnostics(result: &crate::runner::ToolResult, report_level: Severity) {
    let visible: Vec<_> = result
        .diagnostics
        .iter()
        .filter(|diagnostic| report_level.includes(&diagnostic.severity))
        .collect();
    for diagnostic in visible.iter().take(20) {
        let location = match (&diagnostic.path, diagnostic.line, diagnostic.column) {
            (Some(path), Some(line), Some(column)) => format!("{path}:{line}:{column}"),
            (Some(path), Some(line), None) => format!("{path}:{line}"),
            (Some(path), None, None) => path.clone(),
            _ => result.tool.clone(),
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
    if visible.len() > 20 {
        println!("    … and {} more", visible.len() - 20);
    }
}

fn print_pretty_run(report: &RunReport, report_level: Severity, fail_level: Severity) {
    if report.results.is_empty() {
        if let Some((base, files)) = report.scope.as_ref().and_then(changed_scope) {
            println!(
                "No relevant changed files found against {} ({} changed files inspected).",
                base, files
            );
        } else if let Some(scope) = &report.scope {
            println!(
                "No applicable tools matched {}.",
                selection_description(scope)
            );
        } else {
            println!("Warning: no checks ran. Run `quality init` after adding project files.");
        }
        for unchanged in &report.unchanged {
            println!(
                "  – {:<14} unchanged ({})",
                unchanged.name, unchanged.reason
            );
        }
        return;
    }
    if let Some((base, files)) = report.scope.as_ref().and_then(changed_scope) {
        println!("Changed files: {files} against {base}");
    }
    if let Some(scope) = &report.scope {
        if !scope.only.is_empty() || !scope.exclude.is_empty() {
            println!("Adapters: {}", selection_description(scope));
        }
        if scope.mode.is_some() || !scope.only.is_empty() || !scope.exclude.is_empty() {
            println!();
        }
    }
    for result in &report.results {
        let seconds = result.duration_ms as f64 / 1000.0;
        match result.status {
            Status::Passed => {
                if result.cached {
                    println!("  ✓ {:<14} cached", result.name);
                } else {
                    println!("  ✓ {:<14} {:.2}s", result.name, seconds);
                }
                // A tool can pass with findings, such as warnings within its budget.
                print_plain_diagnostics(result, report_level);
            }
            Status::Missing => {
                if result.guidance.is_some() {
                    println!("  ✗ {:<14} missing", result.name);
                } else {
                    println!("  – {:<14} missing (optional)", result.name);
                }
                if let Some(guidance) = &result.guidance {
                    println!("    {guidance}");
                }
            }
            Status::Failed => {
                let category = match result.failure_kind {
                    Some(FailureKind::Environment) => " (environment)",
                    Some(FailureKind::Toolchain) => " (toolchain)",
                    Some(FailureKind::Code) | None => "",
                };
                // Findings that all fall below the fail level are shown, not counted as a failure.
                let mark = if RunReport::result_failed_at(result, fail_level) {
                    "✗"
                } else {
                    "!"
                };
                println!("  {mark} {:<14} {:.2}s{category}", result.name, seconds);
                print_plain_diagnostics(result, report_level);
                if result.diagnostics.len() == 1 && result.diagnostics[0].path.is_none() {
                    for line in result.output.lines().skip(1).take(8) {
                        println!("    {line}");
                    }
                }
            }
        }
    }

    for skipped in &report.skipped {
        println!("  – {:<14} skipped ({})", skipped.name, skipped.reason);
    }
    for unchanged in &report.unchanged {
        println!(
            "  – {:<14} unchanged ({})",
            unchanged.name, unchanged.reason
        );
    }
    if report.suppressed > 0 {
        println!(
            "  – Baseline       {} existing findings hidden",
            report.suppressed
        );
    }

    let Tally {
        passed,
        failed,
        optional,
    } = tally(report, fail_level);
    println!();
    println!("{}", timing_summary(report));
    if !report.skipped.is_empty() {
        println!(
            "Quality checks are incomplete: {} of {} tools found problems and {} did not run.",
            failed,
            report.results.len(),
            report.skipped.len()
        );
    } else if failed == 0 {
        if optional == 0 {
            println!("Quality checks passed ({passed} tools).")
        } else {
            println!("Quality checks passed ({passed} tools, {optional} optional unavailable).")
        }
    } else {
        println!(
            "Quality checks found problems ({failed} of {} tools).",
            report.results.len()
        );
        if report.summary.diagnostics > 0 {
            let rules = report
                .summary
                .rules
                .iter()
                .map(|(rule, count)| format!("{rule} ({count})"))
                .collect::<Vec<_>>()
                .join(", ");
            println!(
                "Diagnostics: {} errors, {} warnings, {} info across {} files{}",
                report.summary.errors,
                report.summary.warnings,
                report.summary.info,
                report.summary.files.len(),
                if rules.is_empty() {
                    String::new()
                } else {
                    format!("; rules: {rules}")
                }
            );
        }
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

fn artifact_uri(path: &str) -> String {
    let windows_drive = path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && path.as_bytes().get(1..3) == Some(b":/");
    let mut uri = if windows_drive {
        "file:///".to_owned()
    } else if path.starts_with("//") {
        "file:".to_owned()
    } else if path.starts_with('/') {
        "file://".to_owned()
    } else {
        String::new()
    };
    for (index, byte) in path.bytes().enumerate() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) || windows_drive && index == 1 {
            uri.push(char::from(byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri
}

fn to_sarif(report: &RunReport, report_level: Severity, root: &Path) -> serde_json::Value {
    let workspace = github_workspace();
    let runs = report
        .results
        .iter()
        .map(|tool_result| {
            let results = tool_result
                .diagnostics
                .iter()
                .filter(|diagnostic| report_level.includes(&diagnostic.severity))
                .map(|diagnostic| {
                    let mut result = json!({
                        "level": sarif_level(&diagnostic.severity),
                        "message": { "text": diagnostic.message }
                    });
                    if let Some(rule) = &diagnostic.rule {
                        result["ruleId"] = json!(rule);
                    }
                    if let Some(path) = &diagnostic.path {
                        let mut region = json!({});
                        if let Some(line) = diagnostic.line.filter(|line| *line > 0) {
                            region["startLine"] = json!(line);
                        }
                        if let Some(column) = diagnostic.column.filter(|column| *column > 0) {
                            region["startColumn"] = json!(column);
                        }
                        result["locations"] = json!([{
                            "physicalLocation": {
                                "artifactLocation": {
                                    "uri": artifact_uri(&report_path(root, path, workspace.as_deref()))
                                },
                                "region": region
                            }
                        }]);
                    }
                    result
                })
                .collect::<Vec<_>>();
            let mut run = json!({
                "tool": {
                    "driver": {
                        "name": tool_result.name
                    }
                },
                "invocations": [{
                    "executionSuccessful": (tool_result.executed || tool_result.cached) && !tool_result.output_truncated && (
                        matches!(tool_result.status, Status::Passed) ||
                        tool_result.baseline_safe && matches!(tool_result.failure_kind, Some(FailureKind::Code))
                    ),
                    "commandLine": tool_result.command
                }],
                "results": results
            });
            let mut properties = json!({ "qualityExecuted": tool_result.executed });
            if tool_result.cached {
                properties["qualityCached"] = json!(true);
            }
            if let Some(scope) = &report.scope {
                properties["qualityScope"] = json!(scope);
            }
            run["properties"] = properties;
            run
        })
        .collect::<Vec<_>>();
    json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": runs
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

fn sarif_level(severity: &str) -> &str {
    match severity {
        "error" => "error",
        "warning" => "warning",
        _ => "note",
    }
}

/// The severity mark of a diagnostic: a red cross, a yellow triangle, or a blue dot.
fn severity_mark(severity: &str, term: &crate::term::Terminal) -> String {
    let (style, symbols) = (term.style, term.symbols);
    match severity.to_ascii_lowercase().as_str() {
        "error" => style.red(symbols.cross),
        "warning" => style.yellow(symbols.warning),
        _ => style.accent(symbols.info),
    }
}

/// Above this many visible diagnostics the code is left out, so the report stays a list.
const FRAME_LIMIT: usize = 30;

/// The most bytes of a file read to show the code a diagnostic points at: 1 MiB.
const PREVIEW_LIMIT: usize = 1024 * 1024;

/// The text of a file a diagnostic points at, for its code excerpt, or `None` when there
/// is none to show. Only a regular file is read, and no more than `PREVIEW_LIMIT` of it,
/// so a FIFO or a device such as `/dev/zero` never holds up the report.
fn source_preview(path: &Path) -> Option<String> {
    // Unlike opening it for reading, looking at a FIFO does not wait for a writer.
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut options = OpenOptions::new();
    options.read(true);
    // Should the path turn into a FIFO after the look above, opening it still returns
    // at once; for a regular file the flag changes nothing.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(PREVIEW_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > PREVIEW_LIMIT {
        // Keep whole lines, since the limit can fall inside a character.
        let partial_line = bytes[..PREVIEW_LIMIT]
            .iter()
            .rev()
            .position(|byte| *byte == b'\n')
            .unwrap_or(PREVIEW_LIMIT);
        bytes.truncate(PREVIEW_LIMIT - partial_line);
    }
    String::from_utf8(bytes).ok()
}

/// A tool's visible diagnostics for a person: where and which rule on one line, what is
/// wrong on the next, as pawl prints it, then the line of code while the report is short.
fn print_rich_diagnostics(
    result: &crate::runner::ToolResult,
    report_level: Severity,
    frames: bool,
    sources: &mut BTreeMap<String, Option<String>>,
    root: &Path,
    term: &crate::term::Terminal,
) {
    let (style, symbols) = (term.style, term.symbols);
    let visible: Vec<_> = result
        .diagnostics
        .iter()
        .filter(|diagnostic| report_level.includes(&diagnostic.severity))
        .collect();
    for diagnostic in visible.iter().take(20) {
        let location = match (&diagnostic.path, diagnostic.line, diagnostic.column) {
            (Some(path), Some(line), Some(column)) => format!("{path}:{line}:{column}"),
            (Some(path), Some(line), None) => format!("{path}:{line}"),
            (Some(path), None, None) => path.clone(),
            _ => String::new(),
        };
        let rule = diagnostic
            .rule
            .as_ref()
            .map(|rule| format!("  {}", style.dim(rule)))
            .unwrap_or_default();
        let mark = severity_mark(&diagnostic.severity, term);
        if location.is_empty() {
            println!("    {mark} {}{rule}", diagnostic.message);
        } else {
            println!("    {mark} {}{rule}", style.bold(&location));
            for line in diagnostic.message.lines() {
                println!("      {line}");
            }
        }
        if let (true, Some(path), Some(line)) = (frames, &diagnostic.path, diagnostic.line) {
            let source = sources
                .entry(path.clone())
                .or_insert_with(|| source_preview(&root.join(path)));
            if let Some(source) = source {
                let paint = |text: &str| match diagnostic.severity.as_str() {
                    "error" => style.red(text),
                    "warning" => style.yellow(text),
                    _ => style.accent(text),
                };
                for line in crate::term::code_frame(
                    source,
                    line,
                    diagnostic.column,
                    term.width,
                    style,
                    symbols,
                    paint,
                ) {
                    println!("{line}");
                }
            }
        }
    }
    if visible.len() > 20 {
        println!(
            "    {}",
            style.dim(&format!("and {} more", visible.len() - 20))
        );
    }
}

/// The full report for a person at a terminal: a mark for each tool, each diagnostic
/// with the line of code it points at, then a summary with a pass or fail badge.
fn print_rich_run(report: &RunReport, report_level: Severity, fail_level: Severity, root: &Path) {
    let term = crate::term::terminal();
    let (style, symbols) = (term.style, term.symbols);
    if report.results.is_empty() {
        print_pretty_run(report, report_level, fail_level);
        return;
    }
    if let Some((base, files)) = report.scope.as_ref().and_then(changed_scope) {
        println!(
            "{}",
            style.dim(&format!("Changed files: {files} against {base}"))
        );
    }
    if let Some(scope) = report
        .scope
        .as_ref()
        .filter(|scope| !scope.only.is_empty() || !scope.exclude.is_empty())
    {
        println!(
            "{}",
            style.dim(&format!("Adapters: {}", selection_description(scope)))
        );
    }
    if report.scope.is_some() {
        println!();
    }
    let width = report
        .results
        .iter()
        .map(|result| result.name.as_str())
        .chain(report.skipped.iter().map(|task| task.name.as_str()))
        .chain(report.unchanged.iter().map(|task| task.name.as_str()))
        .map(crate::term::visible_width)
        .max()
        .unwrap_or(0)
        .clamp(8, 24);
    let name = |text: &str| crate::term::pad(&crate::term::truncate(text, width), width);
    let visible_total: usize = report
        .results
        .iter()
        .map(|result| {
            result
                .diagnostics
                .iter()
                .filter(|diagnostic| report_level.includes(&diagnostic.severity))
                .count()
        })
        .sum();
    let frames = visible_total <= FRAME_LIMIT;
    let mut sources: BTreeMap<String, Option<String>> = BTreeMap::new();

    for result in &report.results {
        let seconds = format!("{:.2}s", result.duration_ms as f64 / 1000.0);
        match result.status {
            Status::Passed => {
                println!(
                    "{} {}  {}",
                    style.accent(symbols.tick),
                    name(&result.name),
                    style.dim(if result.cached { "cached" } else { &seconds })
                );
                // A tool can pass with findings, such as warnings within its budget.
                print_rich_diagnostics(result, report_level, frames, &mut sources, root, term);
            }
            Status::Missing => {
                if let Some(guidance) = &result.guidance {
                    println!(
                        "{} {}  {}",
                        style.red(symbols.cross),
                        name(&result.name),
                        style.red("missing")
                    );
                    println!("    {} {guidance}", style.accent(symbols.arrow));
                } else {
                    println!(
                        "{} {}  {}",
                        style.dim(symbols.skip),
                        name(&result.name),
                        style.dim("missing, optional")
                    );
                }
            }
            Status::Failed => {
                let category = match result.failure_kind {
                    Some(FailureKind::Environment) => " (environment)",
                    Some(FailureKind::Toolchain) => " (toolchain)",
                    Some(FailureKind::Code) | None => "",
                };
                if RunReport::result_failed_at(result, fail_level) {
                    println!(
                        "{} {}  {}{}",
                        style.red(symbols.cross),
                        style.bold(&name(&result.name)),
                        style.dim(&seconds),
                        style.yellow(category)
                    );
                } else {
                    // Findings that all fall below the fail level are shown, not counted as a failure.
                    println!(
                        "{} {}  {}{}",
                        style.yellow(symbols.warning),
                        name(&result.name),
                        style.dim(&seconds),
                        style.yellow(category)
                    );
                }
                print_rich_diagnostics(result, report_level, frames, &mut sources, root, term);
                if result.diagnostics.len() == 1 && result.diagnostics[0].path.is_none() {
                    for line in result.output.lines().skip(1).take(8) {
                        println!("    {}", style.dim(line));
                    }
                }
            }
        }
    }
    for skipped in &report.skipped {
        println!(
            "{} {}  {}",
            style.yellow(symbols.skip),
            name(&skipped.name),
            style.yellow(&format!("did not run: {}", skipped.reason))
        );
    }
    for unchanged in &report.unchanged {
        println!(
            "{} {}  {}",
            style.dim(symbols.skip),
            name(&unchanged.name),
            style.dim(&format!("unchanged: {}", unchanged.reason))
        );
    }
    if report.suppressed > 0 {
        println!(
            "{} {}  {}",
            style.dim(symbols.skip),
            name("Baseline"),
            style.dim(&format!("{} existing findings hidden", report.suppressed))
        );
    }

    let Tally {
        passed,
        failed,
        optional,
    } = tally(report, fail_level);
    let badge = |kind: &str| -> String {
        if style.level == 0 {
            return match kind {
                "PASS" => style.accent(symbols.tick),
                _ => style.red(symbols.cross),
            };
        }
        match kind {
            "PASS" => style.accent_badge(" PASS "),
            _ => style.error_badge(" FAIL "),
        }
    };
    println!();
    if !report.skipped.is_empty() {
        println!(
            "{} {}",
            badge("FAIL"),
            style.bold(&format!(
                "{failed} of {} tools found problems, and {} did not run.",
                report.results.len(),
                report.skipped.len()
            ))
        );
    } else if failed == 0 {
        let optional = if optional == 0 {
            String::new()
        } else {
            format!(", {optional} optional ones not installed")
        };
        println!(
            "{} {}",
            badge("PASS"),
            style.bold(&format!("{passed} tools passed{optional}."))
        );
    } else {
        println!(
            "{} {}",
            badge("FAIL"),
            style.bold(&format!(
                "{failed} of {} tools found problems.",
                report.results.len()
            ))
        );
    }
    if report.summary.diagnostics > 0 {
        let mut counts = Vec::new();
        if report.summary.errors > 0 {
            counts.push(style.red(&plural(report.summary.errors, "error")));
        }
        if report.summary.warnings > 0 {
            counts.push(style.yellow(&plural(report.summary.warnings, "warning")));
        }
        if report.summary.info > 0 {
            counts.push(style.accent(&format!("{} info", report.summary.info)));
        }
        println!(
            "  {} in {}",
            counts.join(", "),
            plural(report.summary.files.len(), "file")
        );
    }
    println!("  {}", style.dim(&rich_timing(report)));
}

/// "a", "a and b", "a, b and c".
fn join_and(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [only] => (*only).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

/// The doctor's report for a person: each tool with a mark, then the preset.
fn print_rich_doctor(report: &DoctorReport, term: &crate::term::Terminal) {
    let (style, symbols) = (term.style, term.symbols);
    println!(
        "{} doctor  {}",
        style.accent_badge(" quality "),
        style.dim(env!("CARGO_PKG_VERSION"))
    );
    println!();
    println!("{}  {}", style.dim("Project"), report.root);
    println!("{}  {}", style.dim("Config "), report.config);
    println!();
    println!("{}", style.bold("Tools"));
    let width = report
        .tools
        .iter()
        .map(|entry| crate::term::visible_width(&entry.name))
        .max()
        .unwrap_or(0)
        .clamp(8, 24);
    let name = |text: &str| crate::term::pad(text, width);
    // A tool installed in the project shows by its path in it, such as node_modules/.bin/cspell.
    let root = format!("{}/", report.root.trim_end_matches('/'));
    let command = |text: &str| text.strip_prefix(root.as_str()).unwrap_or(text).to_owned();
    // In a repo pawl manages, Quality leaves the JavaScript engines to pawl on purpose.
    let left_to_pawl = |entry: &crate::runner::DoctorEntry| {
        report.pawl
            && matches!(
                entry.tool.as_str(),
                "biome" | "oxlint" | "eslint" | "prettier"
            )
    };
    let pawl: Vec<&str> = report
        .tools
        .iter()
        .filter(|entry| !entry.enabled && !entry.detected && left_to_pawl(entry))
        .map(|entry| entry.name.as_str())
        .collect();
    let unused: Vec<&str> = report
        .tools
        .iter()
        .filter(|entry| !entry.enabled && !entry.detected && !left_to_pawl(entry))
        .map(|entry| entry.name.as_str())
        .collect();
    for entry in &report.tools {
        if !entry.enabled && !entry.detected {
            continue;
        } else if !entry.enabled {
            println!(
                "  {} {}  {}",
                style.dim(symbols.skip),
                style.dim(&name(&entry.name)),
                style.dim("disabled")
            );
        } else if !entry.check_enabled {
            let reason = if entry.format_or_fix_available {
                "check off; format and fix run"
            } else {
                "check off"
            };
            println!(
                "  {} {}  {}",
                style.dim(symbols.skip),
                name(&entry.name),
                style.dim(reason)
            );
        } else if entry.available {
            println!(
                "  {} {}  {}",
                style.accent(symbols.tick),
                name(&entry.name),
                style.dim(&command(&entry.command))
            );
        } else if entry.required {
            println!(
                "  {} {}  {}",
                style.red(symbols.cross),
                name(&entry.name),
                style.red("missing")
            );
            if let Some(guidance) = &entry.guidance {
                println!("    {} {guidance}", style.accent(symbols.arrow));
            }
        } else {
            println!(
                "  {} {}  {}",
                style.yellow(symbols.warning),
                name(&entry.name),
                style.yellow("missing, optional")
            );
        }
    }
    if !pawl.is_empty() {
        println!(
            "  {} {}  {}",
            style.accent(symbols.info),
            name("pawl"),
            style.dim(&format!("runs {} with its own baseline", join_and(&pawl)))
        );
    }
    if !unused.is_empty() {
        // A long list wraps under its own text, not under the mark.
        let text = format!("Not used here: {}", unused.join(", "));
        for (index, line) in crate::term::wrap(&text, term.width.saturating_sub(4))
            .iter()
            .enumerate()
        {
            let mark = if index == 0 { symbols.skip } else { " " };
            println!("  {} {}", style.dim(mark), style.dim(line));
        }
    }
    if let Some(preset) = &report.preset {
        println!();
        println!("{}", style.bold("Preset"));
        match preset.state.as_str() {
            "current" => println!(
                "  {} {} {}",
                style.accent(symbols.tick),
                preset.profile,
                style.dim(&format!("catalog {}, current", preset.catalog_version))
            ),
            "update-available" => {
                println!(
                    "  {} {} {}",
                    style.yellow(symbols.warning),
                    preset.profile,
                    style.yellow(&format!(
                        "catalog {} → {}, update available",
                        preset.catalog_version, preset.current_catalog_version
                    ))
                );
                for issue in &preset.issues {
                    println!("    {} {issue}", style.yellow(symbols.warning));
                }
                println!(
                    "    {} Run {} to review the changes.",
                    style.accent(symbols.arrow),
                    style.bold("quality preset update --dry-run")
                );
            }
            _ => {
                println!(
                    "  {} {}",
                    style.red(symbols.cross),
                    style.red("incompatible")
                );
                for issue in &preset.issues {
                    println!("    {} {issue}", style.red(symbols.cross));
                }
            }
        }
    }
    println!();
    if report.has_errors() {
        println!(
            "{} {}",
            style.red(symbols.cross),
            style.bold("Some required tools are missing.")
        );
    } else {
        println!(
            "{} {}",
            style.accent(symbols.tick),
            style.bold("Ready to check.")
        );
    }
}

/// One line per diagnostic in the shape compilers print, which problem matchers, Vim's
/// quickfix list and Emacs's compilation mode read, the same shape as pawl's editor
/// format, so one matcher reads both:
///
/// ```text
/// src/main.rs:3:9: warning: unused variable: `value` [clippy::unused_variables]
/// ```
///
/// What has no file starts with `quality:`, so a tool that failed without a finding,
/// or a required tool that is missing, still shows in the output.
fn render_editor_run(
    report: &RunReport,
    report_level: Severity,
    fail_level: Severity,
    rebase: Option<(&Path, &Path)>,
) -> String {
    let mut text = String::new();
    for result in &report.results {
        if matches!(result.status, Status::Missing) {
            if let Some(guidance) = &result.guidance {
                write_editor_missing(&mut text, &result.name, guidance, &result.tool);
            }
            continue;
        }
        let mut diagnostics = result
            .diagnostics
            .iter()
            .filter(|diagnostic| report_level.includes(&diagnostic.severity))
            .peekable();
        if diagnostics.peek().is_none() && RunReport::result_failed_at(result, fail_level) {
            let _ = writeln!(
                text,
                "quality: error: {} failed without a visible diagnostic [{}]",
                editor_field(&result.name),
                editor_field(&result.tool)
            );
        }
        for diagnostic in diagnostics {
            let severity = match diagnostic.severity.to_ascii_lowercase().as_str() {
                "error" => "error",
                "warning" => "warning",
                _ => "info",
            };
            let tag = editor_field(diagnostic.rule.as_deref().unwrap_or(&result.tool));
            let message = one_line(&diagnostic.message);
            let position = || {
                format!(
                    "{}:{}",
                    diagnostic.line.unwrap_or(1).max(1),
                    diagnostic.column.unwrap_or(1).max(1)
                )
            };
            match &diagnostic.path {
                // A line break would split the record, and an escaped path names no file
                // an editor could open, so such a finding is reported as Quality's own.
                Some(path)
                    if has_line_break(path)
                        || diagnostic.rule.as_deref().is_some_and(has_line_break) =>
                {
                    let _ = writeln!(
                        text,
                        "quality: {severity}: {}:{}: {message} [{tag}]",
                        editor_field(&editor_path(path, rebase)),
                        position()
                    );
                }
                Some(path) => {
                    let _ = writeln!(
                        text,
                        "{}:{}: {severity}: {message} [{tag}]",
                        editor_path(path, rebase),
                        position()
                    );
                }
                None => {
                    let _ = writeln!(
                        text,
                        "quality: {severity}: {}: {message} [{tag}]",
                        editor_field(&result.name)
                    );
                }
            }
        }
    }
    for skipped in &report.skipped {
        let _ = writeln!(
            text,
            "quality: error: {} did not run: {} [{}]",
            editor_field(&skipped.name),
            one_line(&skipped.reason),
            editor_field(&skipped.tool)
        );
    }
    text
}

/// The doctor in the editor format: one `quality: error:` record for each required tool
/// that is missing, as a run reports it, and nothing when every required tool is there.
fn render_editor_doctor(report: &DoctorReport) -> String {
    let mut text = String::new();
    for entry in report
        .tools
        .iter()
        .filter(|entry| entry.check_enabled && entry.required && !entry.available)
    {
        let guidance = entry
            .guidance
            .as_deref()
            .unwrap_or("Install or configure this tool.");
        write_editor_missing(&mut text, &entry.name, guidance, &entry.tool);
    }
    text
}

fn write_editor_missing(text: &mut String, name: &str, guidance: &str, tool: &str) {
    let _ = writeln!(
        text,
        "quality: error: {} is not installed. {} [{}]",
        editor_field(name),
        one_line(guidance),
        editor_field(tool)
    );
}

/// Free text on one line: every run of whitespace, line breaks included, becomes a space.
fn one_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The characters that end a line for an editor or a terminal.
const LINE_BREAKS: [char; 7] = [
    '\n', '\r', '\u{0b}', '\u{0c}', '\u{85}', '\u{2028}', '\u{2029}',
];

fn has_line_break(value: &str) -> bool {
    value.contains(LINE_BREAKS)
}

/// A name, path or rule kept to one line, with its line breaks escaped rather than
/// collapsed so the value stays recognizable.
fn editor_field(value: &str) -> Cow<'_, str> {
    if !has_line_break(value) {
        return Cow::Borrowed(value);
    }
    let mut escaped = String::with_capacity(value.len() + 8);
    for character in value.chars() {
        match character {
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            character if LINE_BREAKS.contains(&character) => {
                let _ = write!(escaped, "\\u{{{:04x}}}", u32::from(character));
            }
            character => escaped.push(character),
        }
    }
    Cow::Owned(escaped)
}

fn editor_path<'a>(path: &'a str, rebase: Option<(&Path, &Path)>) -> Cow<'a, str> {
    let Some((root, directory)) = rebase.filter(|_| !Path::new(path).is_absolute()) else {
        return Cow::Borrowed(path);
    };
    let resolved = root.join(path);
    Cow::Owned(
        resolved
            .strip_prefix(directory)
            .unwrap_or(&resolved)
            .to_string_lossy()
            .into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::Diagnostic;
    use crate::runner::ToolResult;

    #[test]
    fn agent_output_keeps_bounded_and_stderr_fallback_messages_visible() {
        for (output, message) in [
            ("x".repeat(1200), format!("{}…", "x".repeat(1000))),
            (
                format!("{}\ncheck failed", "stdout banner\n".repeat(12)),
                "check failed".to_owned(),
            ),
        ] {
            let mut result = tool_result(true);
            result.status = Status::Failed;
            result.failure_kind = Some(FailureKind::Code);
            result.baseline_safe = false;
            result.output = output;
            result.diagnostics = vec![Diagnostic {
                tool: "example".to_owned(),
                path: None,
                line: None,
                column: None,
                severity: "error".to_owned(),
                message: message.clone(),
                rule: None,
            }];
            assert!(agent_has_synthesized_failure(&result));
            let report = RunReport::new(
                vec![result],
                None,
                crate::runner::ExecutionSettings::default(),
            );
            let text = render_agent_run(&report, Operation::Check, Severity::Info, Severity::Info);
            assert!(text.contains("## Unstructured failure output"), "{text}");
            if message == "check failed" {
                assert!(text.contains("check failed"), "{text}");
            }
        }
    }

    #[test]
    fn report_paths_rebase_nested_projects_and_encode_uri_bytes() {
        assert_eq!(artifact_uri("sample:part.ts"), "sample%3Apart.ts");
        assert_eq!(artifact_uri("/tmp/a b.ts"), "file:///tmp/a%20b.ts");
        assert_eq!(artifact_uri("C:/work/a.ts"), "file:///C:/work/a.ts");
        assert_eq!(
            artifact_uri("//server/share/a.ts"),
            "file://server/share/a.ts"
        );
        let workspace = std::env::temp_dir().join("quality-workspace");
        let root = workspace.join("packages/app");
        assert_eq!(
            report_path(&root, "src/file.ts", Some(&workspace)),
            "packages/app/src/file.ts"
        );
        assert_eq!(report_path(&root, "src/file.ts", None), "src/file.ts");
        assert_eq!(
            artifact_uri("src/café #1%.ts"),
            "src/caf%C3%A9%20%231%25.ts"
        );
    }

    #[test]
    fn sarif_distinguishes_complete_findings_from_execution_failure() {
        for (kind, safe, truncated, expected) in [
            (FailureKind::Code, true, false, true),
            (FailureKind::Code, false, false, false),
            (FailureKind::Code, true, true, false),
            (FailureKind::Environment, false, false, false),
        ] {
            let mut result = tool_result(true);
            result.status = Status::Failed;
            result.failure_kind = Some(kind);
            result.baseline_safe = safe;
            result.output_truncated = truncated;
            let report = RunReport::new(
                vec![result],
                None,
                crate::runner::ExecutionSettings::default(),
            );
            let sarif = to_sarif(&report, Severity::Info, Path::new("."));
            assert_eq!(
                sarif["runs"][0]["invocations"][0]["executionSuccessful"],
                expected
            );
        }
    }

    #[test]
    fn agent_text_removes_terminal_control_characters() {
        assert_eq!(
            normalized_agent_text("before\u{1b}[2J after", 500),
            "before [2J after"
        );
        assert_eq!(
            agent_path_code("before\u{1b}[2J after", 500),
            "before\\u{001b}[2J after"
        );
        assert_eq!(
            normalized_agent_text("left\u{202e}right", 500),
            "left right"
        );
        assert_eq!(
            agent_path_code("left\u{202e}right", 500),
            "left\\u{202e}right"
        );
    }

    #[test]
    fn agent_findings_keep_pathless_diagnostics_separate_from_a_general_file() {
        let report = RunReport::new(
            vec![ToolResult {
                tool: "example".to_owned(),
                name: "Example".to_owned(),
                status: Status::Failed,
                executed: true,
                failure_kind: Some(FailureKind::Code),
                duration_ms: 1,
                command: "example".to_owned(),
                diagnostics: vec![
                    Diagnostic {
                        tool: "example".to_owned(),
                        path: None,
                        line: None,
                        column: None,
                        severity: "warning".to_owned(),
                        message: "Global finding".to_owned(),
                        rule: Some("global".to_owned()),
                    },
                    Diagnostic {
                        tool: "example".to_owned(),
                        path: Some("General".to_owned()),
                        line: Some(1),
                        column: Some(1),
                        severity: "warning".to_owned(),
                        message: "File finding".to_owned(),
                        rule: Some("file".to_owned()),
                    },
                ],
                output: String::new(),
                output_truncated: false,
                guidance: None,
                cached: false,
                owns_baseline: false,
                baseline_safe: true,
            }],
            None,
            crate::runner::ExecutionSettings::default(),
        );

        let output = render_agent_run(&report, Operation::Check, Severity::Info, Severity::Info);

        assert!(output.contains("### General findings"));
        assert!(output.contains("### `General`"));
    }

    fn tool_result(executed: bool) -> crate::runner::ToolResult {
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
    fn editor_output_prints_compiler_lines_and_keeps_failures_without_a_file_visible() {
        let diagnostic =
            |path: Option<&str>, severity: &str, message: &str, rule: Option<&str>| Diagnostic {
                tool: "example".to_owned(),
                path: path.map(str::to_owned),
                line: path.map(|_| 3),
                column: path.map(|_| 7),
                severity: severity.to_owned(),
                message: message.to_owned(),
                rule: rule.map(str::to_owned),
            };
        let mut failed = tool_result(true);
        failed.status = Status::Failed;
        failed.diagnostics = vec![
            diagnostic(
                Some("src/a.rs"),
                "warning",
                "unused\n  variable",
                Some("clippy::unused"),
            ),
            diagnostic(Some("src/b.rs"), "info", "a note", None),
            diagnostic(None, "error", "crashed", None),
        ];
        let report = RunReport::new(
            vec![failed, tool_result(false)],
            None,
            crate::runner::ExecutionSettings::default(),
        );
        assert_eq!(
            render_editor_run(&report, Severity::Info, Severity::Warning, None),
            "src/a.rs:3:7: warning: unused variable [clippy::unused]\n\
             src/b.rs:3:7: info: a note [example]\n\
             quality: error: Example: crashed [example]\n\
             quality: error: Example is not installed. install example [example]\n"
        );
        assert_eq!(
            render_editor_run(&report, Severity::Warning, Severity::Warning, None)
                .lines()
                .count(),
            3,
            "the report level leaves the info out"
        );
    }

    #[test]
    fn editor_output_reports_silent_task_failures() {
        let mut failed = tool_result(true);
        failed.status = Status::Failed;
        failed.diagnostics.clear();
        let report = RunReport::new(
            vec![failed],
            None,
            crate::runner::ExecutionSettings::default(),
        );
        assert_eq!(
            render_editor_run(&report, Severity::Error, Severity::Error, None),
            "quality: error: Example failed without a visible diagnostic [example]\n"
        );
    }

    #[test]
    fn editor_output_reports_failures_hidden_by_the_report_level() {
        let mut failed = tool_result(true);
        failed.status = Status::Failed;
        failed.diagnostics.push(Diagnostic {
            tool: "example".to_owned(),
            path: Some("src/example.ts".to_owned()),
            line: Some(1),
            column: Some(1),
            severity: "warning".to_owned(),
            message: "hidden warning".to_owned(),
            rule: None,
        });
        let report = RunReport::new(
            vec![failed],
            None,
            crate::runner::ExecutionSettings::default(),
        );
        assert_eq!(
            render_editor_run(&report, Severity::Error, Severity::Warning, None),
            "quality: error: Example failed without a visible diagnostic [example]\n"
        );
        assert!(render_editor_run(&report, Severity::Error, Severity::Error, None).is_empty());
    }

    #[test]
    fn editor_output_keeps_each_record_on_one_line() {
        let diagnostic =
            |path: Option<&str>, severity: &str, message: &str, rule: Option<&str>| Diagnostic {
                tool: "example".to_owned(),
                path: path.map(str::to_owned),
                line: Some(3),
                column: Some(7),
                severity: severity.to_owned(),
                message: message.to_owned(),
                rule: rule.map(str::to_owned),
            };
        let mut failed = tool_result(true);
        failed.status = Status::Failed;
        failed.name = "Odd\ntask".to_owned();
        failed.diagnostics = vec![
            diagnostic(
                Some("src/a\nb.ts"),
                "warning",
                "split\nmessage",
                Some("rule"),
            ),
            diagnostic(Some("src/c.ts"), "error", "odd rule", Some("odd\r\nrule")),
            diagnostic(Some("src/d\u{2028}e.ts"), "error", "separator", None),
            diagnostic(Some("src/plain.ts"), "info", "kept as a file record", None),
            diagnostic(None, "error", "general", None),
        ];
        let mut report = RunReport::new(
            vec![failed],
            None,
            crate::runner::ExecutionSettings::default(),
        );
        report.skipped.push(crate::runner::SkippedTask {
            tool: "after\ntask".to_owned(),
            name: "After\rtask".to_owned(),
            reason: "dependency\n`odd` did not pass".to_owned(),
        });
        let text = render_editor_run(&report, Severity::Info, Severity::Info, None);
        assert_eq!(
            text,
            "quality: warning: src/a\\nb.ts:3:7: split message [rule]\n\
             quality: error: src/c.ts:3:7: odd rule [odd\\r\\nrule]\n\
             quality: error: src/d\\u{2028}e.ts:3:7: separator [example]\n\
             src/plain.ts:3:7: info: kept as a file record [example]\n\
             quality: error: Odd\\ntask: general [example]\n\
             quality: error: After\\rtask did not run: dependency `odd` did not pass [after\\ntask]\n"
        );
    }

    #[test]
    fn editor_doctor_prints_a_record_for_each_missing_required_tool() {
        let entry = |tool: &str, available: bool, required: bool, guidance: Option<&str>| {
            crate::runner::DoctorEntry {
                tool: tool.to_owned(),
                name: tool.to_uppercase(),
                detected: true,
                enabled: true,
                check_enabled: true,
                format_or_fix_available: false,
                available,
                required,
                command: tool.to_owned(),
                working_directory: "/project".to_owned(),
                guidance: guidance.map(str::to_owned),
            }
        };
        let mut unchecked = entry("ktlint", false, true, None);
        unchecked.check_enabled = false;
        let mut report = DoctorReport {
            schema_version: 1,
            root: "/project".to_owned(),
            config: "quality.yml".to_owned(),
            tools: vec![
                entry("eslint", true, true, None),
                entry(
                    "swiftlint",
                    false,
                    true,
                    Some("Install SwiftLint\n  with Homebrew."),
                ),
                entry("typos", false, false, Some("Optional.")),
                entry("knip", false, true, None),
                unchecked,
            ],
            preset: None,
            pawl: false,
        };
        assert_eq!(
            render_editor_doctor(&report),
            "quality: error: SWIFTLINT is not installed. Install SwiftLint with Homebrew. [swiftlint]\n\
             quality: error: KNIP is not installed. Install or configure this tool. [knip]\n"
        );
        report
            .tools
            .retain(|entry| entry.available || !entry.required);
        assert!(!report.has_errors());
        assert_eq!(
            render_editor_doctor(&report),
            "",
            "a ready doctor is silent"
        );
    }

    #[cfg(unix)]
    #[test]
    fn source_previews_skip_named_pipes_and_devices_without_waiting() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let fifo = directory.path().join("pipe.ts");
        // cspell:ignore mkfifo
        let created = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo runs");
        assert!(created.success());
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send((
                source_preview(&fifo),
                source_preview(Path::new("/dev/zero")),
            ));
        });
        let previews = receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("previews return without a writer or an end of file");
        assert_eq!(previews, (None, None));
    }

    #[test]
    fn source_previews_keep_whole_lines_up_to_the_limit() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("large.ts");
        // Twelve bytes a line, with wide characters, so the limit falls inside one.
        let line = "漢字 = 1;\n";
        assert_eq!(line.len(), 12);
        let text = line.repeat(PREVIEW_LIMIT / 12 + 10);
        fs::write(&path, &text).expect("write the large file");
        let preview = source_preview(&path).expect("a large text file still previews");
        assert!(preview.len() <= PREVIEW_LIMIT);
        assert!(preview.len() > PREVIEW_LIMIT - 12);
        assert!(preview.ends_with('\n'));
        assert!(text.starts_with(&preview));

        let small = directory.path().join("small.ts");
        fs::write(&small, "let a = 1;\n").expect("write the small file");
        assert_eq!(source_preview(&small).as_deref(), Some("let a = 1;\n"));
        assert_eq!(source_preview(&directory.path().join("missing.ts")), None);
        assert_eq!(source_preview(directory.path()), None);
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

    #[test]
    fn sarif_marks_each_run_with_whether_it_executed() {
        let executed_report = RunReport::new(
            vec![tool_result(true)],
            None,
            crate::runner::ExecutionSettings::default(),
        );
        let missing_report = RunReport::new(
            vec![tool_result(false)],
            None,
            crate::runner::ExecutionSettings::default(),
        );

        let executed_sarif = to_sarif(&executed_report, Severity::Info, Path::new("."));
        let missing_sarif = to_sarif(&missing_report, Severity::Info, Path::new("."));

        assert_eq!(
            executed_sarif["runs"][0]["properties"]["qualityExecuted"],
            json!(true)
        );
        assert_eq!(
            missing_sarif["runs"][0]["properties"]["qualityExecuted"],
            json!(false)
        );

        // A cache hit started no process, but its replayed pass succeeded.
        let mut cached = tool_result(false);
        cached.status = Status::Passed;
        cached.cached = true;
        cached.guidance = None;
        let cached_report = RunReport::new(
            vec![cached],
            None,
            crate::runner::ExecutionSettings::default(),
        );
        let cached_sarif = to_sarif(&cached_report, Severity::Info, Path::new("."));
        let run = &cached_sarif["runs"][0];
        assert_eq!(run["properties"]["qualityExecuted"], json!(false));
        assert_eq!(run["properties"]["qualityCached"], json!(true));
        assert_eq!(run["invocations"][0]["executionSuccessful"], json!(true));
        assert!(executed_sarif["runs"][0]["properties"]["qualityCached"].is_null());
    }

    #[test]
    fn sarif_properties_still_carry_the_scope_alongside_the_execution_marker() {
        let scope = crate::runner::RunScope {
            mode: Some("changed"),
            base: Some("origin/main".to_owned()),
            rerun_base: None,
            files: Some(3),
            only: vec!["eslint".to_owned()],
            exclude: Vec::new(),
        };
        let report = RunReport::new(
            vec![tool_result(true)],
            Some(scope),
            crate::runner::ExecutionSettings::default(),
        );

        let sarif = to_sarif(&report, Severity::Info, Path::new("."));

        assert_eq!(
            sarif["runs"][0]["properties"]["qualityExecuted"],
            json!(true)
        );
        assert_eq!(
            sarif["runs"][0]["properties"]["qualityScope"]["only"],
            json!(["eslint"])
        );
    }
}
