//! Release readiness: the engine behind `quality release doctor`, `quality ci parity` and
//! `quality ci diagnose`.
//!
//! The engine is deterministic and read-only. It never runs a command and never reads the network,
//! Git or the clock: the caller passes the revision, the current time, the local tool versions and
//! the CI evidence. Rerun commands are argv arrays that are only displayed; nothing here passes them,
//! or any value from evidence, to a shell.
//!
mod checks;
mod diagnose;
mod evidence;
mod generate;
mod policy;
mod text;
mod timing;

use serde::Serialize;

pub(crate) use checks::{DoctorInput, LocalSnapshot, ci_parity, release_doctor};
pub(crate) use diagnose::{Diagnosis, ci_diagnose};
pub(crate) use evidence::{Evidence, EvidenceJob, EvidenceSource, JobStatus, parse_timestamp};
pub(crate) use generate::{
    Generated, GenerationNote, generate as generate_policy, policy_document, runs_on_pull_request,
    workflow_path,
};
pub(crate) use policy::{Policy, PolicyJob, VersionMatch};
pub(crate) use timing::Timing;

const REPORT_SCHEMA_VERSION: u32 = 1;

/// The command that produced a report.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReportCommand {
    ReleaseDoctor,
    CiParity,
    CiDiagnose,
}

impl ReportCommand {
    fn title(self) -> &'static str {
        match self {
            Self::ReleaseDoctor => "quality release doctor",
            Self::CiParity => "quality ci parity",
            Self::CiDiagnose => "quality ci diagnose",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Severity {
    Error,
    Warning,
    Note,
}

impl Severity {
    fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Note => "note",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum FindingCode {
    EvidenceMissing,
    EvidenceInvalid,
    EvidenceStale,
    EvidenceFromFuture,
    RevisionMismatch,
    WorkflowMismatch,
    JobMissing,
    JobIncomplete,
    JobSkipped,
    JobFailed,
    JobBlocked,
    HostedOnlyFailed,
    HostedOnly,
    OptionalJobFailed,
    ToolMissingLocal,
    ToolMissingCi,
    ToolMismatch,
    EnvironmentMissingLocal,
    EnvironmentMissingCi,
    EnvironmentMismatch,
}

impl FindingCode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::EvidenceMissing => "evidence-missing",
            Self::EvidenceInvalid => "evidence-invalid",
            Self::EvidenceStale => "evidence-stale",
            Self::EvidenceFromFuture => "evidence-from-future",
            Self::RevisionMismatch => "revision-mismatch",
            Self::WorkflowMismatch => "workflow-mismatch",
            Self::JobMissing => "job-missing",
            Self::JobIncomplete => "job-incomplete",
            Self::JobSkipped => "job-skipped",
            Self::JobFailed => "job-failed",
            Self::JobBlocked => "job-blocked",
            Self::HostedOnlyFailed => "hosted-only-failed",
            Self::HostedOnly => "hosted-only",
            Self::OptionalJobFailed => "optional-job-failed",
            Self::ToolMissingLocal => "tool-missing-local",
            Self::ToolMissingCi => "tool-missing-ci",
            Self::ToolMismatch => "tool-mismatch",
            Self::EnvironmentMissingLocal => "environment-missing-local",
            Self::EnvironmentMissingCi => "environment-missing-ci",
            Self::EnvironmentMismatch => "environment-mismatch",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct Finding {
    pub(crate) code: FindingCode,
    pub(crate) severity: Severity,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) subject: Option<String>,
    pub(crate) message: String,
    /// A local command, as argv, that reproduces the problem. Display it; never pass it to a shell.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reproduce: Option<Vec<String>>,
    /// A command, as argv, that reruns the failed work in CI when it cannot run locally.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) rerun_in_ci: Option<Vec<String>>,
}

impl Finding {
    pub(crate) fn new(
        code: FindingCode,
        severity: Severity,
        subject: Option<&str>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code,
            severity,
            subject: subject.map(str::to_owned),
            message: message.into(),
            reproduce: None,
            rerun_in_ci: None,
        }
    }

    pub(crate) fn error(
        code: FindingCode,
        subject: Option<&str>,
        message: impl Into<String>,
    ) -> Self {
        Self::new(code, Severity::Error, subject, message)
    }

    fn with_reproduce(mut self, argv: Option<Vec<String>>) -> Self {
        self.reproduce = argv;
        self
    }

    fn with_rerun_in_ci(mut self, argv: Option<Vec<String>>) -> Self {
        self.rerun_in_ci = argv;
        self
    }
}

/// Where the CI evidence came from, repeated in the report so readers can judge it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct EvidenceSummary {
    pub(crate) revision: String,
    pub(crate) created_at: String,
    pub(crate) workflow: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) url: Option<String>,
}

