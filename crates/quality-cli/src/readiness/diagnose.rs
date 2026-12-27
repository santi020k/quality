//! Groups CI failures into root causes (upstream) and the jobs they blocked (downstream).

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::{
    Evidence, EvidenceJob, Finding, FindingCode, JobStatus, Policy, PolicyJob, Report,
    ReportCommand, Severity, text,
};

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub(crate) struct Diagnosis {
    /// Failed jobs with no failed dependency: fix these first.
    pub(crate) upstream: Vec<DiagnosedJob>,
    /// Jobs that did not succeed because a dependency failed.
    pub(crate) downstream: Vec<DiagnosedJob>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct DiagnosedJob {
    pub(crate) name: String,
    pub(crate) status: JobStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) failing_step: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) url: Option<String>,
    pub(crate) required: bool,
    pub(crate) hosted_only: bool,
    /// The upstream jobs that caused this one to fail or skip.
    pub(crate) blocked_by: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reproduce: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) rerun_in_ci: Option<Vec<String>>,
}

/// `quality ci diagnose`: explains one run's failures. It does not judge revision or age, so an
/// older run can still be diagnosed.
pub(crate) fn ci_diagnose(policy: &Policy, evidence: &Evidence) -> Report {
    let diagnosis = Diagnosis::of(policy, evidence);
    let findings = job_findings(policy, evidence, &diagnosis);
    Report::new(
        ReportCommand::CiDiagnose,
        None,
        Some(evidence),
        findings,
        Some(diagnosis),
    )
}

impl Diagnosis {
    pub(crate) fn is_empty(&self) -> bool {
        self.upstream.is_empty() && self.downstream.is_empty()
    }

    pub(crate) fn of(policy: &Policy, evidence: &Evidence) -> Self {
        let mut needs: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for job in &policy.jobs {
            needs
                .entry(job.name.as_str())
                .or_default()
                .extend(job.needs.iter().map(String::as_str));
        }
        for job in &evidence.jobs {
            needs
                .entry(job.name.as_str())
                .or_default()
                .extend(job.needs.iter().map(String::as_str));
        }
        let mut seen = BTreeSet::new();
        let results: Vec<&EvidenceJob> = evidence
            .jobs
            .iter()
            .filter(|job| seen.insert(job.name.as_str()))
            .filter_map(|job| evidence.job(&job.name))
            .collect();
        let failed: BTreeSet<&str> = results
            .iter()
            .filter(|job| job.status.is_failure())
            .map(|job| job.name.as_str())
            .collect();
        let mut diagnosis = Self::default();
        for job in results {
            let causes = root_causes(&job.name, &needs, &failed);
            if causes.is_empty() {
                if job.status.is_failure() {
                    diagnosis
                        .upstream
                        .push(diagnosed(policy, evidence, job, Vec::new()));
                }
            } else if job.status != JobStatus::Success {
                diagnosis
                    .downstream
                    .push(diagnosed(policy, evidence, job, causes));
            }
        }
        diagnosis
    }

    pub(super) fn render_human(&self, out: &mut String) {
        use std::fmt::Write as _;
        if !self.upstream.is_empty() {
            out.push_str("\nRoot causes, fix these first:\n");
            for job in &self.upstream {
                let _ = writeln!(out, "  {}: {}", text::clean(&job.name), outcome(job));
                if let Some(url) = &job.url {
                    let _ = writeln!(out, "    log: {}", text::clean(url));
                }
                if let Some(argv) = &job.reproduce {
                    let _ = writeln!(out, "    reproduce: {}", text::display_command(argv));
                } else if job.hosted_only {
                    out.push_str("    runs only on the hosted runner\n");
                }
                if let Some(argv) = &job.rerun_in_ci {
                    let _ = writeln!(out, "    rerun in CI: {}", text::display_command(argv));
                }
            }
        }
        if !self.downstream.is_empty() {
            out.push_str("\nBlocked by a root cause:\n");
            for job in &self.downstream {
                let _ = writeln!(
                    out,
                    "  {}: {}, blocked by {}",
                    text::clean(&job.name),
                    job.status.as_str(),
                    text::clean(&job.blocked_by.join(", "))
                );
            }
        }
    }
}

fn diagnosed(
    policy: &Policy,
    evidence: &Evidence,
    job: &EvidenceJob,
    blocked_by: Vec<String>,
) -> DiagnosedJob {
    let policy_job = policy.job(&job.name);
    let reproduce = policy_job.and_then(PolicyJob::rerun_argv);
    let rerun_in_ci = (reproduce.is_none() && blocked_by.is_empty())
        .then(|| evidence.rerun_failed_command())
        .flatten();
    DiagnosedJob {
        name: job.name.clone(),
        status: job.status,
        failing_step: job.failing_step.clone(),
        reason: job.reason.clone(),
        url: job.url.clone(),
        required: policy_job.is_some(),
        hosted_only: policy_job.is_some_and(|job| job.hosted_only),
        blocked_by,
        reproduce,
        rerun_in_ci,
    }
}

