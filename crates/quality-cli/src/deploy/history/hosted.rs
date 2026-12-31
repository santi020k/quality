use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::{Attempt, Outcome, Sample, Source};

#[derive(Deserialize)]
struct Run {
    id: u64,
    head_sha: String,
    run_attempt: u32,
    #[serde(default)]
    conclusion: Option<String>,
    /// Unix seconds; orders runs across workflows and repositories.
    #[serde(default)]
    created: u64,
}
#[derive(Deserialize)]
struct Step {
    name: String,
    conclusion: Option<String>,
    start: Option<u64>,
    end: Option<u64>,
}
#[derive(Deserialize)]
struct Job {
    /// The API may relabel an inherited job with the new attempt number.
    #[serde(default)]
    attempt: Option<u32>,
    #[serde(default)]
    conclusion: Option<String>,
    start: Option<u64>,
    end: Option<u64>,
    steps: Vec<Step>,
}

const JOBS: &str = r#"[.jobs[]|{attempt:.run_attempt,conclusion,start:(.started_at | if . then fromdateiso8601 else null end),end:(.completed_at | if . then fromdateiso8601 else null end),steps:[.steps[]?|{name,conclusion,start:(.started_at | if . then fromdateiso8601 else null end),end:(.completed_at | if . then fromdateiso8601 else null end)}]}]"#;
const RUNS: &str = "[.workflow_runs[] | {id,head_sha,run_attempt,conclusion,created:(.created_at | if . then fromdateiso8601 else 0 end)}]";

fn query<T: DeserializeOwned>(root: &Path, path: &str, filter: &str) -> Result<T> {
    let result = crate::gh::command(Path::new("gh"), root)
        .args(["api", path, "--jq", filter])
        .output()
        .context("deploy history requires gh with Actions read access")?;
    ensure!(
        result.status.success(),
        "could not read Actions history at {path}"
    );
    Ok(serde_json::from_slice(&result.stdout)?)
}

fn component(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.len() <= 160
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn repository_name(s: &str) -> bool {
    s.split('/').count() == 2 && s.split('/').all(component)
}

fn classify(name: &str) -> Option<&'static str> {
    let s = name.to_ascii_lowercase();
    if s.starts_with("post ") {
        return None;
    }
    if s.contains("playwright install") || s.contains("install playwright browsers") {
        Some("browser-install")
    } else if s.contains("dry-run") || s.contains("bundle without") {
        Some("worker-dry-run")
    } else if matches!(
        s.as_str(),
        "deploy"
            | "publish, verify the live revision and record success"
            | "build, deploy and check the website"
    ) || s.starts_with("deploy ")
        || s.starts_with("deploy, check, and record ")
        || s.starts_with("build and deploy")
        || s.starts_with("run quality deploy run")
        || s.starts_with("request the immutable xcode cloud release")
        || s.starts_with("upload website")
    {
        Some("publish")
    } else if s.starts_with("wait for the documented versions") {
        Some("npm-readiness")
    } else if s.starts_with("verify the release cli") {
        Some("verify-cli")
    } else if s.contains("setup-pnpm")
        || s.contains("setup-node")
        || s.contains("setup-quality")
        || s.contains("rust-toolchain")
        || s.contains("pnpm install")
        || s.contains("set up pnpm workspace")
        || s.starts_with("set up the pnpm workspace")
        || s.starts_with("set up node.js")
        || s.starts_with("install ")
    {
        Some("install")
    } else if s.contains("actions/checkout")
        || s.starts_with("check out ")
        || s.starts_with("checkout ")
    {
        Some("checkout")
    } else if s.starts_with("build and check the website")
        || s.starts_with("verify the production build")
        || s.starts_with("run santi020k/quality/actions/verify-website@")
    {
        Some("site-check")
    } else if s.contains("upload-artifact")
        || s.starts_with("upload ")
        || s.starts_with("transfer ")
    {
        // Generic artifact transfers. Publishing uploads matched above.
        Some("upload")
    } else if s.contains("download-artifact")
        || s.starts_with("download ")
        || s.starts_with("retrieve ")
        || (s.starts_with("restore ") && s.contains("artifact"))
    {
        Some("download")
    } else if s.contains("inspect-metadata")
        || s.contains("inspect the live")
        || (s.starts_with("inspect ") && s.contains("metadata"))
    {
        Some("inspect")
    } else if s.starts_with("build ")
        || s.contains(" run build")
        || (s.starts_with("run pnpm ") && s.ends_with(" build"))
    {
        Some("build")
    } else if s.starts_with("test ") || s.contains(" run test") {
        Some("test")
    } else if s.contains("last deployment")
        || s.contains("last recorded deployment")
        || s.contains("plan deployment")
    {
        Some("plan")
    } else {
        None
    }
}

