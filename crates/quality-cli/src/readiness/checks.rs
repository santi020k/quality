//! `quality release doctor` and `quality ci parity`.

use std::collections::BTreeMap;

use super::diagnose::{Diagnosis, job_findings};
use super::{
    Evidence, EvidenceSource, Finding, FindingCode, Policy, Report, ReportCommand, Severity,
    VersionMatch, text,
};

/// Evidence may be up to this far in the future before it is rejected, to allow for clock skew.
const CLOCK_SKEW_SECONDS: i64 = 300;

/// Local values for the tools and variables that the policy names. A missing key means the tool
/// is not installed or the variable is not set.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct LocalSnapshot {
    pub(crate) tools: BTreeMap<String, String>,
    pub(crate) environment: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DoctorInput<'a> {
    /// The full commit SHA being released.
    pub(crate) revision: &'a str,
    pub(crate) now_unix: i64,
    pub(crate) evidence: &'a EvidenceSource,
    /// When present, local tools and environment are compared with CI too.
    pub(crate) local: Option<&'a LocalSnapshot>,
    /// The hosted jobs API reports outcomes but no runner tool inventory.
    pub(crate) jobs_only: bool,
}

/// `quality release doctor`: is this exact revision proven by fresh, complete CI evidence?
pub(crate) fn release_doctor(policy: &Policy, input: &DoctorInput<'_>) -> Report {
    let mut findings = Vec::new();
    let mut diagnosis = None;
    match input.evidence {
        EvidenceSource::Missing => findings.push(Finding::error(
            FindingCode::EvidenceMissing,
            None,
            format!(
                "no CI evidence for this revision; let workflow `{}` ({}) finish, then collect its result",
                policy.workflow.name, policy.workflow.path
            ),
        )),
        EvidenceSource::Invalid(message) => findings.push(invalid_evidence(message)),
        EvidenceSource::Loaded(evidence) => {
            findings.extend(identity_findings(
                policy,
                evidence,
                input.revision,
                input.now_unix,
            ));
            let found = Diagnosis::of(policy, evidence);
            findings.extend(job_findings(policy, evidence, &found));
            diagnosis = Some(found);
        }
    }
    let ci = input.evidence.loaded();
    if input.jobs_only {
        if !policy.tools.is_empty() || !policy.environment.is_empty() {
            findings.push(Finding::new(
                FindingCode::EvidenceMissing,
                Severity::Warning,
                None,
                "the jobs API reports outcomes only. Use quality ci parity --evidence PATH to verify the runner.",
            ));
        }
    } else {
        findings.extend(tool_findings(policy, input.local, ci));
        findings.extend(environment_findings(policy, input.local, ci));
    }
    Report::new(
        ReportCommand::ReleaseDoctor,
        Some(input.revision),
        ci,
        findings,
        diagnosis,
    )
}

/// `quality ci parity`: can this machine reproduce what CI runs?
pub(crate) fn ci_parity(
    policy: &Policy,
    local: &LocalSnapshot,
    evidence: &EvidenceSource,
) -> Report {
    let mut findings = Vec::new();
    match evidence {
        EvidenceSource::Missing => findings.push(Finding::new(
            FindingCode::EvidenceMissing,
            Severity::Warning,
            None,
            "no CI evidence; local versions were compared with the policy only",
        )),
        EvidenceSource::Invalid(message) => findings.push(invalid_evidence(message)),
        EvidenceSource::Loaded(_) => {}
    }
    let ci = evidence.loaded();
    findings.extend(tool_findings(policy, Some(local), ci));
    findings.extend(environment_findings(policy, Some(local), ci));
    for job in policy.jobs.iter().filter(|job| job.hosted_only) {
        findings.push(Finding::new(
            FindingCode::HostedOnly,
            Severity::Note,
            Some(job.name.as_str()),
            "runs only on the hosted runner; local runs cannot reproduce it",
        ));
    }
    Report::new(ReportCommand::CiParity, None, ci, findings, None)
}

fn invalid_evidence(message: &str) -> Finding {
    Finding::error(
        FindingCode::EvidenceInvalid,
        None,
        format!("the CI evidence cannot be used: {message}"),
    )
}

