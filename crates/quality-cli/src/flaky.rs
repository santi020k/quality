//! Find flaky tests in recorded results without retrying or changing any of them.
//!
//! A test is flaky when distinct attempts at the same revision, environment, suite,
//! and test both pass and fail. Skipped, cancelled, and infrastructure results stay
//! as evidence but never count as a pass or a failure. Revisions are ordered by their
//! first appearance in the history, which is expected to be chronological.
//!
//! A failed attempt may carry a `cause` recorded by whatever ran it: `assertion`,
//! `timeout`, or `resource_contention`. Quality never guesses a cause from timing or
//! output. A finding is classified as assertion or infrastructure only when every
//! failed attempt in it carries that evidence; otherwise it stays unclassified. A cause
//! explains a failure and never removes it: failed attempts are counted, reported, and
//! fail the check whatever their cause.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::cli::CiOutputFormat;

const SCHEMA_VERSION: u8 = 1;
const MAX_HISTORY_BYTES: u64 = 16 * 1024 * 1024;
const MAX_LABEL_CHARS: usize = 200;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Passed,
    Failed,
    Skipped,
    Cancelled,
    InfraError,
}

impl Status {
    const ALL: [Self; 5] = [
        Self::Failed,
        Self::Passed,
        Self::Skipped,
        Self::Cancelled,
        Self::InfraError,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Cancelled => "cancelled",
            Self::InfraError => "infra_error",
        }
    }
}

/// Why an attempt did not pass, as recorded by the reporter that ran it.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Cause {
    /// The test ran and an assertion or expectation failed.
    Assertion,
    /// The test or its runner exceeded a time limit.
    Timeout,
    /// The test could not get memory, processes, files, ports, or other resources.
    ResourceContention,
}

impl Cause {
    const fn label(self) -> &'static str {
        match self {
            Self::Assertion => "assertion",
            Self::Timeout => "timeout",
            Self::ResourceContention => "resource_contention",
        }
    }
}

/// One result that Quality writes, such as a release validation sample.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Sample {
    pub(crate) revision: String,
    pub(crate) environment: String,
    pub(crate) suite: String,
    pub(crate) test: String,
    pub(crate) attempt: String,
    pub(crate) status: Status,
    #[serde(default)]
    pub(crate) duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cause: Option<Cause>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
struct Evidence {
    attempt: String,
    status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cause: Option<Cause>,
}

/// What the recorded causes of a finding's failed attempts show.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Classification {
    /// Every failed attempt failed an assertion.
    Assertion,
    /// Every failed attempt timed out or lacked resources, or nothing failed and only
    /// infrastructure errors kept the test from passing.
    Infrastructure,
    /// Every failed attempt has a cause, and both kinds occur.
    Mixed,
    /// At least one failed attempt has no recorded cause.
    Unclassified,
}

impl Classification {
    const fn label(self) -> &'static str {
        match self {
            Self::Assertion => "assertion",
            Self::Infrastructure => "infrastructure",
            Self::Mixed => "mixed",
            Self::Unclassified => "unclassified",
        }
    }
}

/// Failed attempts by recorded cause. `infra_error` results are not failed attempts
/// and are counted separately.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
struct Causes {
    assertion: usize,
    timeout: usize,
    resource_contention: usize,
    unclassified: usize,
}

impl Causes {
    fn of(evidence: &[Evidence]) -> Self {
        let mut causes = Self::default();
        for item in evidence.iter().filter(|item| item.status == Status::Failed) {
            match item.cause {
                Some(Cause::Assertion) => causes.assertion += 1,
                Some(Cause::Timeout) => causes.timeout += 1,
                Some(Cause::ResourceContention) => causes.resource_contention += 1,
                None => causes.unclassified += 1,
            }
        }
        causes
    }

    const fn infrastructure(self) -> usize {
        self.timeout + self.resource_contention
    }

    fn add(&mut self, other: Self) {
        self.assertion += other.assertion;
        self.timeout += other.timeout;
        self.resource_contention += other.resource_contention;
        self.unclassified += other.unclassified;
    }

