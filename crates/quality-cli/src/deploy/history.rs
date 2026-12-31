//! Aggregate local phase events and explicitly requested Actions job timings.
//! Never print step names (which may contain commands) or combine different commits.
mod hosted;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::cli::CiOutputFormat;

#[derive(Debug, Default, Deserialize)]
struct Sample {
    phase: String,
    duration_ms: Option<u64>,
    passed: Option<bool>,
    skip_reason: Option<String>,
    target: Option<String>,
    #[serde(default)]
    targets: Vec<String>,
    #[serde(default)]
    repository: String,
    #[serde(default)]
    revision: String,
    #[serde(default)]
    workflow: String,
    #[serde(default)]
    attempt: u32,
    #[serde(default)]
    cache: String,
}

/// Hosted workflow history to read with gh.
pub(super) struct Source<'a> {
    pub(super) repositories: &'a [String],
    pub(super) workflows: &'a [String],
    /// Completed runs to read per workflow.
    pub(super) limit: Option<u8>,
    /// Latest distinct runs to keep across every repository and workflow.
    pub(super) latest: Option<u8>,
}

/// How one attempt of a hosted run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Passed,
    /// Succeeded without publishing, such as when nothing changed.
    NoOp,
    PublishFailed,
    VerificationFailed,
    MetadataFailed,
    Failed,
    Cancelled,
}

impl Outcome {
    const ALL: [Self; 7] = [
        Self::Passed,
        Self::NoOp,
        Self::PublishFailed,
        Self::VerificationFailed,
        Self::MetadataFailed,
        Self::Failed,
        Self::Cancelled,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::NoOp => "no-op",
            Self::PublishFailed => "publish-failed",
            Self::VerificationFailed => "verification-failed",
            Self::MetadataFailed => "metadata-failed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    fn succeeded(self) -> bool {
        self == Self::Passed
    }
}

/// One attempt of a hosted run, timed by the jobs it ran itself.
#[derive(Debug)]
struct Attempt {
    repository: String,
    workflow: String,
    target: String,
    run: u64,
    attempt: u32,
    revision: String,
    outcome: Outcome,
    failed_phase: Option<&'static str>,
    /// Unix seconds.
    start: Option<u64>,
    end: Option<u64>,
}

impl Attempt {
    fn duration_ms(&self) -> Option<u64> {
        self.start
            .zip(self.end)
            .map(|(a, b)| b.saturating_sub(a) * 1000)
    }
}

/// First-attempt and eventual success, outcomes and timing per workflow.
fn runs(attempts: &[Attempt]) -> Value {
    type Runs<'a> = BTreeMap<u64, Vec<&'a Attempt>>;
    let mut groups: BTreeMap<(&str, &str, &str), Runs<'_>> = BTreeMap::new();
    for attempt in attempts {
        groups
            .entry((
                attempt.repository.as_str(),
                attempt.workflow.as_str(),
                attempt.target.as_str(),
            ))
            .or_default()
            .entry(attempt.run)
            .or_default()
            .push(attempt);
    }
    let groups: Vec<_> = groups
        .into_iter()
        .map(|((repository, workflow, target), runs)| {
            let mut outcomes: BTreeMap<_, usize> =
                Outcome::ALL.iter().map(|o| (o.label(), 0)).collect();
            let (mut first, mut eventual, mut retried, mut quiet, mut total) = (0, 0, 0, 0, 0);
            let mut durations = Vec::new();
            let mut to_pass = Vec::new();
            let count = runs.len();
            for mut list in runs.into_values() {
                list.sort_by_key(|a| a.attempt);
                total += list.len();
                for attempt in &list {
                    *outcomes.entry(attempt.outcome.label()).or_default() += 1;
                    durations.extend(attempt.duration_ms());
                }
                let (Some(head), Some(last)) = (list.first(), list.last()) else {
                    continue;
                };
                first += usize::from(head.attempt == 1 && head.outcome.succeeded());
                retried += usize::from(list.len() > 1);
                quiet += usize::from(last.outcome == Outcome::NoOp);
                if last.outcome.succeeded() {
                    eventual += 1;
                    to_pass.extend(
                        head.start
                            .zip(last.end)
                            .map(|(a, b)| b.saturating_sub(a) * 1000),
                    );
                }
            }
            json!({
                "repository": repository, "workflow": workflow, "target": target,
                "runs": count, "attempts": total, "first_attempt_passed": first,
                "eventually_passed": eventual, "retried_runs": retried, "no_op_runs": quiet,
                "outcomes": outcomes, "median_attempt_ms": median(&durations),
                "median_time_to_pass_ms": median(&to_pass)
            })
        })
        .collect();
    json!(groups)
}

