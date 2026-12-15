//! Pawl's version 1 CI report. The process status and the document form one result.
use std::num::NonZeroU64;
use std::path::Path;

use serde::{Deserialize, Deserializer};

use super::{
    Diagnostic, DiagnosticParser, ParsedOutput, StreamCapture, ToolOutput, normalize_path,
    unparsed_failure_message, unreadable_output_diagnostic,
};

// Optional fields may be omitted. An explicit null is a malformed value.
fn present<'de, D, T>(decoder: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(decoder).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    report_version: u32,
    findings: Vec<Finding>,
    baselined: u64,
    setup: Vec<Setup>,
    engines: Vec<String>,
    #[serde(rename = "commands")]
    _commands: Vec<String>,
    has_baseline: bool,
    can_shrink_baseline: bool,
    nothing_to_check: bool,
    #[serde(default, deserialize_with = "present")]
    max_warnings: Option<u64>,
    #[serde(rename = "testsUncounted", default, deserialize_with = "present")]
    _tests_uncounted: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Finding {
    file: String,
    line: NonZeroU64,
    column: NonZeroU64,
    severity: Severity,
    engine: String,
    engine_rule: String,
    rule: String,
    message: String,
    #[serde(rename = "fixable")]
    _fixable: bool,
    #[serde(default, deserialize_with = "present")]
    over_baseline: Option<Allowance>,
}