/// The failed jobs this job depends on, directly or not, that have no failed dependency.
fn root_causes(
    name: &str,
    needs: &BTreeMap<&str, BTreeSet<&str>>,
    failed: &BTreeSet<&str>,
) -> Vec<String> {
    let ancestors = failed_ancestors(name, needs, failed);
    let roots: Vec<String> = ancestors
        .iter()
        .filter(|ancestor| failed_ancestors(ancestor, needs, failed).is_empty())
        .map(|ancestor| (*ancestor).to_owned())
        .collect();
    if roots.is_empty() {
        // Only a cycle in the evidence's needs gets here; name every failed dependency instead.
        ancestors.into_iter().map(str::to_owned).collect()
    } else {
        roots
    }
}

fn failed_ancestors<'a>(
    name: &str,
    needs: &BTreeMap<&'a str, BTreeSet<&'a str>>,
    failed: &BTreeSet<&str>,
) -> BTreeSet<&'a str> {
    let mut visited: BTreeSet<&'a str> = BTreeSet::new();
    let mut stack: Vec<&'a str> = needs
        .get(name)
        .map(|direct| direct.iter().copied().collect())
        .unwrap_or_default();
    let mut found = BTreeSet::new();
    while let Some(next) = stack.pop() {
        if !visited.insert(next) {
            continue;
        }
        if next != name && failed.contains(next) {
            found.insert(next);
        }
        if let Some(more) = needs.get(next) {
            stack.extend(more.iter().copied());
        }
    }
    found
}

fn outcome(job: &DiagnosedJob) -> String {
    describe_failure(
        job.status,
        job.failing_step.as_deref(),
        job.reason.as_deref(),
    )
}

pub(super) fn describe_failure(
    status: JobStatus,
    failing_step: Option<&str>,
    reason: Option<&str>,
) -> String {
    let mut message = match status {
        JobStatus::Failure => "failed".to_owned(),
        JobStatus::Cancelled => "was cancelled".to_owned(),
        JobStatus::TimedOut => "timed out".to_owned(),
        other => other.as_str().to_owned(),
    };
    if let Some(step) = failing_step {
        message.push_str(&format!(" at step \"{step}\""));
    }
    if let Some(reason) = reason {
        message.push_str(": ");
        message.push_str(reason);
    }
    message
}

/// Findings for every required job, shared by `release doctor` and `ci diagnose`.
pub(super) fn job_findings(
    policy: &Policy,
    evidence: &Evidence,
    diagnosis: &Diagnosis,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    for job in &policy.jobs {
        let name = Some(job.name.as_str());
        let reproduce = job.rerun_argv();
        let Some(result) = evidence.job(&job.name) else {
            findings.push(
                Finding::error(
                    FindingCode::JobMissing,
                    name,
                    "the evidence has no job with this display name; check the name in the workflow",
                )
                .with_reproduce(reproduce),
            );
            continue;
        };
        if let Some(blocked) = diagnosis
            .downstream
            .iter()
            .find(|blocked| blocked.name == job.name)
        {
            findings.push(
                Finding::error(
                    FindingCode::JobBlocked,
                    name,
                    format!(
                        "{} because {} failed; rerun it after fixing that",
                        status_phrase(result.status),
                        blocked.blocked_by.join(", ")
                    ),
                )
                .with_reproduce(reproduce),
            );
            continue;
        }
        let status = result.status;
        let finding = if status == JobStatus::Success {
            if !job.hosted_only {
                continue;
            }
            Finding::new(
                FindingCode::HostedOnly,
                Severity::Note,
                name,
                "passed in CI; it runs only on the hosted runner, so local runs cannot reproduce it",
            )
        } else if status.is_failure() {
            let message = describe_failure(
                status,
                result.failing_step.as_deref(),
                result.reason.as_deref(),
            );
            if job.hosted_only {
                Finding::error(
                    FindingCode::HostedOnlyFailed,
                    name,
                    format!("{message}; it runs only on the hosted runner"),
                )
                .with_rerun_in_ci(evidence.rerun_failed_command())
            } else {
                Finding::error(FindingCode::JobFailed, name, message).with_reproduce(reproduce)
            }
        } else if status == JobStatus::Skipped {
            Finding::error(
                FindingCode::JobSkipped,
                name,
                "was skipped, so it proves nothing; check its `if:` condition and trigger",
            )
            .with_reproduce(reproduce)
        } else {
            Finding::error(
                FindingCode::JobIncomplete,
                name,
                format!(
                    "is {}; wait for the run to finish and collect the evidence again",
                    status.as_str()
                ),
            )
        };
        findings.push(finding);
    }
    for job in &diagnosis.upstream {
        if !job.required {
            findings.push(
                Finding::new(
                    FindingCode::OptionalJobFailed,
                    Severity::Warning,
                    Some(job.name.as_str()),
                    format!(
                        "{}; the policy does not require it",
                        describe_failure(
                            job.status,
                            job.failing_step.as_deref(),
                            job.reason.as_deref()
                        )
                    ),
                )
                .with_rerun_in_ci(job.rerun_in_ci.clone()),
            );
        }
    }
    findings
}