    const fn classification(self) -> Classification {
        if self.unclassified > 0 {
            Classification::Unclassified
        } else if self.assertion > 0 && self.infrastructure() > 0 {
            Classification::Mixed
        } else if self.assertion > 0 {
            Classification::Assertion
        } else {
            // Either every failure was infrastructure, or nothing failed and the
            // finding exists only because of infrastructure errors.
            Classification::Infrastructure
        }
    }
}

#[derive(Debug, PartialEq, Serialize)]
struct Finding {
    revision: String,
    environment: String,
    suite: String,
    test: String,
    passed: usize,
    failed: usize,
    not_counted: usize,
    /// Failed attempts divided by passed and failed attempts, to four decimals.
    failure_rate: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_passing_revision: Option<String>,
    classification: Classification,
    causes: Causes,
    evidence: Vec<Evidence>,
}

#[derive(Debug, Default, Eq, PartialEq, Serialize)]
struct Counts {
    samples: usize,
    duplicates: usize,
    results: usize,
    tests: usize,
    passed: usize,
    failed: usize,
    skipped: usize,
    cancelled: usize,
    infra_error: usize,
    flaky: usize,
    failures: usize,
    regressions: usize,
    /// Findings in which nothing failed but infrastructure errors kept a test from passing.
    infrastructure: usize,
    /// Every failed attempt, by recorded cause.
    causes: Causes,
}