fn identity_findings(
    policy: &Policy,
    evidence: &Evidence,
    revision: &str,
    now_unix: i64,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    let revision = revision.trim();
    if !evidence.revision.eq_ignore_ascii_case(revision) {
        findings.push(Finding::error(
            FindingCode::RevisionMismatch,
            None,
            format!(
                "the evidence is for {}, but the release revision is {}; push this revision and let CI run",
                text::short_sha(&evidence.revision),
                text::short_sha(revision)
            ),
        ));
    }
    let expected = &policy.workflow;
    let actual = &evidence.workflow;
    if actual.name != expected.name {
        findings.push(Finding::error(
            FindingCode::WorkflowMismatch,
            None,
            format!(
                "the evidence comes from workflow `{}`, not `{}`",
                actual.name, expected.name
            ),
        ));
    }
    if normalize_path(&actual.path) != normalize_path(&expected.path) {
        findings.push(Finding::error(
            FindingCode::WorkflowMismatch,
            None,
            format!(
                "the evidence comes from {}, not {}",
                actual.path, expected.path
            ),
        ));
    }
    if let Some(event) = &expected.event
        && actual.event.as_deref() != Some(event.as_str())
    {
        findings.push(Finding::error(
            FindingCode::WorkflowMismatch,
            None,
            format!(
                "the evidence comes from a `{}` run, not `{event}`",
                actual.event.as_deref().unwrap_or("unknown")
            ),
        ));
    }
    let created = evidence.created_at_unix();
    let max_age = i64::from(policy.max_evidence_age_hours) * 3600;
    if created > now_unix + CLOCK_SKEW_SECONDS {
        findings.push(Finding::error(
            FindingCode::EvidenceFromFuture,
            None,
            format!(
                "the evidence is dated {}, after the current time; check the clock and the evidence",
                evidence.created_at
            ),
        ));
    } else if now_unix - created > max_age {
        findings.push(Finding::error(
            FindingCode::EvidenceStale,
            None,
            format!(
                "the evidence is {} old; the policy accepts {}h, so run CI again",
                format_age(now_unix - created),
                policy.max_evidence_age_hours
            ),
        ));
    }
    findings
}

fn normalize_path(path: &str) -> &str {
    path.strip_prefix("./").unwrap_or(path)
}

fn format_age(seconds: i64) -> String {
    let minutes = seconds / 60;
    if minutes >= 24 * 60 {
        format!("{}d {}h", minutes / (24 * 60), minutes / 60 % 24)
    } else if minutes >= 60 {
        format!("{}h {}m", minutes / 60, minutes % 60)
    } else {
        format!("{minutes}m")
    }
}

fn tool_findings(
    policy: &Policy,
    local: Option<&LocalSnapshot>,
    ci: Option<&Evidence>,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    for tool in &policy.tools {
        let name = Some(tool.name.as_str());
        let local_version = local.map(|local| local.tools.get(&tool.name));
        let ci_version = ci.map(|ci| ci.tools.get(&tool.name));
        if local_version == Some(None) {
            findings.push(Finding::error(
                FindingCode::ToolMissingLocal,
                name,
                "has no local version; install it or put it on PATH",
            ));
        }
        if ci_version == Some(None) {
            findings.push(Finding::error(
                FindingCode::ToolMissingCi,
                name,
                "the CI evidence does not record its version, so parity cannot be shown",
            ));
        }
        let sides = [
            ("local", local_version.flatten()),
            ("CI", ci_version.flatten()),
        ];
        for (side, version) in sides {
            let Some(version) = version else { continue };
            if version_numbers(version).is_none() {
                findings.push(Finding::error(
                    FindingCode::ToolMismatch,
                    name,
                    format!("cannot read a version number from {side} `{version}`"),
                ));
            } else if let Some(pin) = &tool.version
                && (!satisfies(version, pin)
                    || (tool.compare == VersionMatch::Exact
                        && !same_version(version, pin, VersionMatch::Exact)))
            {
                findings.push(Finding::error(
                    FindingCode::ToolMismatch,
                    name,
                    format!("{side} version `{version}` does not match the required {pin}"),
                ));
            }
        }
        if let (Some(Some(local)), Some(Some(ci))) = (local_version, ci_version)
            && !same_version(local, ci, tool.compare)
        {
            findings.push(Finding::error(
                FindingCode::ToolMismatch,
                name,
                format!(
                    "local `{local}` differs from CI `{ci}`; {} versions must match",
                    tool.compare.as_str()
                ),
            ));
        }
    }
    findings
}