impl EvidenceSummary {
    fn of(evidence: &Evidence) -> Self {
        Self {
            revision: evidence.revision.clone(),
            created_at: evidence.created_at.clone(),
            workflow: evidence.workflow.name.clone(),
            run_id: evidence.workflow.run_id.clone(),
            url: evidence.workflow.url.clone(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct Report {
    pub(crate) schema_version: u32,
    pub(crate) command: ReportCommand,
    pub(crate) ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) evidence: Option<EvidenceSummary>,
    pub(crate) findings: Vec<Finding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) diagnosis: Option<Diagnosis>,
    /// Hosted run timing from the evidence timestamps; `ci diagnose` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) timing: Option<Timing>,
}

impl Report {
    fn new(
        command: ReportCommand,
        revision: Option<&str>,
        evidence: Option<&Evidence>,
        mut findings: Vec<Finding>,
        diagnosis: Option<Diagnosis>,
    ) -> Self {
        // Stable: within a severity, findings keep the policy's order.
        findings.sort_by_key(|finding| finding.severity);
        let ok = !findings
            .iter()
            .any(|finding| finding.severity == Severity::Error);
        Self {
            schema_version: REPORT_SCHEMA_VERSION,
            command,
            ok,
            revision: revision.map(str::to_owned),
            evidence: evidence.map(EvidenceSummary::of),
            findings,
            diagnosis: diagnosis.filter(|diagnosis| !diagnosis.is_empty()),
            timing: None,
        }
    }

    fn count(&self, severity: Severity) -> usize {
        self.findings
            .iter()
            .filter(|finding| finding.severity == severity)
            .count()
    }

    /// Plain text for a terminal. Every value from evidence is stripped of control characters.
    pub(crate) fn render_human(&self) -> String {
        use std::fmt::Write as _;
        let clean = text::clean;
        let mut out = String::new();
        let errors = self.count(Severity::Error);
        let warnings = self.count(Severity::Warning);
        let verdict = match (self.ok, self.command) {
            (true, ReportCommand::CiParity) => "version and environment checks passed".to_owned(),
            (true, ReportCommand::CiDiagnose) => "no failures to diagnose".to_owned(),
            (true, ReportCommand::ReleaseDoctor) => "ready".to_owned(),
            (false, ReportCommand::ReleaseDoctor) => "not ready".to_owned(),
            (false, _) => "problems found".to_owned(),
        };
        let _ = write!(out, "{}: {verdict}", self.command.title());
        if errors + warnings > 0 {
            let _ = write!(
                out,
                " ({errors} {}, {warnings} {})",
                plural(errors, "error"),
                plural(warnings, "warning")
            );
        }
        out.push('\n');
        if let Some(revision) = &self.revision {
            let _ = writeln!(out, "  revision  {}", text::short_sha(&clean(revision)));
        }
        if let Some(evidence) = &self.evidence {
            let _ = write!(
                out,
                "  evidence  {} from {} at {}",
                text::short_sha(&clean(&evidence.revision)),
                clean(&evidence.workflow),
                clean(&evidence.created_at)
            );
            if let Some(run_id) = &evidence.run_id {
                let _ = write!(out, ", run {}", clean(run_id));
            }
            out.push('\n');
            if let Some(url) = &evidence.url {
                let _ = writeln!(out, "            {}", clean(url));
            }
        }
        for finding in &self.findings {
            out.push('\n');
            let _ = write!(
                out,
                "{}[{}]",
                finding.severity.as_str(),
                finding.code.as_str()
            );
            if let Some(subject) = &finding.subject {
                let _ = write!(out, " {}", clean(subject));
            }
            let _ = writeln!(out, ": {}", clean(&finding.message));
            if let Some(argv) = &finding.reproduce {
                let _ = writeln!(out, "  reproduce: {}", text::display_command(argv));
            }
            if let Some(argv) = &finding.rerun_in_ci {
                let _ = writeln!(out, "  rerun in CI: {}", text::display_command(argv));
            }
        }
        if let Some(diagnosis) = &self.diagnosis {
            diagnosis.render_human(&mut out);
        }
        if let Some(timing) = &self.timing {
            timing.render_human(&mut out);
        }
        out
    }
}

fn plural(count: usize, word: &str) -> String {
    if count == 1 {
        word.to_owned()
    } else {
        format!("{word}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_CODES: [FindingCode; 20] = [
        FindingCode::EvidenceMissing,
        FindingCode::EvidenceInvalid,
        FindingCode::EvidenceStale,
        FindingCode::EvidenceFromFuture,
        FindingCode::RevisionMismatch,
        FindingCode::WorkflowMismatch,
        FindingCode::JobMissing,
        FindingCode::JobIncomplete,
        FindingCode::JobSkipped,
        FindingCode::JobFailed,
        FindingCode::JobBlocked,
        FindingCode::HostedOnlyFailed,
        FindingCode::HostedOnly,
        FindingCode::OptionalJobFailed,
        FindingCode::ToolMissingLocal,
        FindingCode::ToolMissingCi,
        FindingCode::ToolMismatch,
        FindingCode::EnvironmentMissingLocal,
        FindingCode::EnvironmentMissingCi,
        FindingCode::EnvironmentMismatch,
    ];

    #[test]
    fn finding_codes_serialize_as_their_names() {
        for code in ALL_CODES {
            assert_eq!(
                serde_json::to_value(code).expect("code serializes"),
                serde_json::Value::String(code.as_str().to_owned())
            );
        }
    }

    #[test]
    fn reports_sort_findings_by_severity_and_derive_ok() {
        let report = Report::new(
            ReportCommand::CiParity,
            None,
            None,
            vec![
                Finding::new(FindingCode::HostedOnly, Severity::Note, Some("a"), "n"),
                Finding::error(FindingCode::ToolMismatch, Some("b"), "e"),
            ],
            None,
        );
        assert!(!report.ok);
        assert_eq!(report.findings[0].severity, Severity::Error);
        let warnings_only = Report::new(
            ReportCommand::CiParity,
            None,
            None,
            vec![Finding::new(
                FindingCode::EvidenceMissing,
                Severity::Warning,
                None,
                "w",
            )],
            None,
        );
        assert!(warnings_only.ok);
    }

    #[test]
    fn human_output_strips_terminal_escapes() {
        let report = Report::new(
            ReportCommand::CiDiagnose,
            None,
            None,
            vec![Finding::error(
                FindingCode::JobFailed,
                Some("Rust\u{1b}[31m"),
                "boom\u{1b}]8;;http://x\u{7}",
            )],
            None,
        );
        let human = report.render_human();
        assert!(!human.contains('\u{1b}'));
        assert!(!human.contains('\u{7}'));
        assert!(human.contains("error[job-failed] Rust"));
    }
}