/// What a failed step means for the deployment. The combined publish step also
/// checks the live revision, so its failures count as publishing failures.
fn failure(name: &str) -> Outcome {
    let s = name.to_ascii_lowercase();
    match classify(name) {
        Some("publish") => Outcome::PublishFailed,
        Some("inspect") => Outcome::MetadataFailed,
        Some("site-check" | "verify-cli" | "npm-readiness" | "worker-dry-run") => {
            Outcome::VerificationFailed
        }
        _ if s.contains("metadata") => Outcome::MetadataFailed,
        _ if s.starts_with("verify ") || s.starts_with("run quality deploy artifact verify") => {
            Outcome::VerificationFailed
        }
        _ => Outcome::Failed,
    }
}

fn concluded(conclusion: Option<&str>) -> bool {
    matches!(conclusion, Some("success" | "skipped" | "neutral"))
}

// A rerun can replace the whole job. Its skipped upload no longer carries
// the earlier success, even though the public build check has now passed.
fn publication_evidence(jobs: &[Job], previously_published: bool) -> bool {
    jobs.iter().flat_map(|job| &job.steps).any(|step| {
        step.conclusion.as_deref() == Some("success")
            && (classify(&step.name) == Some("publish")
                || step.name == "Verify the published revision without another upload"
                || (previously_published
                    && step.name == "Verify the public site serves this build"))
    })
}