#[derive(Deserialize)]
struct Allowance {
    allowed: u64,
    found: u64,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Severity {
    Error,
    Warn,
}

#[derive(Deserialize)]
struct Setup {
    code: String,
    message: String,
    #[serde(default, deserialize_with = "present")]
    fix: Option<String>,
}

impl Finding {
    fn is_baseline_growth(&self) -> bool {
        self.engine == "pawl" && self.engine_rule == "no-baseline-growth"
    }
}

/// Pawl names each engine with a short identifier. Any well-formed name is
/// accepted, so a newer Pawl that adds an engine keeps its reports readable.
fn engine_name(engine: &str) -> bool {
    !engine.is_empty()
        && engine.len() <= 64
        && engine
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

impl Report {
    fn valid(&self) -> bool {
        self.report_version == 1
            && self.engines.iter().all(|engine| engine_name(engine))
            && (self.has_baseline || (self.baselined == 0 && !self.can_shrink_baseline))
            // `nothingToCheck` describes the file scope. Pawl 1 checks baseline
            // growth apart from that scope, so a change to the baseline alone
            // can report that finding with no files to check.
            && (!self.nothing_to_check
                || (self.baselined == 0 && self.findings.iter().all(Finding::is_baseline_growth)))
            && self.findings.iter().all(|finding| {
                engine_name(&finding.engine)
                    && finding
                        .over_baseline
                        .as_ref()
                        .is_none_or(|count| self.has_baseline && count.found > count.allowed)
            })
    }

    fn ci_exit_code(&self, warning_count: u64) -> i32 {
        if !self.setup.is_empty() {
            return 2;
        }
        i32::from(
            warning_count < self.findings.len() as u64
                || self.max_warnings.is_some_and(|limit| warning_count > limit),
        )
    }
}

pub(super) fn parse(
    tool: &str,
    root: &Path,
    working_directory: &Path,
    output: &ToolOutput<'_>,
    exit_code: Option<i32>,
) -> ParsedOutput {
    let report = if output.stdout_capture == StreamCapture::Complete {
        serde_json::from_str::<Report>(output.stdout)
            .ok()
            .filter(Report::valid)
            .and_then(|report| {
                let warning_count = report
                    .findings
                    .iter()
                    .filter(|finding| finding.severity == Severity::Warn)
                    .count() as u64;
                (Some(report.ci_exit_code(warning_count)) == exit_code)
                    .then_some((report, warning_count))
            })
    } else {
        None
    };
    let Some((report, warning_count)) = report else {
        let mut diagnostic =
            unreadable_output_diagnostic(tool, DiagnosticParser::PawlJson, output.stdout_capture);
        if output.stdout_capture == StreamCapture::Complete {
            diagnostic.message = "Expected a complete Pawl report version 1 matching the process exit code. Run pawl check --ci --format json.".into();
            if !output.stderr.trim().is_empty() {
                diagnostic.message.push(' ');
                diagnostic
                    .message
                    .push_str(&unparsed_failure_message(output.stderr));
            }
        }
        return ParsedOutput {
            diagnostics: vec![diagnostic],
            fully_parsed: false,
            unreadable: true,
        };
    };
    let mut diagnostics: Vec<_> = report
        .findings
        .into_iter()
        .map(|finding| Diagnostic {
            tool: tool.into(),
            path: Some(normalize_path(root, working_directory, &finding.file)),
            line: Some(finding.line.get()),
            column: Some(finding.column.get()),
            severity: match finding.severity {
                Severity::Error => "error",
                Severity::Warn => "warning",
            }
            .into(),
            rule: Some(finding.rule),
            message: format!(
                "{} ({}/{})",
                finding.message, finding.engine, finding.engine_rule
            ),
        })
        .collect();
    let fully_parsed = report.setup.is_empty();
    if let Some(limit) = report.max_warnings.filter(|limit| warning_count > *limit) {
        diagnostics.push(Diagnostic {
            tool: tool.into(),
            path: None,
            line: None,
            column: None,
            severity: "error".into(),
            rule: Some("pawl/max-warnings".into()),
            message: format!("Pawl exceeded its warning limit of {limit} (found {warning_count})."),
        });
    }
    diagnostics.extend(report.setup.into_iter().map(|issue| Diagnostic {
        tool: tool.into(),
        path: None,
        line: None,
        column: None,
        severity: "error".into(),
        rule: Some(issue.code),
        message: match issue.fix {
            Some(fix) => format!("{} {fix}", issue.message),
            None => issue.message,
        },
    }));
    ParsedOutput {
        diagnostics,
        fully_parsed,
        unreadable: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_report(stdout: &str, exit_code: i32) -> ParsedOutput {
        parse(
            "pawl",
            Path::new("/project"),
            Path::new("/project"),
            &ToolOutput {
                stdout,
                stdout_capture: StreamCapture::Complete,
                stderr: "",
                combined: stdout,
            },
            Some(exit_code),
        )
    }

    fn report(engine: &str) -> String {
        serde_json::json!({
            "reportVersion": 1, "baselined": 0, "setup": [], "engines": [engine],
            "commands": [], "hasBaseline": false, "canShrinkBaseline": false,
            "nothingToCheck": false, "findings": [{
                "file": "a.css", "line": 1, "column": 1, "engine": engine,
                "engineRule": "color-no-invalid-hex", "rule": "invalid-color",
                "severity": "error", "fixable": false, "message": "Invalid color."
            }]
        })
        .to_string()
    }

    #[test]
    fn reports_from_engines_added_after_this_release_stay_readable() {
        let parsed = parse_report(&report("stylelint"), 1);
        assert!(!parsed.unreadable);
        assert_eq!(parsed.diagnostics.len(), 1);
        assert_eq!(
            parsed.diagnostics[0].message,
            "Invalid color. (stylelint/color-no-invalid-hex)"
        );

        for malformed in ["", "style lint", "lint\nnext"] {
            assert!(
                parse_report(&report(malformed), 1).unreadable,
                "{malformed:?}"
            );
        }
    }

    #[test]
    fn baseline_growth_stays_readable_when_no_files_are_in_scope() {
        let growth = |engine: &str, engine_rule: &str| {
            serde_json::json!({
                "reportVersion": 1, "baselined": 0, "setup": [], "engines": ["pawl"],
                "commands": [], "hasBaseline": true, "canShrinkBaseline": false,
                "nothingToCheck": true, "findings": [{
                    "file": ".pawl/baseline.json", "line": 1, "column": 1,
                    "engine": engine, "engineRule": engine_rule,
                    "rule": format!("{engine}/{engine_rule}"), "severity": "error",
                    "fixable": false,
                    "message": "The baseline allows more than it does on origin/main."
                }]
            })
            .to_string()
        };
        let parsed = parse_report(&growth("pawl", "no-baseline-growth"), 1);
        assert!(!parsed.unreadable);
        assert_eq!(parsed.diagnostics.len(), 1);
        assert!(
            parsed.diagnostics[0]
                .message
                .starts_with("The baseline allows more")
        );
        // Any other finding contradicts an empty file scope.
        assert!(parse_report(&growth("eslint", "no-debugger"), 1).unreadable);
        // The exit status must still agree with the report.
        assert!(parse_report(&growth("pawl", "no-baseline-growth"), 0).unreadable);
    }
}