#[derive(Debug, PartialEq, Serialize)]
struct Report {
    schema_version: u8,
    /// Whether the command succeeded; the same value as `passed`, which stays for existing readers.
    ok: bool,
    passed: bool,
    counts: Counts,
    flaky: Vec<Finding>,
    failures: Vec<Finding>,
    regressions: Vec<Finding>,
    /// Tests at a revision with infrastructure errors and no failed attempt. A test
    /// with any failed attempt appears in `flaky`, `failures`, or `regressions` instead.
    infrastructure: Vec<Finding>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Verdict {
    Passed,
    Failed,
    Flaky,
}

/// Environment, suite, and test: one series of results across revisions.
type Series = (String, String, String);
/// Attempts by name, for each revision in first-appearance order.
type Attempts = BTreeMap<usize, BTreeMap<String, Evidence>>;

/// Reads the history, prints the report, and returns whether no test failed.
pub(crate) fn run(root: &Path, history: &Path, format: CiOutputFormat) -> Result<bool> {
    let path = root.join(history);
    let report = analyze(read_history(&path)?)?;
    match format {
        CiOutputFormat::Json => println!("{}", serde_json::to_string_pretty(&report)?),
        CiOutputFormat::Pretty => print!("{}", render(&report)),
    }
    Ok(report.passed)
}

fn read_history(path: &Path) -> Result<Vec<Sample>> {
    let size = fs::metadata(path)
        .with_context(|| format!("could not read {}", path.display()))?
        .len();
    ensure!(
        size <= MAX_HISTORY_BYTES,
        "{} exceeds the 16 MiB history limit",
        path.display()
    );
    let bytes = fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
    serde_json::from_slice(&bytes)
        .with_context(|| format!("invalid test history in {}", path.display()))
}

fn analyze(samples: Vec<Sample>) -> Result<Report> {
    let mut counts = Counts {
        samples: samples.len(),
        ..Counts::default()
    };
    let mut order: HashMap<String, usize> = HashMap::new();
    let mut revisions: Vec<String> = Vec::new();
    let mut groups: BTreeMap<Series, Attempts> = BTreeMap::new();

    for (index, sample) in samples.into_iter().enumerate() {
        validate(&sample).with_context(|| format!("invalid test history sample {index}"))?;
        let revision = *order.entry(sample.revision.clone()).or_insert_with(|| {
            revisions.push(sample.revision.clone());
            revisions.len() - 1
        });
        let evidence = Evidence {
            attempt: sample.attempt.clone(),
            status: sample.status,
            duration_ms: sample.duration_ms,
            cause: sample.cause,
        };
        let attempts = groups
            .entry((
                sample.environment.clone(),
                sample.suite.clone(),
                sample.test.clone(),
            ))
            .or_default()
            .entry(revision)
            .or_default();
        match attempts.get(&sample.attempt) {
            Some(existing) if *existing == evidence => counts.duplicates += 1,
            Some(existing) => bail!(
                "test history sample {index} conflicts with an earlier result for attempt {:?} of {}::{} in {} at {} ({} versus {})",
                sample.attempt,
                sample.suite,
                sample.test,
                sample.environment,
                sample.revision,
                describe(&evidence),
                describe(existing),
            ),
            None => {
                attempts.insert(sample.attempt, evidence);
            }
        }
    }

    let mut flaky = Vec::new();
    let mut failures = Vec::new();
    let mut regressions = Vec::new();
    let mut infrastructure = Vec::new();
    counts.tests = groups.len();
    for ((environment, suite, test), by_revision) in groups {
        let mut last: Option<(Verdict, usize)> = None;
        for (revision, attempts) in by_revision {
            let evidence: Vec<Evidence> = attempts.into_values().collect();
            let tally = |status| evidence.iter().filter(|item| item.status == status).count();
            let (passed, failed) = (tally(Status::Passed), tally(Status::Failed));
            let infra_error = tally(Status::InfraError);
            let causes = Causes::of(&evidence);
            counts.results += evidence.len();
            counts.passed += passed;
            counts.failed += failed;
            counts.skipped += tally(Status::Skipped);
            counts.cancelled += tally(Status::Cancelled);
            counts.infra_error += infra_error;
            counts.causes.add(causes);
            let finding = |last_passing_revision, evidence: Vec<Evidence>| Finding {
                revision: revisions[revision].clone(),
                environment: environment.clone(),
                suite: suite.clone(),
                test: test.clone(),
                passed,
                failed,
                not_counted: evidence.len() - passed - failed,
                failure_rate: rate(failed, passed + failed),
                last_passing_revision,
                classification: causes.classification(),
                causes,
                evidence,
            };
            if failed == 0 {
                if passed > 0 {
                    last = Some((Verdict::Passed, revision));
                }
                // Nothing failed, so there is no flaky or failing verdict, but an
                // infrastructure error still fails the check and is reported.
                if infra_error > 0 {
                    infrastructure.push(finding(None, evidence));
                }
                continue;
            }
            let verdict = if passed > 0 {
                Verdict::Flaky
            } else {
                Verdict::Failed
            };
            let baseline = match last {
                Some((Verdict::Passed, base)) if verdict == Verdict::Failed => {
                    Some(revisions[base].clone())
                }
                _ => None,
            };
            last = Some((verdict, revision));
            let finding = finding(baseline, evidence);
            match verdict {
                Verdict::Flaky => flaky.push(finding),
                _ if finding.last_passing_revision.is_some() => regressions.push(finding),
                _ => failures.push(finding),
            }
        }
    }
    counts.flaky = flaky.len();
    counts.failures = failures.len();
    counts.regressions = regressions.len();
    counts.infrastructure = infrastructure.len();
    let passed = counts.failed == 0 && counts.cancelled == 0 && counts.infra_error == 0;
    Ok(Report {
        schema_version: SCHEMA_VERSION,
        ok: passed,
        passed,
        counts,
        flaky,
        failures,
        regressions,
        infrastructure,
    })
}

/// Checks a history record: the fields every sample has, and a cause that fits its status.
pub(crate) fn validate(record: &Sample) -> Result<()> {
    validate_fields(
        &record.revision,
        [
            ("environment", &record.environment),
            ("suite", &record.suite),
            ("test", &record.test),
            ("attempt", &record.attempt),
        ],
    )?;
    match (record.status, record.cause) {
        (_, None) | (Status::Failed, Some(_)) => Ok(()),
        (Status::InfraError, Some(Cause::Assertion)) => {
            bail!("an infra_error result cannot have an assertion cause; record it as failed")
        }
        (Status::InfraError, Some(_)) => Ok(()),
        (status, Some(_)) => bail!(
            "cause applies only to failed and infra_error results, not {}",
            status.label()
        ),
    }
}

fn validate_fields(revision: &str, labels: [(&str, &String); 4]) -> Result<()> {
    ensure!(
        matches!(revision.len(), 40 | 64)
            && revision
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "revision must be a full lowercase 40- or 64-character commit SHA"
    );
    for (name, value) in labels {
        ensure!(
            !value.trim().is_empty()
                && value.chars().count() <= MAX_LABEL_CHARS
                && !value.chars().any(char::is_control),
            "{name} must be a non-empty label of at most {MAX_LABEL_CHARS} characters without control characters"
        );
    }
    Ok(())
}

fn rate(failed: usize, counted: usize) -> f64 {
    if counted == 0 {
        return 0.0;
    }
    let basis = u32::try_from(failed * 10_000 / counted).unwrap_or(10_000);
    f64::from(basis) / 10_000.0
}

fn describe(evidence: &Evidence) -> String {
    let mut text = evidence.status.label().to_owned();
    if let Some(cause) = evidence.cause {
        let _ = write!(text, " ({})", cause.label());
    }
    if let Some(duration) = evidence.duration_ms {
        let _ = write!(text, " in {duration} ms");
    }
    text
}

fn plural(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

fn render(report: &Report) -> String {
    let counts = &report.counts;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Flaky test check {}: {}, {}, {} in {} ({}, {} ignored)",
        if report.passed { "passed" } else { "failed" },
        plural(counts.flaky, "flaky test", "flaky tests"),
        plural(counts.failures, "failure", "failures"),
        plural(counts.regressions, "regression", "regressions"),
        plural(counts.tests, "test", "tests"),
        plural(counts.results, "result", "results"),
        plural(counts.duplicates, "duplicate", "duplicates"),
    );
    let _ = writeln!(
        out,
        "Counted: {} passed, {} failed. Not counted: {} skipped, {} cancelled, {} infra_error.",
        counts.passed, counts.failed, counts.skipped, counts.cancelled, counts.infra_error
    );
    if counts.failed > 0 {
        let causes = counts.causes;
        let _ = writeln!(
            out,
            "Failed attempts by recorded cause: {} assertion, {} timeout, {} resource_contention, {} unclassified.",
            causes.assertion, causes.timeout, causes.resource_contention, causes.unclassified
        );
    }
    for (title, findings) in [
        ("Flaky", &report.flaky),
        ("Failures", &report.failures),
        ("Regressions", &report.regressions),
    ] {
        if findings.is_empty() {
            continue;
        }
        let _ = writeln!(out, "\n{title}");
        for finding in findings {
            let since = finding
                .last_passing_revision
                .as_deref()
                .map(|base| format!(" after passing at {}", short(base)))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "  {}::{} [{}] at {}{since}: failed {} of {} counted attempts ({:.1}%), {}",
                finding.suite,
                finding.test,
                finding.environment,
                short(&finding.revision),
                finding.failed,
                finding.passed + finding.failed,
                finding.failure_rate * 100.0,
                finding.classification.label(),
            );
            let _ = writeln!(out, "    {}", evidence_line(&finding.evidence));
        }
    }
    if !report.infrastructure.is_empty() {
        let _ = writeln!(out, "\nInfrastructure");
        for finding in &report.infrastructure {
            let _ = writeln!(
                out,
                "  {}::{} [{}] at {}: {} infra_error, {} passed, no failed attempts",
                finding.suite,
                finding.test,
                finding.environment,
                short(&finding.revision),
                finding
                    .evidence
                    .iter()
                    .filter(|item| item.status == Status::InfraError)
                    .count(),
                finding.passed,
            );
            let _ = writeln!(out, "    {}", evidence_line(&finding.evidence));
        }
    }
    out
}