/// Record one attempt. Samples come only from jobs this attempt ran itself.
fn append(
    repository: &str,
    workflow: &str,
    target: &str,
    run: &Run,
    attempt: u32,
    jobs: Vec<Job>,
    samples: &mut Vec<Sample>,
) -> Attempt {
    let latest = attempt == run.run_attempt;
    let run_conclusion = run.conclusion.as_deref();
    let passed = if latest {
        run_conclusion == Some("success")
    } else {
        !jobs.is_empty() && jobs.iter().all(|job| concluded(job.conclusion.as_deref()))
    };
    let published = publication_evidence(
        &jobs,
        attempt > 1
            && samples.iter().any(|event| {
                event.attempt < attempt
                    && event.phase == "publish"
                    && event.passed == Some(true)
                    && event.skip_reason.is_none()
            }),
    );
    let own: Vec<Job> = jobs
        .into_iter()
        .filter(|job| job.attempt.is_none_or(|ran| ran == attempt))
        .collect();
    let cancelled = (latest && run_conclusion == Some("cancelled"))
        || own
            .iter()
            .any(|job| job.conclusion.as_deref() == Some("cancelled"));
    let first_failure = own
        .iter()
        .flat_map(|job| &job.steps)
        .filter(|step| matches!(step.conclusion.as_deref(), Some("failure" | "timed_out")))
        .min_by_key(|step| step.start.unwrap_or(u64::MAX));
    let (outcome, failed_phase) = if passed {
        let quiet = target != "ci" && !published;
        (
            if quiet {
                Outcome::NoOp
            } else {
                Outcome::Passed
            },
            None,
        )
    } else if let Some(step) = first_failure {
        (failure(&step.name), classify(&step.name))
    } else if cancelled {
        (Outcome::Cancelled, None)
    } else {
        (Outcome::Failed, None)
    };

    let base = |phase: &str| Sample {
        repository: repository.into(),
        revision: run.head_sha.clone(),
        workflow: workflow.into(),
        target: Some(target.into()),
        attempt,
        phase: phase.into(),
        ..Sample::default()
    };
    let start = own.iter().filter_map(|j| j.start).min();
    let finish = own.iter().filter_map(|j| j.end).max();
    let mut last = None;
    let mut runner = 0;
    for job in own {
        if let Some((begin, end)) = job.start.zip(job.end) {
            runner += end.saturating_sub(begin);
        }
        for step in job.steps {
            let Some(phase) = classify(&step.name) else {
                continue;
            };
            let passed = step.conclusion.as_deref() == Some("success");
            let skipped = step.conclusion.as_deref() == Some("skipped");
            if phase == "publish" && passed {
                last = last.max(job.end);
            }
            let ms = step
                .start
                .zip(step.end)
                .map(|(a, b)| b.saturating_sub(a) * 1000);
            if ms.is_none() && passed {
                continue;
            }
            samples.push(Sample {
                duration_ms: ms,
                passed: Some(passed),
                skip_reason: skipped.then(|| "skipped".into()),
                ..base(phase)
            });
        }
    }
    let elapsed = if target == "ci" {
        None
    } else {
        start.zip(last).map(|(a, b)| b.saturating_sub(a) * 1000)
    };
    samples.push(Sample {
        duration_ms: Some(runner * 1000),
        passed: Some(passed),
        ..base("runner")
    });
    if target != "ci" {
        samples.push(Sample {
            duration_ms: elapsed,
            passed: Some(passed),
            skip_reason: (passed && elapsed.is_none()).then(|| "no publish step".into()),
            ..base("deployment")
        });
    }
    Attempt {
        repository: repository.into(),
        workflow: workflow.into(),
        target: target.into(),
        run: run.id,
        attempt,
        revision: run.head_sha.clone(),
        outcome,
        failed_phase,
        start,
        end: finish,
    }
}

struct Workflow<'a> {
    repository: &'a str,
    target: &'a str,
    file: &'a str,
}

/// Expand `[OWNER/REPO:]TARGET=FILE.yml` mappings over the requested repositories.
fn workflows<'a>(repositories: &'a [String], mappings: &'a [String]) -> Result<Vec<Workflow<'a>>> {
    let mut names = BTreeSet::new();
    for repository in repositories {
        ensure!(repository_name(repository), "expected OWNER/REPO");
        ensure!(
            names.insert(repository.as_str()),
            "duplicate repository {repository}"
        );
    }
    let mut parsed = Vec::new();
    for mapping in mappings {
        let (scope, pair) = match mapping.split_once(':') {
            Some((scope, pair)) => (Some(scope), pair),
            None => (None, mapping.as_str()),
        };
        let (target, file) = pair
            .split_once('=')
            .context("expected TARGET=WORKFLOW.yml")?;
        ensure!(
            component(target)
                && component(file)
                && (file.ends_with(".yml") || file.ends_with(".yaml")),
            "expected TARGET=WORKFLOW.yml"
        );
        if let Some(scope) = scope {
            ensure!(
                names.contains(scope),
                "workflow {mapping} names a repository that --repository does not list"
            );
        }
        parsed.push((scope, target, file));
    }
    let mut selected = Vec::new();
    for repository in repositories {
        let mut seen = BTreeSet::new();
        for &(scope, target, file) in &parsed {
            if scope.is_some_and(|scope| scope != repository.as_str()) {
                continue;
            }
            ensure!(seen.insert(file), "duplicate workflow");
            selected.push(Workflow {
                repository,
                target,
                file,
            });
        }
        ensure!(!seen.is_empty(), "no workflow for {repository}");
    }
    Ok(selected)
}