fn environment_findings(
    policy: &Policy,
    local: Option<&LocalSnapshot>,
    ci: Option<&Evidence>,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    for variable in &policy.environment {
        let name = Some(variable.name.as_str());
        let local_value = local.map(|local| local.environment.get(&variable.name));
        let ci_value = ci.map(|ci| ci.environment.get(&variable.name));
        if local_value == Some(None) {
            findings.push(Finding::error(
                FindingCode::EnvironmentMissingLocal,
                name,
                "is not set locally",
            ));
        }
        if ci_value == Some(None) {
            findings.push(Finding::error(
                FindingCode::EnvironmentMissingCi,
                name,
                "the CI evidence does not record it",
            ));
        }
        match &variable.value {
            Some(expected) => {
                let sides = [("local", local_value.flatten()), ("CI", ci_value.flatten())];
                for (side, value) in sides {
                    if value.is_some_and(|value| value != expected) {
                        findings.push(Finding::error(
                            FindingCode::EnvironmentMismatch,
                            name,
                            format!(
                                "{side} value `{}` is not the required `{expected}`",
                                value.map_or("", String::as_str)
                            ),
                        ));
                    }
                }
            }
            None => {
                if let (Some(Some(local)), Some(Some(ci))) = (local_value, ci_value)
                    && local != ci
                {
                    findings.push(Finding::error(
                        FindingCode::EnvironmentMismatch,
                        name,
                        format!("local `{local}` differs from CI `{ci}`"),
                    ));
                }
            }
        }
    }
    findings
}

/// The first dotted number in a version string: `rustc 1.92.0 (…)` reads as `[1, 92, 0]`.
pub(super) fn version_numbers(version: &str) -> Option<Vec<u64>> {
    let start = version.find(|character: char| character.is_ascii_digit())?;
    let run: String = version[start..]
        .chars()
        .take_while(|character| character.is_ascii_digit() || *character == '.')
        .collect();
    run.split('.')
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().ok())
        .collect()
}

/// The prerelease that directly follows the first dotted number: `4.7.0-rc.1` reads as `rc.1`.
/// Build metadata after `+` and text after a space, such as `rustc 1.92.0 (…)`, are not part of it.
fn prerelease(version: &str) -> Option<&str> {
    let start = version.find(|character: char| character.is_ascii_digit())?;
    let rest = &version[start..];
    let end = rest
        .find(|character: char| !character.is_ascii_digit() && character != '.')
        .unwrap_or(rest.len());
    let identifier = rest[end..].strip_prefix('-')?;
    let length = identifier
        .find(|character: char| {
            !character.is_ascii_alphanumeric() && character != '.' && character != '-'
        })
        .unwrap_or(identifier.len());
    Some(&identifier[..length]).filter(|identifier| !identifier.is_empty())
}

/// A pin such as `22` or `1.92` matches when the version starts with the same numbers. A pin
/// with a prerelease, such as `4.7.0-rc.1`, also needs that exact prerelease.
fn satisfies(version: &str, pin: &str) -> bool {
    match (version_numbers(version), version_numbers(pin)) {
        (Some(numbers), Some(pinned)) => {
            numbers.len() >= pinned.len()
                && numbers.iter().zip(&pinned).all(|(a, b)| a == b)
                && prerelease(pin).is_none_or(|expected| prerelease(version) == Some(expected))
        }
        _ => false,
    }
}

/// Exact comparison also requires the same prerelease, so `4.7.0-rc.1` is not `4.7.0`.
fn same_version(local: &str, ci: &str, compare: VersionMatch) -> bool {
    let (Some(local_numbers), Some(ci_numbers)) = (version_numbers(local), version_numbers(ci))
    else {
        return false;
    };
    let depth = match compare {
        VersionMatch::Major => 1,
        VersionMatch::Minor => 2,
        VersionMatch::Exact => local_numbers.len().max(ci_numbers.len()),
    };
    (0..depth)
        .all(|index| local_numbers.get(index).unwrap_or(&0) == ci_numbers.get(index).unwrap_or(&0))
        && (compare != VersionMatch::Exact || prerelease(local) == prerelease(ci))
}