fn short(revision: &str) -> &str {
    revision.get(..12).unwrap_or(revision)
}

fn evidence_line(evidence: &[Evidence]) -> String {
    Status::ALL
        .into_iter()
        .filter_map(|status| {
            let attempts: Vec<String> = evidence
                .iter()
                .filter(|item| item.status == status)
                .map(|item| {
                    let details: Vec<String> = item
                        .duration_ms
                        .map(|duration| format!("{duration} ms"))
                        .into_iter()
                        .chain(item.cause.map(|cause| cause.label().to_owned()))
                        .collect();
                    if details.is_empty() {
                        item.attempt.clone()
                    } else {
                        format!("{} ({})", item.attempt, details.join(", "))
                    }
                })
                .collect();
            (!attempts.is_empty()).then(|| format!("{}: {}", status.label(), attempts.join(", ")))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn sha(digit: char) -> String {
        digit.to_string().repeat(40)
    }

    fn sample(revision: &str, environment: &str, attempt: &str, status: &str) -> Value {
        json!({
            "revision": revision,
            "environment": environment,
            "suite": "unit",
            "test": "parses",
            "attempt": attempt,
            "status": status,
        })
    }

    fn analyze_values(values: Vec<Value>) -> Result<Report> {
        analyze(serde_json::from_value(Value::Array(values))?)
    }

    #[test]
    fn mixed_attempts_at_one_revision_are_flaky() {
        let a = sha('a');
        let report = analyze_values(vec![
            sample(&a, "linux", "1", "failed"),
            sample(&a, "linux", "2", "passed"),
            sample(&a, "linux", "3", "passed"),
        ])
        .unwrap();
        assert!(!report.passed);
        assert_eq!(report.flaky.len(), 1);
        assert!(report.failures.is_empty() && report.regressions.is_empty());
        let finding = &report.flaky[0];
        assert_eq!((finding.passed, finding.failed), (2, 1));
        assert!((finding.failure_rate - 0.3333).abs() < f64::EPSILON);
        assert_eq!(finding.evidence.len(), 3);
    }

    #[test]
    fn other_results_are_never_counted() {
        let a = sha('a');
        let report = analyze_values(vec![
            sample(&a, "linux", "1", "passed"),
            sample(&a, "linux", "2", "infra_error"),
            sample(&a, "linux", "3", "cancelled"),
            sample(&a, "linux", "4", "skipped"),
        ])
        .unwrap();
        assert!(!report.passed);
        assert!(report.flaky.is_empty());
        assert_eq!(
            (
                report.counts.passed,
                report.counts.failed,
                report.counts.results
            ),
            (1, 0, 4)
        );

        let report = analyze_values(vec![
            sample(&a, "linux", "1", "failed"),
            sample(&a, "linux", "2", "skipped"),
        ])
        .unwrap();
        assert!(report.flaky.is_empty());
        assert_eq!(report.failures[0].not_counted, 1);
        assert!((report.failures[0].failure_rate - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn identical_duplicates_collapse_and_conflicts_are_rejected() {
        let a = sha('a');
        let report = analyze_values(vec![
            sample(&a, "linux", "1", "passed"),
            sample(&a, "linux", "1", "passed"),
        ])
        .unwrap();
        assert_eq!((report.counts.duplicates, report.counts.results), (1, 1));

        let error = analyze_values(vec![
            sample(&a, "linux", "1", "passed"),
            sample(&a, "linux", "1", "failed"),
        ])
        .unwrap_err();
        assert!(error.to_string().contains("conflicts"), "{error:#}");
    }

    #[test]
    fn environments_and_revisions_are_never_mixed() {
        let (a, b) = (sha('a'), sha('b'));
        let report = analyze_values(vec![
            sample(&a, "linux", "1", "passed"),
            sample(&a, "macos", "1", "failed"),
            sample(&b, "windows", "1", "failed"),
            sample(&b, "windows", "2", "failed"),
        ])
        .unwrap();
        assert!(report.flaky.is_empty() && report.regressions.is_empty());
        assert_eq!(report.failures.len(), 2);
        assert!(!report.passed);
    }

    #[test]
    fn a_failure_after_a_passing_revision_is_a_regression() {
        let (a, b, c) = (sha('a'), sha('b'), sha('c'));
        let report = analyze_values(vec![
            sample(&a, "linux", "1", "passed"),
            sample(&b, "linux", "1", "failed"),
            sample(&c, "linux", "1", "failed"),
        ])
        .unwrap();
        assert_eq!(report.regressions.len(), 1);
        assert_eq!(report.regressions[0].revision, b);
        assert_eq!(
            report.regressions[0].last_passing_revision.as_deref(),
            Some(a.as_str())
        );
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].revision, c);
    }

    #[test]
    fn invalid_samples_are_rejected() {
        let error = analyze_values(vec![sample("abc123", "linux", "1", "passed")]).unwrap_err();
        assert!(format!("{error:#}").contains("full lowercase"), "{error:#}");
        let error = analyze_values(vec![sample(&sha('a'), " ", "1", "passed")]).unwrap_err();
        assert!(format!("{error:#}").contains("environment"), "{error:#}");
        assert!(analyze_values(vec![sample(&sha('a'), "linux", "1", "retried")]).is_err());
        let mut extra = sample(&sha('a'), "linux", "1", "passed");
        extra["passed"] = json!(true);
        assert!(analyze_values(vec![extra]).is_err());
    }

    #[test]
    fn reports_render_counts_and_evidence() {
        let a = sha('a');
        let mut timed = sample(&a, "linux", "1", "failed");
        timed["duration_ms"] = json!(120);
        let report = analyze_values(vec![timed, sample(&a, "linux", "2", "passed")]).unwrap();
        let text = render(&report);
        assert!(
            text.starts_with("Flaky test check failed: 1 flaky test,"),
            "{text}"
        );
        assert!(text.contains(
            "unit::parses [linux] at aaaaaaaaaaaa: failed 1 of 2 counted attempts (50.0%)"
        ));
        assert!(text.contains("failed: 1 (120 ms); passed: 2"), "{text}");

        let value = serde_json::to_value(&report).unwrap();
        assert_eq!(value["schema_version"], 1);
        assert_eq!(value["ok"], false);
        assert_eq!(value["ok"], value["passed"]);
        assert_eq!(value["flaky"][0]["evidence"][0]["duration_ms"], 120);
        assert!(value["failures"].as_array().unwrap().is_empty());
        assert!(value["regressions"].as_array().unwrap().is_empty());
    }

    fn caused(revision: &str, attempt: &str, status: &str, cause: &str) -> Value {
        let mut value = sample(revision, "linux", attempt, status);
        value["cause"] = json!(cause);
        value
    }

    #[test]
    fn histories_without_causes_keep_their_verdicts() {
        let (a, b) = (sha('a'), sha('b'));
        let report = analyze_values(vec![
            sample(&a, "linux", "1", "failed"),
            sample(&a, "linux", "2", "passed"),
            sample(&b, "linux", "1", "failed"),
        ])
        .unwrap();
        assert_eq!(
            (report.flaky.len(), report.regressions.len()),
            (1, 0),
            "a flaky revision is not a passing baseline"
        );
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.flaky[0].classification, Classification::Unclassified);
        assert_eq!(report.flaky[0].causes.unclassified, 1);
        assert_eq!(report.counts.causes.unclassified, 2);
        assert!(report.infrastructure.is_empty());
        let value = serde_json::to_value(&report).unwrap();
        assert!(value["flaky"][0]["evidence"][0].get("cause").is_none());
        assert_eq!(value["flaky"][0]["classification"], "unclassified");
    }

    #[test]
    fn infrastructure_failures_are_classified_but_never_dropped() {
        let (a, b) = (sha('a'), sha('b'));
        let report = analyze_values(vec![
            caused(&a, "1", "failed", "timeout"),
            caused(&a, "2", "failed", "resource_contention"),
            sample(&a, "linux", "3", "passed"),
            sample(&b, "linux", "1", "passed"),
        ])
        .unwrap();
        assert!(
            !report.passed,
            "an infrastructure failure still fails the check"
        );
        assert_eq!(report.counts.failed, 2);
        let finding = &report.flaky[0];
        assert_eq!(finding.classification, Classification::Infrastructure);
        assert_eq!(
            (finding.causes.timeout, finding.causes.resource_contention),
            (1, 1)
        );
        assert_eq!((finding.passed, finding.failed), (1, 2));

        let report = analyze_values(vec![
            sample(&a, "linux", "1", "passed"),
            caused(&b, "1", "failed", "timeout"),
        ])
        .unwrap();
        assert_eq!(
            report.regressions.len(),
            1,
            "a cause never hides a regression"
        );
        assert_eq!(
            report.regressions[0].classification,
            Classification::Infrastructure
        );
    }

    #[test]
    fn assertion_and_mixed_failures_are_told_apart() {
        let a = sha('a');
        let report = analyze_values(vec![
            caused(&a, "1", "failed", "assertion"),
            sample(&a, "linux", "2", "passed"),
        ])
        .unwrap();
        assert_eq!(report.flaky[0].classification, Classification::Assertion);

        let report = analyze_values(vec![
            caused(&a, "1", "failed", "assertion"),
            caused(&a, "2", "failed", "timeout"),
        ])
        .unwrap();
        assert_eq!(report.failures[0].classification, Classification::Mixed);

        // One failure without evidence keeps the whole finding unclassified.
        let report = analyze_values(vec![
            caused(&a, "1", "failed", "timeout"),
            sample(&a, "linux", "2", "failed"),
            sample(&a, "linux", "3", "passed"),
        ])
        .unwrap();
        let finding = &report.flaky[0];
        assert_eq!(finding.classification, Classification::Unclassified);
        assert_eq!(
            (finding.causes.timeout, finding.causes.unclassified),
            (1, 1)
        );
        assert_eq!(report.counts.causes.infrastructure(), 1);
    }

    #[test]
    fn infrastructure_errors_without_failures_are_reported() {
        let (a, b) = (sha('a'), sha('b'));
        let report = analyze_values(vec![
            sample(&a, "linux", "1", "passed"),
            caused(&a, "2", "infra_error", "resource_contention"),
            sample(&b, "linux", "1", "infra_error"),
            sample(&b, "macos", "1", "skipped"),
        ])
        .unwrap();
        assert!(!report.passed);
        assert!(report.flaky.is_empty() && report.failures.is_empty());
        assert_eq!(report.counts.infrastructure, 2);
        assert_eq!(report.infrastructure.len(), 2);
        let first = &report.infrastructure[0];
        assert_eq!((first.passed, first.failed, first.not_counted), (1, 0, 1));
        assert_eq!(first.classification, Classification::Infrastructure);
        assert_eq!(
            first.causes,
            Causes::default(),
            "infra_error is not a failed attempt"
        );
        assert_eq!(report.infrastructure[1].revision, b);

        let text = render(&report);
        assert!(text.contains("\nInfrastructure\n"), "{text}");
        assert!(
            text.contains("unit::parses [linux] at aaaaaaaaaaaa: 1 infra_error, 1 passed"),
            "{text}"
        );
        assert!(
            text.contains("infra_error: 2 (resource_contention)"),
            "{text}"
        );
        assert!(!text.contains("by recorded cause"), "{text}");
    }

    #[test]
    fn a_passing_revision_with_an_infrastructure_error_is_still_a_baseline() {
        let (a, b) = (sha('a'), sha('b'));
        let report = analyze_values(vec![
            sample(&a, "linux", "1", "passed"),
            sample(&a, "linux", "2", "infra_error"),
            sample(&b, "linux", "1", "failed"),
        ])
        .unwrap();
        assert_eq!(report.regressions.len(), 1);
        assert_eq!(
            report.regressions[0].last_passing_revision.as_deref(),
            Some(a.as_str())
        );
        assert_eq!(report.infrastructure.len(), 1);
    }

    #[test]
    fn causes_must_fit_the_status() {
        let a = sha('a');
        for status in ["passed", "skipped", "cancelled"] {
            let error = analyze_values(vec![caused(&a, "1", status, "timeout")]).unwrap_err();
            assert!(
                format!("{error:#}").contains("cause applies only"),
                "{error:#}"
            );
        }
        let error = analyze_values(vec![caused(&a, "1", "infra_error", "assertion")]).unwrap_err();
        assert!(
            format!("{error:#}").contains("assertion cause"),
            "{error:#}"
        );
        assert!(analyze_values(vec![caused(&a, "1", "failed", "flaky")]).is_err());
        assert!(analyze_values(vec![caused(&a, "1", "infra_error", "timeout")]).is_ok());
    }

    #[test]
    fn a_different_cause_for_the_same_attempt_conflicts() {
        let a = sha('a');
        let error = analyze_values(vec![
            caused(&a, "1", "failed", "timeout"),
            caused(&a, "1", "failed", "assertion"),
        ])
        .unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("failed (assertion) versus failed (timeout)"),
            "{message}"
        );
        let report = analyze_values(vec![
            caused(&a, "1", "failed", "timeout"),
            caused(&a, "1", "failed", "timeout"),
        ])
        .unwrap();
        assert_eq!(report.counts.duplicates, 1);
    }

    #[test]
    fn causes_render_with_their_evidence() {
        let a = sha('a');
        let mut timed = caused(&a, "1", "failed", "timeout");
        timed["duration_ms"] = json!(30_000);
        let report = analyze_values(vec![timed, sample(&a, "linux", "2", "passed")]).unwrap();
        let text = render(&report);
        assert!(
            text.contains("failed 1 of 2 counted attempts (50.0%), infrastructure"),
            "{text}"
        );
        assert!(
            text.contains("failed: 1 (30000 ms, timeout); passed: 2"),
            "{text}"
        );
        assert!(
            text.contains(
                "Failed attempts by recorded cause: 0 assertion, 1 timeout, 0 resource_contention, 0 unclassified."
            ),
            "{text}"
        );
        let value = serde_json::to_value(&report).unwrap();
        assert_eq!(value["schema_version"], 1);
        assert_eq!(value["flaky"][0]["evidence"][0]["cause"], "timeout");
        assert_eq!(value["flaky"][0]["causes"]["timeout"], 1);
        assert_eq!(value["counts"]["causes"]["timeout"], 1);
        assert!(value["infrastructure"].as_array().unwrap().is_empty());
    }

    #[test]
    fn samples_written_by_quality_remain_valid_history() {
        let sample = Sample {
            revision: sha('a'),
            environment: "linux".to_owned(),
            suite: "unit".to_owned(),
            test: "parses".to_owned(),
            attempt: "1".to_owned(),
            status: Status::InfraError,
            duration_ms: Some(5),
            cause: None,
        };
        validate(&sample).unwrap();
        let history = serde_json::to_vec(&[sample]).unwrap();
        let records: Vec<Sample> = serde_json::from_slice(&history).unwrap();
        let report = analyze(records).unwrap();
        assert_eq!(report.infrastructure.len(), 1);
    }

    #[test]
    fn run_reads_history_relative_to_root() {
        let root = tempfile::tempdir().unwrap();
        let history = vec![sample(&sha('a'), "linux", "1", "passed")];
        fs::write(
            root.path().join("history.json"),
            serde_json::to_vec(&history).unwrap(),
        )
        .unwrap();
        assert!(run(root.path(), Path::new("history.json"), CiOutputFormat::Json).unwrap());
        assert!(
            run(
                root.path(),
                Path::new("missing.json"),
                CiOutputFormat::Pretty
            )
            .is_err()
        );
    }
}
