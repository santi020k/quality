//! The reports that people read, in a terminal and in plain logs.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::Path;

use super::{Tally, changed_scope, run_seconds, selection_description, tally, timing_summary};
use crate::cli::Severity;
use crate::runner::{DoctorReport, FailureKind, RunReport, Status};

/// The last line of the full view: the wall time next to the summed task time, as the
/// plain report gives it.
pub(super) fn rich_timing(report: &RunReport) -> String {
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

pub(super) fn print_pretty_run(report: &RunReport, report_level: Severity, fail_level: Severity) {
    if report.results.is_empty() {
        if let Some((base, files)) = report.scope.as_ref().and_then(changed_scope) {
            println!(
                "No relevant changed files found against {} ({} inspected).",
                base,
                plural(files, "changed file")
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
    // Logs keep whole names; the column grows to fit them, up to a point.
    let width = report
        .results
        .iter()
        .map(|result| crate::term::visible_width(&result.name))
        .max()
        .unwrap_or(0)
        .clamp(14, 40);
    for result in in_name_order(report) {
        let seconds = result.duration_ms as f64 / 1000.0;
        match result.status {
            Status::Passed => {
                if result.cached {
                    println!("  ✓ {:<width$} cached", result.name);
                } else {
                    println!("  ✓ {:<width$} {:.2}s", result.name, seconds);
                }
                // A tool can pass with findings, such as warnings within its budget.
                print_plain_diagnostics(result, report_level);
            }
            Status::Missing => {
                if result.guidance.is_some() {
                    println!("  ✗ {:<width$} missing", result.name);
                } else {
                    println!("  – {:<width$} missing (optional)", result.name);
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
                println!("  {mark} {:<width$} {:.2}s{category}", result.name, seconds);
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
            "  – {:<width$} {} hidden",
            "Baseline",
            plural(report.suppressed, "existing finding")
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
            "Quality checks are incomplete: {} found problems and {} did not run.",
            tools_of(failed, report.results.len()),
            report.skipped.len()
        );
    } else if failed == 0 {
        if optional == 0 {
            println!("Quality checks passed ({}).", plural(passed, "tool"))
        } else {
            println!(
                "Quality checks passed ({}, {optional} optional unavailable).",
                plural(passed, "tool")
            )
        }
    } else {
        println!(
            "Quality checks found problems ({}).",
            tools_of(failed, report.results.len())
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
                "Diagnostics: {}, {}, {} info across {}{}",
                plural(report.summary.errors, "error"),
                plural(report.summary.warnings, "warning"),
                report.summary.info,
                plural(report.summary.files.len(), "file"),
                if rules.is_empty() {
                    String::new()
                } else {
                    format!("; rules: {rules}")
                }
            );
        }
        if let Some(hidden) = hidden_note(report, report_level) {
            println!("{hidden}.");
        }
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
pub(super) fn print_rich_run(
    report: &RunReport,
    report_level: Severity,
    fail_level: Severity,
    root: &Path,
) {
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
        .clamp(8, crate::term::NAME_WIDTH);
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

    for result in in_name_order(report) {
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
            style.dim(&format!(
                "{} hidden",
                plural(report.suppressed, "existing finding")
            ))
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
                "{} found problems, and {} did not run.",
                tools_of(failed, report.results.len()),
                report.skipped.len()
            ))
        );
    } else if failed == 0 {
        let optional = if optional == 0 {
            String::new()
        } else {
            format!(", {} not installed", plural(optional, "optional one"))
        };
        println!(
            "{} {}",
            badge("PASS"),
            style.bold(&format!("{} passed{optional}.", plural(passed, "tool")))
        );
    } else {
        println!(
            "{} {}",
            badge("FAIL"),
            style.bold(&format!(
                "{} found problems.",
                tools_of(failed, report.results.len())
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
        if let Some(hidden) = hidden_note(report, report_level) {
            println!("  {}", style.dim(&hidden));
        }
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

use crate::term::plural;

/// The results as a person scans them: by the name shown, not by the adapter ID.
fn in_name_order(report: &RunReport) -> Vec<&crate::runner::ToolResult> {
    let mut results: Vec<_> = report.results.iter().collect();
    results.sort_by_cached_key(|result| (result.name.to_lowercase(), result.tool.clone()));
    results
}

/// What `--report-level` leaves out of the list, so a failure is never left unexplained:
/// "1 warning hidden by --report-level error".
fn hidden_note(report: &RunReport, report_level: Severity) -> Option<String> {
    let mut hidden: BTreeMap<&str, usize> = BTreeMap::new();
    for diagnostic in report.results.iter().flat_map(|result| &result.diagnostics) {
        if !report_level.includes(&diagnostic.severity) {
            *hidden.entry(diagnostic.severity.as_str()).or_default() += 1;
        }
    }
    if hidden.is_empty() {
        return None;
    }
    let counts: Vec<String> = ["error", "warning", "info"]
        .iter()
        .filter_map(|severity| {
            hidden.get(severity).map(|count| {
                if *severity == "info" {
                    format!("{count} info")
                } else {
                    plural(*count, severity)
                }
            })
        })
        .collect();
    let level = match report_level {
        Severity::Info => "info",
        Severity::Warning => "warning",
        Severity::Error => "error",
    };
    Some(format!(
        "{} hidden by --report-level {level}",
        counts.join(", ")
    ))
}

/// "2 of 3 tools", or "1 tool" when there is only the one.
fn tools_of(count: usize, total: usize) -> String {
    if total == 1 && count == 1 {
        "1 tool".to_owned()
    } else {
        format!("{count} of {}", plural(total, "tool"))
    }
}

/// The doctor's report for a person: each tool with a mark, then the preset.
pub(super) fn print_rich_doctor(report: &DoctorReport, term: &crate::term::Terminal) {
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
        .clamp(8, crate::term::NAME_WIDTH);
    let name = |text: &str| crate::term::pad(&crate::term::truncate(text, width), width);
    // A tool installed in the project shows by its path in it, such as node_modules/.bin/cspell.
    let root = format!("{}/", report.root.trim_end_matches('/'));
    let command = |text: &str| text.strip_prefix(root.as_str()).unwrap_or(text).to_owned();
    // In a repo pawl manages, Quality leaves the JavaScript engines to pawl on purpose.
    let left_to_pawl = |entry: &crate::runner::DoctorEntry| report.left_to_pawl(entry);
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
    if let Some(notice) = report.hooks_notice() {
        println!();
        println!("{}", style.bold("Hooks"));
        println!(
            "  {} {}",
            style.yellow(symbols.warning),
            style.yellow(&notice)
        );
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
    if !report.deployment_findings.is_empty() {
        println!();
        println!("{}", style.bold("Deployment policy"));
        for finding in &report.deployment_findings {
            println!(
                "  {} {}",
                style.red(symbols.cross),
                super::terminal_line(finding)
            );
        }
    }
    println!();
    if report.missing_required() > 0 {
        println!(
            "{} {}",
            style.red(symbols.cross),
            style.bold("Some required tools are missing.")
        );
    }
    if !report.deployment_findings.is_empty() {
        println!(
            "{} {}",
            style.red(symbols.cross),
            style.bold(&format!(
                "Fix the deployment findings and run {} again.",
                crate::runner::DEPLOY_AUDIT_COMMAND
            ))
        );
    }
    if !report.has_errors() {
        println!(
            "{} {}",
            style.accent(symbols.tick),
            style.bold("Ready to check.")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
