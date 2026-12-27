//! Find flaky tests in recorded results without retrying or changing any of them.
//!
//! A test is flaky when distinct attempts at the same revision, environment, suite,
//! and test both pass and fail. Skipped, cancelled, and infrastructure results stay
//! as evidence but never count as a pass or a failure. Revisions are ordered by their
//! first appearance in the history, which is expected to be chronological.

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
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
struct Evidence {
    attempt: String,
    status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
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
}

#[derive(Debug, PartialEq, Serialize)]
struct Report {
    schema_version: u8,
    passed: bool,
    counts: Counts,
    flaky: Vec<Finding>,
    failures: Vec<Finding>,
    regressions: Vec<Finding>,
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
    counts.tests = groups.len();
    for ((environment, suite, test), by_revision) in groups {
        let mut last: Option<(Verdict, usize)> = None;
        for (revision, attempts) in by_revision {
            let evidence: Vec<Evidence> = attempts.into_values().collect();
            let tally = |status| evidence.iter().filter(|item| item.status == status).count();
            let (passed, failed) = (tally(Status::Passed), tally(Status::Failed));
            counts.results += evidence.len();
            counts.passed += passed;
            counts.failed += failed;
            counts.skipped += tally(Status::Skipped);
            counts.cancelled += tally(Status::Cancelled);
            counts.infra_error += tally(Status::InfraError);
            let verdict = match (passed > 0, failed > 0) {
                (true, true) => Verdict::Flaky,
                (false, true) => Verdict::Failed,
                (true, false) => Verdict::Passed,
                (false, false) => continue,
            };
            let baseline = match last {
                Some((Verdict::Passed, base)) if verdict == Verdict::Failed => {
                    Some(revisions[base].clone())
                }
                _ => None,
            };
            last = Some((verdict, revision));
            if verdict == Verdict::Passed {
                continue;
            }
            let finding = Finding {
                revision: revisions[revision].clone(),
                environment: environment.clone(),
                suite: suite.clone(),
                test: test.clone(),
                passed,
                failed,
                not_counted: evidence.len() - passed - failed,
                failure_rate: rate(failed, passed + failed),
                last_passing_revision: baseline,
                evidence,
            };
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
    Ok(Report {
        schema_version: SCHEMA_VERSION,
        passed: counts.failed == 0 && counts.cancelled == 0 && counts.infra_error == 0,
        counts,
        flaky,
        failures,
        regressions,
    })
}

pub(crate) fn validate(sample: &Sample) -> Result<()> {
    let revision = &sample.revision;
    ensure!(
        matches!(revision.len(), 40 | 64)
            && revision
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "revision must be a full lowercase 40- or 64-character commit SHA"
    );
    for (name, value) in [
        ("environment", &sample.environment),
        ("suite", &sample.suite),
        ("test", &sample.test),
        ("attempt", &sample.attempt),
    ] {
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
    match evidence.duration_ms {
        Some(duration) => format!("{} in {duration} ms", evidence.status.label()),
        None => evidence.status.label().to_owned(),
    }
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
                "  {}::{} [{}] at {}{since}: failed {} of {} counted attempts ({:.1}%)",
                finding.suite,
                finding.test,
                finding.environment,
                short(&finding.revision),
                finding.failed,
                finding.passed + finding.failed,
                finding.failure_rate * 100.0,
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
                .map(|item| match item.duration_ms {
                    Some(duration) => format!("{} ({duration} ms)", item.attempt),
                    None => item.attempt.clone(),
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
        assert_eq!(value["flaky"][0]["evidence"][0]["duration_ms"], 120);
        assert!(value["failures"].as_array().unwrap().is_empty());
        assert!(value["regressions"].as_array().unwrap().is_empty());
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