fn attempt_list(attempts: &[Attempt]) -> Value {
    attempts
        .iter()
        .map(|a| {
            json!({
                "repository": a.repository, "workflow": a.workflow, "target": a.target,
                "run_id": a.run, "attempt": a.attempt, "revision": a.revision,
                "outcome": a.outcome.label(), "failed_phase": a.failed_phase,
                "duration_ms": a.duration_ms()
            })
        })
        .collect()
}

#[derive(Default)]
struct Series {
    values: Vec<u64>,
    failures: usize,
    skipped: usize,
    retries: usize,
}

fn label(text: &str) -> bool {
    text.len() <= 200 && !text.chars().any(char::is_control)
}

fn summary(mut samples: Vec<Sample>) -> Result<Value> {
    let mut phases = BTreeMap::new();
    let mut work = BTreeMap::new();
    for row in &mut samples {
        ensure!(!row.phase.is_empty() && label(&row.phase), "invalid phase");
        if row.cache.is_empty() {
            "unknown".clone_into(&mut row.cache);
        }
        ensure!(
            matches!(row.cache.as_str(), "hit" | "miss" | "unknown"),
            "invalid cache state"
        );
        let target = row.target.clone().unwrap_or_else(|| row.targets.join(","));
        ensure!(
            [&target, &row.repository, &row.workflow]
                .into_iter()
                .all(|s| label(s)),
            "invalid timing label"
        );
        let series: &mut Series = phases
            .entry((&row.repository, target, &row.phase, &row.cache))
            .or_default();
        if row.skip_reason.is_some() {
            series.skipped += 1;
            continue;
        }
        if row.attempt > 1 {
            series.retries += 1;
        }
        if row.passed == Some(false) {
            series.failures += 1;
            continue;
        }
        let ms = row
            .duration_ms
            .context("successful timing needs duration_ms")?;
        series.values.push(ms);
        if !row.repository.is_empty()
            && !row.workflow.is_empty()
            && row.revision.len() == 40
            && row.revision.bytes().all(|c| c.is_ascii_hexdigit())
            && matches!(
                row.phase.as_str(),
                "build"
                    | "test"
                    | "browser-install"
                    | "install"
                    | "worker-dry-run"
                    | "site-check"
                    | "checkout"
            )
        {
            let workflows: &mut BTreeSet<_> = work
                .entry((&row.repository, &row.revision, &row.phase))
                .or_default();
            workflows.insert(&row.workflow);
        }
    }
    let phases: Vec<_> = phases
        .into_iter()
        .map(|((repository, target, phase, cache), mut series)| {
            let values = &mut series.values;
            let n = values.len();
            let trend = (n >= 20).then(|| {
                json!({
                    "previous_median_ms":median(&values[n-20..n-10]),
                    "recent_median_ms":median(&values[n-10..]),
                })
            });
            let mid = median(values);
            values.sort_unstable();
            let tail = values.get((n * 95).div_ceil(100).saturating_sub(1));
            json!({
                "repository": repository, "target": target, "phase": phase, "cache": cache,
                "passed": n, "skipped": series.skipped, "failed": series.failures,
                "retried_samples": series.retries, "median_ms": mid, "p95_ms": tail, "trend": trend
            })
        })
        .collect();
    let repeats:Vec<_>=work.into_iter().filter(|(_,flows)|flows.len()>1)
        .map(|((repository,revision,phase),workflows)| {
            json!({"repository":repository,"revision":revision,"phase":phase,"workflows":workflows})
        }).collect();
    // The summary only describes timings; reading them is the outcome, so `ok` is always true.
    Ok(json!({"schema_version":1,"ok":true,"phases":phases,"repeated_work":repeats}))
}

