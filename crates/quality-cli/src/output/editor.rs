//! One `path:line:column` record per line, for editor problem matchers.

use std::borrow::Cow;
use std::fmt::Write;
use std::path::Path;

use crate::cli::Severity;
use crate::runner::{DoctorReport, RunReport, Status};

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
pub(super) fn render_editor_run(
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
/// that is missing, as a run reports it, then one for each deployment policy finding, and
/// nothing when the doctor is ready.
pub(super) fn render_editor_doctor(report: &DoctorReport) -> String {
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
    for finding in &report.deployment_findings {
        let _ = writeln!(
            text,
            "quality: error: Deployment policy: {} [{}]",
            one_line(finding),
            crate::runner::DEPLOY_AUDIT_TOOL
        );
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
    use crate::output::tests::tool_result;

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
            environment: Vec::new(),
            schema_version: crate::runner::OK_REPORT_SCHEMA_VERSION,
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
            inactive_hooks: Vec::new(),
            config_improvements: Vec::new(),
            deployment_findings: vec!["Production deploys\nskip the audit.".to_owned()],
        };
        assert_eq!(
            render_editor_doctor(&report),
            "quality: error: SWIFTLINT is not installed. Install SwiftLint with Homebrew. [swiftlint]\n\
             quality: error: KNIP is not installed. Install or configure this tool. [knip]\n\
             quality: error: Deployment policy: Production deploys skip the audit. [deploy-audit]\n"
        );
        report
            .tools
            .retain(|entry| entry.available || !entry.required);
        assert!(report.has_errors(), "deployment findings block the doctor");
        report.deployment_findings.clear();
        assert!(!report.has_errors());
        assert_eq!(
            render_editor_doctor(&report),
            "",
            "a ready doctor is silent"
        );
    }
}