fn status_phrase(status: JobStatus) -> String {
    match status {
        JobStatus::Skipped => "was skipped".to_owned(),
        status if status.is_failure() => describe_failure(status, None, None),
        status => format!("is {}", status.as_str()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::evidence::tests::evidence;
    use super::super::policy::tests::policy;
    use super::*;

    #[test]
    fn separates_root_causes_from_blocked_jobs() {
        let evidence = evidence(
            r#"[
                {"name":"Rust","status":"failure","failing_step":"Test","reason":"2 tests failed"},
                {"name":"Site","status":"skipped"},
                {"name":"Windows","status":"cancelled"},
                {"name":"Lint","status":"failure"},
                {"name":"Docs","status":"skipped","needs":["Lint"]}
            ]"#,
        );
        let report = ci_diagnose(&policy(), &evidence);
        let diagnosis = report.diagnosis.as_ref().expect("diagnosis");
        let upstream: Vec<&str> = diagnosis
            .upstream
            .iter()
            .map(|job| job.name.as_str())
            .collect();
        assert_eq!(upstream, ["Rust", "Lint"]);
        let downstream: Vec<(&str, &[String])> = diagnosis
            .downstream
            .iter()
            .map(|job| (job.name.as_str(), job.blocked_by.as_slice()))
            .collect();
        assert_eq!(
            downstream,
            [
                ("Site", &["Rust".to_owned()][..]),
                ("Windows", &["Rust".to_owned()][..]),
                ("Docs", &["Lint".to_owned()][..]),
            ]
        );
        assert_eq!(
            diagnosis.upstream[0].reproduce,
            Some(["cargo", "test", "--locked"].map(str::to_owned).to_vec())
        );
        assert_eq!(
            diagnosis.upstream[1].rerun_in_ci,
            Some(
                ["gh", "run", "rerun", "42", "--failed"]
                    .map(str::to_owned)
                    .to_vec()
            )
        );
        assert!(!report.ok);
        let codes: Vec<FindingCode> = report.findings.iter().map(|finding| finding.code).collect();
        assert_eq!(
            codes,
            [
                FindingCode::JobFailed,
                FindingCode::JobBlocked,
                FindingCode::JobBlocked,
                FindingCode::OptionalJobFailed,
            ]
        );
        let human = report.render_human();
        assert!(human.contains("Root causes, fix these first:"));
        assert!(human.contains("Rust: failed at step \"Test\": 2 tests failed"));
        assert!(human.contains("reproduce: cargo test --locked"));
        assert!(human.contains("Site: skipped, blocked by Rust"));
    }

    #[test]
    fn transitive_failures_name_only_the_root() {
        let evidence = evidence(
            r#"[
                {"name":"Rust","status":"failure"},
                {"name":"Site","status":"failure"},
                {"name":"Deploy","status":"skipped","needs":["Site"]}
            ]"#,
        );
        let diagnosis = Diagnosis::of(&policy(), &evidence);
        assert_eq!(diagnosis.upstream.len(), 1);
        let deploy = diagnosis
            .downstream
            .iter()
            .find(|job| job.name == "Deploy")
            .expect("deploy is blocked");
        assert_eq!(deploy.blocked_by, ["Rust".to_owned()]);
    }

    #[test]
    fn hosted_only_failures_and_incomplete_jobs_are_distinct() {
        let evidence = evidence(
            r#"[
                {"name":"Rust","status":"success"},
                {"name":"Site","status":"in_progress"},
                {"name":"Windows","status":"failure","failing_step":"Sign"}
            ]"#,
        );
        let report = ci_diagnose(&policy(), &evidence);
        let windows = report
            .findings
            .iter()
            .find(|finding| finding.code == FindingCode::HostedOnlyFailed)
            .expect("hosted-only failure");
        assert_eq!(windows.reproduce, None);
        assert!(windows.rerun_in_ci.is_some());
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.code == FindingCode::JobIncomplete)
        );
    }

    #[test]
    fn cycles_in_evidence_needs_terminate() {
        let evidence = evidence(
            r#"[
                {"name":"A","status":"failure","needs":["B"]},
                {"name":"B","status":"failure","needs":["A"]}
            ]"#,
        );
        let diagnosis = Diagnosis::of(&policy(), &evidence);
        assert_eq!(diagnosis.downstream.len(), 2);
        assert_eq!(diagnosis.downstream[0].blocked_by, ["B".to_owned()]);
    }

    #[test]
    fn a_clean_run_has_no_diagnosis() {
        let evidence = evidence(
            r#"[{"name":"Rust","status":"success"},{"name":"Site","status":"success"},
                {"name":"Windows","status":"success"}]"#,
        );
        let report = ci_diagnose(&policy(), &evidence);
        assert!(report.ok);
        assert!(report.diagnosis.is_none());
        assert_eq!(report.findings.len(), 1);
        assert_eq!(report.findings[0].code, FindingCode::HostedOnly);
    }
}