/// Oldest first, each run once, keeping only the latest `latest` runs overall.
fn select<'a>(
    mut found: Vec<(&'a Workflow<'a>, Run)>,
    latest: Option<u8>,
) -> Vec<(&'a Workflow<'a>, Run)> {
    found.sort_by_key(|(_, run)| run.created);
    let mut seen = BTreeSet::new();
    found.retain(|(workflow, run)| seen.insert((workflow.repository, run.id)));
    if let Some(latest) = latest {
        let older = found.len().saturating_sub(usize::from(latest));
        found.drain(..older);
    }
    found
}

// GitHub can give copied jobs new IDs and a new run_attempt while retaining
// their original timestamps. Keep the publication evidence, but omit their time.
fn mark_inherited(jobs: &mut [Job], started: u64) {
    for job in jobs {
        if job.start.is_some_and(|time| time < started) {
            job.attempt = Some(0);
        }
    }
}

fn jobs(root: &Path, repository: &str, run: u64, attempt: u32) -> Result<Vec<Job>> {
    let mut jobs = Vec::new();
    for page in 1.. {
        let path = format!(
            "repos/{repository}/actions/runs/{run}/attempts/{attempt}/jobs?per_page=100&page={page}"
        );
        let batch: Vec<Job> = query(root, &path, JOBS)?;
        let done = batch.len() < 100;
        jobs.extend(batch);
        if done {
            break;
        }
    }
    if attempt > 1 {
        let path = format!("repos/{repository}/actions/runs/{run}/attempts/{attempt}");
        let started = query(root, &path, ".run_started_at | fromdateiso8601")?;
        mark_inherited(&mut jobs, started);
    }
    Ok(jobs)
}

