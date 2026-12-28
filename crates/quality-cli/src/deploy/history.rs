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
    repository: Option<&str>,
    workflows: &[String],
    limit: u8,
    format: CiOutputFormat,
) -> Result<bool> {
    ensure!(
        !files.is_empty() || !workflows.is_empty(),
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
    if let Some(repository) = repository {
        hosted::collect(root, repository, workflows, limit, &mut samples)?;
    }
    let report = summary(samples)?;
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