fn median(values: &[u64]) -> Option<f64> {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let n = sorted.len();
    (n > 0).then(|| (sorted[(n - 1) / 2] as f64 + sorted[n / 2] as f64) / 2.0)
}

pub(super) fn run(
    root: &Path,
    files: &[PathBuf],
    source: &Source<'_>,
    format: CiOutputFormat,
) -> Result<bool> {
    ensure!(
        !files.is_empty() || !source.workflows.is_empty(),
        "supply JSONL timing files or --repository and --workflow"
    );
    let mut samples = Vec::new();
    for path in files {
        let input = std::fs::File::open(root.join(path))
            .with_context(|| format!("cannot read {}", path.display()))?;
        for (i, line) in BufReader::new(input).lines().enumerate() {
            let text = line?;
            if text.trim().is_empty() {
                continue;
            }
            let event: Sample = serde_json::from_str(&text)
                .with_context(|| format!("invalid timing at {}:{}", path.display(), i + 1))?;
            samples.push(event);
        }
    }
    let hosted = !source.repositories.is_empty();
    let mut attempts = Vec::new();
    if hosted {
        hosted::collect(root, source, &mut samples, &mut attempts)?;
    }
    let mut report = summary(samples)?;
    // Timing files carry no run outcomes, so their report keeps its original shape.
    if hosted {
        report["runs"] = runs(&attempts);
        report["attempts"] = attempt_list(&attempts);
    }
    match format {
        CiOutputFormat::Json => println!("{}", serde_json::to_string_pretty(&report)?),
        CiOutputFormat::Pretty => {
            println!("Deployment history (milliseconds)");
            for item in report["phases"].as_array().into_iter().flatten() {
                println!(
                    "{} {} {} [{}] median {} p95 {} passed {} failed {} skipped {} retries {}",
                    item["repository"],
                    item["target"],
                    item["phase"],
                    item["cache"],
                    item["median_ms"],
                    item["p95_ms"],
                    item["passed"],
                    item["failed"],
                    item["skipped"],
                    item["retried_samples"]
                );
            }
            for item in report["repeated_work"].as_array().into_iter().flatten() {
                println!(
                    "Repeated phase {} on {} {} in {}",
                    item["phase"], item["repository"], item["revision"], item["workflows"]
                );
            }
            for item in report["runs"].as_array().into_iter().flatten() {
                println!(
                    "Runs {} {} ({}): {} runs, {} attempts, first pass {}, eventual pass {}, no-op {}, retried {}, median attempt {} ms, median time to pass {} ms",
                    item["repository"],
                    item["target"],
                    item["workflow"],
                    item["runs"],
                    item["attempts"],
                    item["first_attempt_passed"],
                    item["eventually_passed"],
                    item["no_op_runs"],
                    item["retried_runs"],
                    item["median_attempt_ms"],
                    item["median_time_to_pass_ms"]
                );
                let failures: Vec<_> = Outcome::ALL
                    .iter()
                    .filter(|o| !o.succeeded())
                    .filter_map(|o| {
                        let n = item["outcomes"][o.label()].as_u64().unwrap_or(0);
                        (n > 0).then(|| format!("{} {n}", o.label()))
                    })
                    .collect();
                if !failures.is_empty() {
                    println!("  Failed attempts: {}", failures.join(", "));
                }
            }
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(ms: u64) -> Sample {
        Sample {
            phase: "build".into(),
            workflow: "ci.yml".into(),
            repository: "a/b".into(),
            revision: "a".repeat(40),
            duration_ms: Some(ms),
            ..Sample::default()
        }
    }
    #[test]
    fn failures_skips_and_retries_do_not_distort_comparisons() {
        let mut events = (1..=20).map(sample).collect::<Vec<_>>();
        events.push(Sample {
            passed: Some(false),
            attempt: 2,
            ..sample(500)
        });
        events.push(Sample {
            skip_reason: Some("unchanged".into()),
            ..sample(800)
        });
        events.push(Sample {
            cache: "hit".into(),
            ..sample(1)
        });
        let result = summary(events).unwrap();
        let s = &result["phases"][1];
        assert_eq!(s["median_ms"], 10.5);
        assert_eq!(s["p95_ms"], 19);
        assert_eq!(s["trend"]["recent_median_ms"], 15.5);
        assert_eq!(s["skipped"], 1);
        assert_eq!(s["failed"], 1);
        assert_eq!(s["retried_samples"], 1);
        assert_eq!(result["phases"][0]["passed"], 1);
        assert_eq!(result["schema_version"], 1);
        assert_eq!(result["ok"], true);
    }
    #[test]
    fn counts_first_and_eventual_passes_with_their_timing() {
        let attempt = |run: u64, attempt: u32, outcome: Outcome, start: u64, end: u64| Attempt {
            repository: "a/b".into(),
            workflow: "deploy.yml".into(),
            target: "web".into(),
            run,
            attempt,
            revision: "a".repeat(40),
            outcome,
            failed_phase: None,
            start: Some(start),
            end: Some(end),
        };
        let attempts = [
            attempt(1, 1, Outcome::Passed, 0, 10),
            attempt(2, 1, Outcome::PublishFailed, 100, 104),
            attempt(2, 2, Outcome::Passed, 200, 230),
            attempt(3, 1, Outcome::NoOp, 300, 302),
            attempt(4, 2, Outcome::Cancelled, 410, 411),
            attempt(4, 1, Outcome::VerificationFailed, 400, 406),
            Attempt {
                repository: "c/d".into(),
                ..attempt(1, 1, Outcome::MetadataFailed, 0, 1)
            },
        ];
        let report = runs(&attempts);
        let web = &report[0];
        assert_eq!(web["repository"], "a/b");
        assert_eq!(web["runs"], 4);
        assert_eq!(web["attempts"], 6);
        assert_eq!(web["first_attempt_passed"], 1);
        assert_eq!(web["eventually_passed"], 2);
        assert_eq!(web["retried_runs"], 2);
        assert_eq!(web["no_op_runs"], 1);
        assert_eq!(web["outcomes"]["publish-failed"], 1);
        assert_eq!(web["outcomes"]["verification-failed"], 1);
        assert_eq!(web["outcomes"]["cancelled"], 1);
        assert_eq!(web["outcomes"]["metadata-failed"], 0);
        // Attempts: 10, 4, 30, 2, 1, 6 seconds. Passing runs took 10 and 130 seconds.
        assert_eq!(web["median_attempt_ms"], 5000.0);
        assert_eq!(web["median_time_to_pass_ms"], 70000.0);
        assert_eq!(report[1]["repository"], "c/d");
        assert_eq!(report[1]["eventually_passed"], 0);
        assert_eq!(report[1]["median_time_to_pass_ms"], Value::Null);
        let listed = attempt_list(&attempts[..1]);
        assert_eq!(listed[0]["outcome"], "passed");
        assert_eq!(listed[0]["duration_ms"], 10000);
    }

    #[test]
    fn compares_only_same_revision_work_in_distinct_workflows() {
        let deploy = || Sample {
            workflow: "deploy.yml".into(),
            ..sample(10)
        };
        assert_eq!(
            summary(vec![
                sample(1),
                sample(2),
                Sample {
                    revision: "b".repeat(40),
                    ..deploy()
                },
                Sample {
                    repository: "a/c".into(),
                    ..deploy()
                }
            ])
            .unwrap()["repeated_work"],
            json!([])
        );
        let result = summary(vec![sample(1), deploy()]).unwrap();
        assert_eq!(
            result["repeated_work"][0]["workflows"],
            json!(["ci.yml", "deploy.yml"])
        );
        assert!(
            summary(vec![Sample {
                duration_ms: None,
                ..sample(1)
            }])
            .is_err()
        );
    }
}