pub(super) fn collect(
    root: &Path,
    source: &Source<'_>,
    samples: &mut Vec<Sample>,
    attempts: &mut Vec<Attempt>,
) -> Result<()> {
    let workflows = workflows(source.repositories, source.workflows)?;
    let per_workflow = source
        .limit
        .unwrap_or(if source.latest.is_some() { 100 } else { 10 });
    let mut found = Vec::new();
    for workflow in &workflows {
        let runs: Vec<Run> = query(
            root,
            &format!(
                "repos/{}/actions/workflows/{}/runs?branch=main&status=completed&per_page={per_workflow}",
                workflow.repository, workflow.file
            ),
            RUNS,
        )?;
        found.extend(runs.into_iter().map(|run| (workflow, run)));
    }
    let mut selected = Vec::new();
    for (workflow, run) in select(found, None).into_iter().rev() {
        if source
            .latest
            .is_some_and(|n| selected.len() >= usize::from(n))
        {
            break;
        }
        if source.latest.is_some() && run.conclusion.as_deref() == Some("skipped") {
            continue;
        }
        let mut events = Vec::new();
        let mut group = Vec::new();
        for attempt in 1..=run.run_attempt.max(1) {
            let jobs = jobs(root, workflow.repository, run.id, attempt)?;
            group.push(append(
                workflow.repository,
                workflow.file,
                workflow.target,
                &run,
                attempt,
                jobs,
                &mut events,
            ));
        }
        if source.latest.is_none() || group.iter().any(|a| a.outcome != Outcome::NoOp) {
            selected.push((group, events));
        }
    }
    for (group, events) in selected.into_iter().rev() {
        attempts.extend(group);
        samples.extend(events);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(attempts: u32, conclusion: &str) -> Run {
        Run {
            id: 1,
            head_sha: "a".repeat(40),
            run_attempt: attempts,
            conclusion: Some(conclusion.into()),
            created: 0,
        }
    }

    fn step(name: &str, conclusion: &str) -> Step {
        Step {
            name: name.into(),
            conclusion: Some(conclusion.into()),
            start: Some(4),
            end: Some(6),
        }
    }

    fn job(attempt: u32, conclusion: &str, steps: Vec<Step>) -> Job {
        Job {
            attempt: Some(attempt),
            conclusion: Some(conclusion.into()),
            start: Some(1),
            end: Some(9),
            steps,
        }
    }

    #[test]
    fn recognizes_shared_publish_and_website_verification_steps() {
        let mut samples = Vec::new();
        let job = job(
            1,
            "success",
            vec![
                step(
                    "Run santi020k/quality/actions/verify-website@abc",
                    "success",
                ),
                step(
                    "Publish, verify the live revision and record success",
                    "success",
                ),
            ],
        );
        let attempt = append(
            "a/b",
            "deploy.yml",
            "site",
            &run(1, "success"),
            1,
            vec![job],
            &mut samples,
        );
        assert_eq!(attempt.outcome, Outcome::Passed);
        assert_eq!(samples[0].phase, "site-check");
        assert_eq!(samples[1].phase, "publish");
        let deployment = samples.last().unwrap();
        assert_eq!(deployment.phase, "deployment");
        assert_eq!(deployment.duration_ms, Some(8000));
        assert!(deployment.skip_reason.is_none());
        for name in [
            "Deploy",
            "Deploy, check, and record website",
            "Build, deploy and check the website",
        ] {
            assert_eq!(classify(name), Some("publish"));
        }
        assert_eq!(classify("Report a pending Worker deployment"), None);
    }

    #[test]
    fn excludes_non_deployments_and_counts_parallel_work_separately() {
        let mut out = Vec::new();
        let run = Run {
            head_sha: "b".repeat(40),
            ..run(1, "success")
        };
        let empty = || Job {
            start: Some(3),
            end: Some(15),
            ..job(1, "success", vec![])
        };
        let attempt = append("a/b", "site.yml", "web", &run, 1, vec![empty()], &mut out);
        assert!(out.last().unwrap().skip_reason.is_some());
        assert_eq!(attempt.outcome, Outcome::NoOp);
        let deploy = Step {
            start: Some(8),
            end: Some(14),
            ..step("Deploy site", "success")
        };
        append(
            "a/b",
            "site.yml",
            "web",
            &run,
            1,
            vec![
                empty(),
                Job {
                    steps: vec![deploy],
                    ..empty()
                },
            ],
            &mut out,
        );
        assert_eq!(out.last().unwrap().duration_ms, Some(12000));
        assert_eq!(out[out.len() - 2].duration_ms, Some(24000));
        assert_eq!(
            classify("Run pnpm --filter @org/web exec playwright install chromium"),
            Some("browser-install")
        );
        assert_eq!(classify("Post Run actions/checkout@abc"), None);
        assert!(!component("../other"));
    }

    #[test]
    fn counts_each_attempt_without_jobs_it_inherited() {
        let run = run(2, "success");
        let publish = || job(1, "success", vec![step("Deploy site", "success")]);
        let check = |conclusion: &str| {
            job(
                0,
                conclusion,
                vec![step(
                    "Verify the artifact and current main revision",
                    conclusion,
                )],
            )
        };
        let mut samples = Vec::new();
        let first = append(
            "a/b",
            "site.yml",
            "web",
            &run,
            1,
            vec![
                publish(),
                Job {
                    attempt: Some(1),
                    ..check("failure")
                },
            ],
            &mut samples,
        );
        assert_eq!(first.outcome, Outcome::VerificationFailed);
        assert_eq!(first.failed_phase, None);
        let before = samples.len();
        // The API relabels the earlier publish with attempt 2.
        let mut copied = [Job {
            attempt: Some(2),
            ..publish()
        }];
        mark_inherited(&mut copied, 100);
        assert_eq!(copied[0].attempt, Some(0));
        let second = append(
            "a/b",
            "site.yml",
            "web",
            &run,
            2,
            vec![
                copied.into_iter().next().unwrap(),
                Job {
                    attempt: Some(2),
                    ..check("success")
                },
            ],
            &mut samples,
        );
        assert_eq!(
            second.outcome,
            Outcome::Passed,
            "inherited publish is not a no-op"
        );
        let added = &samples[before..];
        assert!(added.iter().all(|sample| sample.attempt == 2));
        assert!(added.iter().all(|sample| sample.phase != "publish"));
        let runner = added
            .iter()
            .find(|sample| sample.phase == "runner")
            .unwrap();
        assert_eq!(
            runner.duration_ms,
            Some(8000),
            "only the own job is counted"
        );
    }

    #[test]
    fn distinguishes_publish_verification_metadata_and_cancelled_attempts() {
        let attempt = |conclusion: &str, steps: Vec<Step>| {
            let job_conclusion = if conclusion == "cancelled" {
                "cancelled"
            } else {
                "failure"
            };
            append(
                "a/b",
                "site.yml",
                "web",
                &run(1, conclusion),
                1,
                vec![job(1, job_conclusion, steps)],
                &mut Vec::new(),
            )
        };
        let publish = attempt(
            "failure",
            vec![
                step("Build selected site", "success"),
                step(
                    "Publish, verify the live revision and record success",
                    "failure",
                ),
            ],
        );
        assert_eq!(publish.outcome, Outcome::PublishFailed);
        assert_eq!(publish.failed_phase, Some("publish"));
        assert_eq!(
            attempt(
                "failure",
                vec![step("Run ./actions/inspect-metadata", "failure")]
            )
            .outcome,
            Outcome::MetadataFailed
        );
        assert_eq!(
            attempt(
                "failure",
                vec![step("Verify the production build", "failure")]
            )
            .outcome,
            Outcome::VerificationFailed
        );
        assert_eq!(
            attempt("failure", vec![step("Build selected site", "failure")]).outcome,
            Outcome::Failed
        );
        assert_eq!(
            attempt("cancelled", vec![step("Deploy site", "cancelled")]).outcome,
            Outcome::Cancelled
        );
        let ci = append(
            "a/b",
            "ci.yml",
            "ci",
            &run(1, "success"),
            1,
            vec![job(1, "success", vec![])],
            &mut Vec::new(),
        );
        assert_eq!(
            ci.outcome,
            Outcome::Passed,
            "validation runs are never no-ops"
        );
    }

    #[test]
    fn maps_workflows_across_repositories() {
        let repositories = ["a/one".to_owned(), "b/two".to_owned()];
        let mappings = ["ci=ci.yml".to_owned(), "b/two:web=deploy.yml".to_owned()];
        let selected = workflows(&repositories, &mappings).unwrap();
        let pairs: Vec<_> = selected
            .iter()
            .map(|w| (w.repository, w.target, w.file))
            .collect();
        assert_eq!(
            pairs,
            [
                ("a/one", "ci", "ci.yml"),
                ("b/two", "ci", "ci.yml"),
                ("b/two", "web", "deploy.yml")
            ]
        );
        let fails = |repositories: &[&str], mappings: &[&str]| {
            let repositories: Vec<_> = repositories.iter().map(|s| (*s).to_owned()).collect();
            let mappings: Vec<_> = mappings.iter().map(|s| (*s).to_owned()).collect();
            workflows(&repositories, &mappings).is_err()
        };
        assert!(fails(&["a/one"], &["c/three:web=deploy.yml"]));
        assert!(
            fails(&["a/one", "b/two"], &["a/one:ci=ci.yml"]),
            "b/two has none"
        );
        assert!(fails(&["a/one", "a/one"], &["ci=ci.yml"]));
        assert!(fails(&["a/one"], &["ci=ci.yml", "a/one:web=ci.yml"]));
        assert!(fails(&["a"], &["ci=ci.yml"]));
        assert!(fails(&["a/one"], &["ci=../ci.yml"]));
    }

    #[test]
    fn keeps_the_latest_distinct_runs_across_repositories() {
        let one = Workflow {
            repository: "a/one",
            target: "web",
            file: "deploy.yml",
        };
        let two = Workflow {
            repository: "b/two",
            ..one
        };
        let at = |id: u64, created: u64| Run {
            id,
            created,
            ..run(1, "success")
        };
        let found = vec![
            (&one, at(3, 30)),
            (&one, at(1, 10)),
            (&two, at(1, 20)),
            (&two, at(4, 40)),
            (&one, at(3, 30)),
        ];
        fn order(kept: Vec<(&Workflow<'_>, Run)>) -> Vec<String> {
            kept.into_iter()
                .map(|(w, r)| format!("{}#{}", w.repository, r.id))
                .collect()
        }
        assert_eq!(
            order(select(found, Some(3))),
            ["b/two#1", "a/one#3", "b/two#4"]
        );
        let all = vec![(&one, at(2, 20)), (&one, at(1, 10))];
        assert_eq!(order(select(all, None)), ["a/one#1", "a/one#2"]);
    }

    #[test]
    fn a_repeated_live_check_needs_evidence_of_publication_in_this_run() {
        let verify = "Verify the public site serves this build";
        let delivery = |attempt, upload, result| {
            vec![job(
                attempt,
                result,
                vec![
                    step("Deploy to Cloudflare Pages", upload),
                    step(verify, result),
                ],
            )]
        };
        let mut events = Vec::new();
        let run = run(3, "success");
        let mut record = |attempt, upload, result| {
            append(
                "a/b",
                "deploy.yml",
                "site",
                &run,
                attempt,
                delivery(attempt, upload, result),
                &mut events,
            )
            .outcome
        };
        assert_eq!(record(1, "skipped", "success"), Outcome::NoOp);
        assert_eq!(record(2, "success", "failure"), Outcome::VerificationFailed);
        assert_eq!(record(3, "skipped", "success"), Outcome::Passed);
    }

    #[test]
    fn classifies_current_deploy_workflow_labels_by_action() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows");
        for file in [
            "deploy-site.yml",
            "reusable-deploy.yml",
            "reusable-deploy-plan.yml",
        ] {
            let text = std::fs::read_to_string(root.join(file)).unwrap();
            let workflow: yaml_serde::Value = yaml_serde::from_str(&text).unwrap();
            let mut checked = 0;
            for job in workflow["jobs"].as_mapping().unwrap().values() {
                let Some(steps) = job["steps"].as_sequence() else {
                    continue;
                };
                for step in steps {
                    let Some(uses) = step["uses"].as_str() else {
                        continue;
                    };
                    let action = uses.split('@').next().unwrap_or(uses);
                    let phase = match action.rsplit('/').next().unwrap_or(action) {
                        "checkout" => "checkout",
                        "upload-artifact" => "upload",
                        "download-artifact" => "download",
                        "inspect-metadata" => "inspect",
                        "setup-node" | "setup-pnpm" | "setup-quality" | "rust-toolchain" => {
                            "install"
                        }
                        _ => continue,
                    };
                    let label = step["name"].as_str().unwrap_or(uses);
                    assert_eq!(classify(label), Some(phase), "{file}: {label}");
                    assert_eq!(classify(&format!("Post {label}")), None, "{file}: {label}");
                    checked += 1;
                }
            }
            assert!(checked > 0, "{file}: no classified steps");
        }
    }

    #[test]
    fn distinguishes_publishing_from_transfers_and_keeps_older_labels() {
        for (name, phase) in [
            ("Upload website", "publish"),
            ("Deploy to Cloudflare Workers", "publish"),
            ("Run actions/checkout@abc", "checkout"),
            ("Run actions/upload-artifact@abc", "upload"),
            ("Run actions/download-artifact@abc", "download"),
            ("Run ./actions/setup-pnpm", "install"),
            ("Set up pnpm workspace", "install"),
            ("Install lockfile-pinned deploy toolchain", "install"),
            ("Install Playwright browsers", "browser-install"),
            ("Run ./actions/inspect-metadata", "inspect"),
            ("Run pnpm --filter @quality/site build", "build"),
            ("Compare against the last recorded deployment", "plan"),
        ] {
            assert_eq!(classify(name), Some(phase), "{name}");
        }
        assert_eq!(classify("Restore Rust dependency cache"), None);
        assert_eq!(classify("Restore deploy tools"), None);
    }
}