#[cfg(test)]
mod tests {
    use super::super::evidence::tests::{CREATED, REVISION, evidence};
    use super::super::policy::tests::{optional_policy, policy};
    use super::*;

    const PASSING: &str = r#"[{"name":"Rust","status":"success"},{"name":"Site","status":"success"},
        {"name":"Windows","status":"success"}]"#;

    fn local() -> LocalSnapshot {
        LocalSnapshot {
            tools: BTreeMap::from([
                ("node".to_owned(), "v22.3.0".to_owned()),
                ("rustc".to_owned(), "rustc 1.92.1".to_owned()),
            ]),
            environment: BTreeMap::from([
                ("TZ".to_owned(), "UTC".to_owned()),
                ("LANG".to_owned(), "C.UTF-8".to_owned()),
            ]),
        }
    }

    fn doctor(evidence: &EvidenceSource, revision: &str, now: i64) -> Report {
        let local = local();
        release_doctor(
            &policy(),
            &DoctorInput {
                jobs_only: false,
                revision,
                now_unix: now,
                evidence,
                local: Some(&local),
            },
        )
    }

    fn codes(report: &Report) -> Vec<FindingCode> {
        report.findings.iter().map(|finding| finding.code).collect()
    }

    #[test]
    fn fresh_complete_evidence_for_the_revision_is_ready() {
        let source = EvidenceSource::Loaded(Box::new(evidence(PASSING)));
        let report = doctor(&source, REVISION, CREATED + 3600);
        assert!(report.ok, "{}", report.render_human());
        assert_eq!(codes(&report), [FindingCode::HostedOnly]);
        let human = report.render_human();
        assert!(human.starts_with("quality release doctor: ready\n"));
        let json: serde_json::Value = serde_json::to_value(&report).expect("valid json");
        assert_eq!(json["command"], "release_doctor");
        assert_eq!(json["ok"], true);
        assert_eq!(json["evidence"]["run_id"], "42");
    }

    #[test]
    fn rejects_missing_invalid_stale_future_and_wrong_revision() {
        let missing = doctor(&EvidenceSource::Missing, REVISION, CREATED);
        assert!(!missing.ok);
        assert_eq!(codes(&missing), [FindingCode::EvidenceMissing]);

        let invalid = doctor(
            &EvidenceSource::Invalid("invalid schema".into()),
            REVISION,
            CREATED,
        );
        assert_eq!(codes(&invalid), [FindingCode::EvidenceInvalid]);

        let source = EvidenceSource::Loaded(Box::new(evidence(PASSING)));
        let stale = doctor(&source, REVISION, CREATED + 25 * 3600);
        assert!(codes(&stale).contains(&FindingCode::EvidenceStale));
        assert!(stale.findings[0].message.contains("1d 1h old"));

        let future = doctor(&source, REVISION, CREATED - 3600);
        assert!(codes(&future).contains(&FindingCode::EvidenceFromFuture));

        let other = "f".repeat(40);
        let wrong = doctor(&source, &other, CREATED);
        assert!(codes(&wrong).contains(&FindingCode::RevisionMismatch));
        assert!(!wrong.ok);

        let upper = doctor(&source, &REVISION.to_ascii_uppercase(), CREATED);
        assert!(upper.ok);
    }

    #[test]
    fn rejects_other_workflows_and_incomplete_or_skipped_jobs() {
        let mut run =
            evidence(r#"[{"name":"Rust","status":"success"},{"name":"Site","status":"queued"}]"#);
        run.workflow.name = "Nightly".to_owned();
        run.workflow.event = Some("push".to_owned());
        let report = doctor(&EvidenceSource::Loaded(Box::new(run)), REVISION, CREATED);
        let codes = codes(&report);
        assert_eq!(
            codes
                .iter()
                .filter(|code| **code == FindingCode::WorkflowMismatch)
                .count(),
            2
        );
        assert!(codes.contains(&FindingCode::JobIncomplete));
        assert!(
            codes.contains(&FindingCode::JobMissing),
            "Windows is missing"
        );

        let skipped = evidence(
            r#"[{"name":"Rust","status":"success"},{"name":"Site","status":"skipped"},
                {"name":"Windows","status":"success"}]"#,
        );
        let report = doctor(
            &EvidenceSource::Loaded(Box::new(skipped)),
            REVISION,
            CREATED,
        );
        assert!(!report.ok);
        assert!(self::codes(&report).contains(&FindingCode::JobSkipped));
    }

    #[test]
    fn release_doctor_ignores_optional_lanes_but_not_the_aggregates_they_block() {
        let policy = optional_policy();
        let check = |jobs: &str| {
            let source = EvidenceSource::Loaded(Box::new(evidence(jobs)));
            release_doctor(
                &policy,
                &DoctorInput {
                    jobs_only: true,
                    revision: REVISION,
                    now_unix: CREATED + 60,
                    evidence: &source,
                    local: None,
                },
            )
        };
        // Optional jobs that are absent, skipped or failed do not block on their own.
        let ready = check(
            r#"[{"name":"Build","status":"success"},{"name":"Lint","status":"failure"},
                {"name":"Aggregate","status":"success"},{"name":"Bench","status":"skipped"}]"#,
        );
        assert!(ready.ok, "{}", ready.render_human());
        assert!(codes(&ready).contains(&FindingCode::OptionalJobFailed));
        assert!(
            ready
                .render_human()
                .starts_with("quality release doctor: ready")
        );

        // A required aggregate that an optional failure skipped is still an error.
        let blocked = check(
            r#"[{"name":"Build","status":"success"},{"name":"Lint","status":"failure"},
                {"name":"Aggregate","status":"skipped"}]"#,
        );
        assert!(!blocked.ok);
        assert_eq!(
            blocked.findings[0].code,
            FindingCode::JobBlocked,
            "{}",
            blocked.render_human()
        );
        assert_eq!(blocked.findings[0].severity, Severity::Error);

        // Stale or mismatched evidence still blocks however optional the failures are.
        let mut stale = evidence(
            r#"[{"name":"Build","status":"success"},{"name":"Aggregate","status":"success"}]"#,
        );
        stale.revision = "f".repeat(40);
        let source = EvidenceSource::Loaded(Box::new(stale));
        let report = release_doctor(
            &policy,
            &DoctorInput {
                jobs_only: true,
                revision: REVISION,
                now_unix: CREATED + 25 * 3600,
                evidence: &source,
                local: None,
            },
        );
        assert!(!report.ok);
        let codes = codes(&report);
        assert!(codes.contains(&FindingCode::RevisionMismatch));
        assert!(codes.contains(&FindingCode::EvidenceStale));
    }

    #[test]
    fn parity_distinguishes_missing_tools_and_mismatches() {
        let source = EvidenceSource::Loaded(Box::new(evidence(PASSING)));
        let report = ci_parity(&policy(), &local(), &source);
        assert!(report.ok, "{}", report.render_human());
        assert_eq!(codes(&report), [FindingCode::HostedOnly]);

        let mut drifted = local();
        drifted
            .tools
            .insert("node".to_owned(), "v20.11.0".to_owned());
        drifted
            .tools
            .insert("rustc".to_owned(), "rustc 1.91.0".to_owned());
        drifted.environment.remove("TZ");
        drifted
            .environment
            .insert("LANG".to_owned(), "en_US.UTF-8".to_owned());
        let report = ci_parity(&policy(), &drifted, &source);
        assert!(!report.ok);
        let codes = codes(&report);
        // node: below the pin and a different major; rustc: a different minor.
        assert_eq!(
            codes
                .iter()
                .filter(|code| **code == FindingCode::ToolMismatch)
                .count(),
            3
        );
        assert!(codes.contains(&FindingCode::EnvironmentMissingLocal));
        assert!(codes.contains(&FindingCode::EnvironmentMismatch));

        let mut empty = local();
        empty.tools.clear();
        let report = ci_parity(&policy(), &empty, &EvidenceSource::Missing);
        let codes = self::codes(&report);
        assert!(codes.contains(&FindingCode::ToolMissingLocal));
        assert!(codes.contains(&FindingCode::EvidenceMissing));
        assert!(!codes.contains(&FindingCode::ToolMissingCi));
    }

    #[test]
    fn evidence_without_tool_versions_is_incomplete() {
        let mut evidence = evidence(PASSING);
        evidence.tools.clear();
        evidence
            .environment
            .insert("TZ".to_owned(), "Europe/Madrid".to_owned());
        let report = doctor(
            &EvidenceSource::Loaded(Box::new(evidence)),
            REVISION,
            CREATED,
        );
        let codes = codes(&report);
        assert!(codes.contains(&FindingCode::ToolMissingCi));
        assert!(codes.contains(&FindingCode::EnvironmentMismatch));
        assert!(!report.ok);
    }

    #[test]
    fn compares_versions() {
        assert_eq!(
            version_numbers("rustc 1.92.0 (abc 2026-01-01)"),
            Some(vec![1, 92, 0])
        );
        assert_eq!(version_numbers("go1.23.4"), Some(vec![1, 23, 4]));
        assert_eq!(version_numbers("v22."), Some(vec![22]));
        assert_eq!(version_numbers("none"), None);
        assert!(satisfies("v22.11.0", "22"));
        assert!(satisfies("1.92.3", "1.92"));
        assert!(!satisfies("1.9", "1.92"));
        assert!(!satisfies("22", "22.1"));
        assert!(same_version("22.1.0", "22.9.9", VersionMatch::Major));
        assert!(!same_version("1.91.0", "1.92.0", VersionMatch::Minor));
        assert!(same_version("1.92", "1.92.0", VersionMatch::Exact));
        assert!(!same_version("1.92.0", "1.92.1", VersionMatch::Exact));
    }

    #[test]
    fn exact_versions_keep_prereleases() {
        assert_eq!(prerelease("4.7.0-rc.1"), Some("rc.1"));
        assert_eq!(prerelease("v4.7.0-rc.1+build.5"), Some("rc.1"));
        assert_eq!(prerelease("quality 4.7.0-beta-2 (abc)"), Some("beta-2"));
        assert_eq!(prerelease("rustc 1.92.0 (abc 2026-01-01)"), None);
        assert_eq!(prerelease("4.7.0+build.5"), None);
        assert_eq!(prerelease("4.7.0-"), None);
        assert_eq!(prerelease("none"), None);

        assert!(!same_version("4.7.0-rc.1", "4.7.0", VersionMatch::Exact));
        assert!(!same_version("4.7.0", "4.7.0-rc.1", VersionMatch::Exact));
        assert!(!same_version(
            "4.7.0-rc.1",
            "4.7.0-rc.2",
            VersionMatch::Exact
        ));
        assert!(same_version(
            "v4.7.0-rc.1",
            "quality 4.7.0-rc.1",
            VersionMatch::Exact
        ));
        assert!(same_version("4.7.0+a", "4.7.0+b", VersionMatch::Exact));
        assert!(same_version("4.7.0-rc.1", "4.7.0", VersionMatch::Minor));
        assert!(same_version(
            "rustc 1.92.0 (abc)",
            "1.92.0",
            VersionMatch::Exact
        ));

        assert!(satisfies("4.7.0-rc.1", "4.7"));
        assert!(satisfies("4.7.0-rc.1", "4.7.0-rc.1"));
        assert!(!satisfies("4.7.0", "4.7.0-rc.1"));
        assert!(!satisfies("4.7.0-rc.2", "4.7.0-rc.1"));
    }

    #[test]
    fn an_exact_pin_rejects_a_prerelease() {
        let mut policy = policy();
        let tool = policy
            .tools
            .first_mut()
            .expect("the fixture policy has a tool");
        tool.compare = VersionMatch::Exact;
        tool.version = Some("4.7.0".to_owned());
        let name = tool.name.clone();

        let mut snapshot = local();
        snapshot.tools.insert(name.clone(), "4.7.0-rc.1".to_owned());
        let findings = tool_findings(&policy, Some(&snapshot), None);
        assert!(
            findings
                .iter()
                .any(|finding| finding.code == FindingCode::ToolMismatch),
            "{findings:?}"
        );

        snapshot.tools.insert(name, "4.7.0".to_owned());
        let findings = tool_findings(&policy, Some(&snapshot), None);
        assert!(
            !findings
                .iter()
                .any(|finding| finding.code == FindingCode::ToolMismatch),
            "{findings:?}"
        );
    }

    #[test]
    fn formats_ages() {
        assert_eq!(format_age(59), "0m");
        assert_eq!(format_age(3 * 3600 + 5 * 60), "3h 5m");
        assert_eq!(format_age(50 * 3600), "2d 2h");
    }
}
