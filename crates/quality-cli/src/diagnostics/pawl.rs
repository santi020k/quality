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

fn active_engine(engine: &str) -> bool {
    matches!(
        engine,
        "biome"
            | "oxlint"
            | "eslint"
            | "clippy"
            | "rustc"
            | "rustfmt"
            | "swiftlint"
            | "swiftformat"
            | "swift-format"
            | "ktlint"
    )
}

impl Report {
    fn valid(&self) -> bool {
        self.report_version == 1
            && self.engines.iter().all(|engine| active_engine(engine))
            && (self.has_baseline || (self.baselined == 0 && !self.can_shrink_baseline))
            && (!self.nothing_to_check || (self.findings.is_empty() && self.baselined == 0))
            && self.findings.iter().all(|finding| {
                (active_engine(&finding.engine)
                    || matches!(finding.engine.as_str(), "pawl" | "prettier"))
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
