//! `quality perf release`: one timeline from a retained pre-push report, GitHub Actions jobs
//! and optional publication jobs.
//!
//! It reads only the files it is given. It never runs commands or contacts GitHub. The report
//! holds job and step names, statuses, identifiers and timings: never commands, output, logs,
//! URLs, runner details or the paths of the supplied files.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::millis;
use crate::cli::CiOutputFormat;
use crate::local_ci::{LEGACY_REPORT_SCHEMA_VERSION, LocalCiStatus, REPORT_SCHEMA_VERSION};
use crate::readiness::parse_timestamp;

pub const SCHEMA_VERSION: u8 = 1;
/// GitHub truncates its timestamps to whole seconds, so a job queued just after the push can
/// carry a second that began before the hook finished.
const CLOCK_TOLERANCE_MS: i64 = 1_000;
const JOBS_HINT: &str = "use `gh api --paginate --slurp repos/OWNER/REPO/actions/runs/RUN_ID/jobs`";

/// What to read. Paths are relative to the project root.
pub struct Inputs<'a> {
    pub pre_push: Option<&'a Path>,
    pub ci: &'a [PathBuf],
    pub publish: &'a [PathBuf],
    pub sha: Option<&'a str>,
    pub budget: Option<Duration>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    PrePush,
    Ci,
    Publish,
}

impl Stage {
    fn label(self) -> &'static str {
        match self {
            Self::PrePush => "pre-push",
            Self::Ci => "CI",
            Self::Publish => "publish",
        }
    }
}

// Only the fields the timeline needs. Commands, output and diagnostics are never read.
#[derive(Debug, Deserialize)]
struct HookReport {
    schema_version: u8,
    hook: String,
    ok: Option<bool>,
    started_at_unix_ms: u128,
    duration_ms: u128,
    status: LocalCiStatus,
    #[serde(default)]
    steps: Vec<HookStep>,
}

#[derive(Debug, Deserialize)]
struct HookStep {
    name: String,
    status: LocalCiStatus,
    duration_ms: u128,
}

/// A job as `gh api repos/OWNER/REPO/actions/runs/RUN_ID/jobs` returns it. Other fields, such
/// as URLs, labels and runner names, are ignored.
#[derive(Clone, Debug, Deserialize, PartialEq)]
struct GithubJob {
    id: u64,
    run_id: u64,
    #[serde(default)]
    run_attempt: Option<u64>,
    name: String,
    status: String,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    head_sha: Option<String>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    started_at: Option<String>,
    #[serde(default)]
    completed_at: Option<String>,
    #[serde(default)]
    steps: Option<Vec<GithubStep>>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct GithubStep {
    name: String,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    started_at: Option<String>,
    #[serde(default)]
    completed_at: Option<String>,
}

/// The jobs of one supplied file, with the `total_count` of every page that carried one.
struct JobsFile {
    jobs: Vec<GithubJob>,
    totals: BTreeSet<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ReleaseTiming {
    pub schema_version: u8,
    /// True when every supplied file is complete, passed and describes the same commit.
    pub verified: bool,
    pub problems: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at_unix_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at_unix_ms: Option<i64>,
    /// From the first start to the last finish. The budget applies to this.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
    /// Time when at least one stage was queued or running; overlaps count once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_ms: Option<u64>,
    /// Gaps with nothing queued or running, such as waiting for a publication workflow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_ms: Option<u64>,
    /// The most jobs that ran at the same moment, across CI and publication.
    pub peak_concurrency: usize,
    pub stages: Vec<StageTiming>,
    pub jobs: Vec<JobTiming>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finishing_job: Option<JobRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget: Option<ReleaseBudget>,
}

#[derive(Clone, Debug, Serialize)]
pub struct StageTiming {
    pub stage: Stage,
    pub started_at_unix_ms: i64,
    pub finished_at_unix_ms: i64,
    pub wall_ms: u64,
    /// Queued or running time of the stage; overlapping jobs count once.
    pub active_ms: u64,
    /// Executed jobs, or 1 for the pre-push hook.
    pub jobs: usize,
    pub skipped_jobs: usize,
    /// Summed running time of the jobs, which exceeds `active_ms` when jobs overlap.
    pub runner_ms: u64,
    /// Over the jobs with a known queue time; absent when none has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_ms_max: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_ms_total: Option<u64>,
    /// Executed jobs without a usable `created_at`, whose queue time is unknown.
    pub queue_unknown_jobs: usize,
    pub peak_concurrency: usize,
    /// The slowest pre-push step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slowest_step: Option<StepTiming>,
    /// The CI or publication job that ran longest, with its slowest step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub longest_job: Option<JobRef>,
}

#[derive(Clone, Debug, Serialize)]
pub struct JobTiming {
    pub stage: Stage,
    pub run_id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_attempt: Option<u64>,
    pub id: u64,
    pub name: String,
    pub conclusion: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Offsets from the start of the release: when the job was queued and when it finished.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct StepTiming {
    pub name: String,
    pub duration_ms: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct JobRef {
    pub stage: Stage,
    pub id: u64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slowest_step: Option<StepTiming>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ReleaseBudget {
    pub budget_ms: u64,
    /// Only a verified release counts; an unverified one cannot pass the budget.
    pub counted: bool,
    /// Reaching the budget exactly is a miss, as in `quality perf check`.
    pub exceeded: bool,
    /// Time left, negative when over.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin_ms: Option<i64>,
}

impl ReleaseTiming {
    /// Verified and, with a budget, within it.
    pub fn ok(&self) -> bool {
        self.verified
            && self
                .budget
                .as_ref()
                .is_none_or(|budget| budget.counted && !budget.exceeded)
    }
}

pub fn run(root: &Path, inputs: &Inputs<'_>, format: CiOutputFormat) -> Result<bool> {
    let sha = inputs.sha.map(normalize_sha).transpose()?;
    let hook = inputs
        .pre_push
        .map(|path| {
            let path = root.join(path);
            let text = read(&path)?;
            serde_json::from_str::<HookReport>(&text).with_context(|| {
                format!(
                    "{} is not a Quality hook report; use `quality ci show latest --hook pre-push --format json`",
                    path.display()
                )
            })
        })
        .transpose()?;
    let mut files = Vec::new();
    for (stage, paths) in [(Stage::Ci, inputs.ci), (Stage::Publish, inputs.publish)] {
        for (index, path) in paths.iter().enumerate() {
            let path = root.join(path);
            let file = parse_jobs(&read(&path)?)
                .with_context(|| format!("could not read the jobs in {}", path.display()))?;
            files.push((stage, index + 1, file));
        }
    }
    let timing = build(hook.as_ref(), &files, sha.as_deref(), inputs.budget);
    let ok = timing.ok();
    match format {
        CiOutputFormat::Json => println!(
            "{}",
            serde_json::to_string_pretty(&crate::output::Outcome::new(ok, &timing))?
        ),
        CiOutputFormat::Pretty => print(&timing),
    }
    Ok(ok)
}

fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))
}

fn normalize_sha(text: &str) -> Result<String> {
    let sha = text.trim().to_ascii_lowercase();
    anyhow::ensure!(
        (7..=64).contains(&sha.len()) && sha.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "--sha must be a commit hash of at least 7 hexadecimal characters"
    );
    Ok(sha)
}

/// Reads one response, the pages that `--paginate` prints one after another, the array that
/// `--slurp` makes of them, or a bare array of jobs.
fn parse_jobs(text: &str) -> Result<JobsFile> {
    let mut file = JobsFile {
        jobs: Vec::new(),
        totals: BTreeSet::new(),
    };
    let mut documents = 0;
    for value in serde_json::Deserializer::from_str(text).into_iter::<Value>() {
        let value = value.context("the file is not valid JSON")?;
        documents += 1;
        match value {
            Value::Array(items)
                if !items.is_empty() && items.iter().all(|item| item.get("jobs").is_some()) =>
            {
                for page in items {
                    collect_page(page, &mut file)?;
                }
            }
            Value::Array(items) => file.jobs.extend(jobs(Value::Array(items))?),
            page => collect_page(page, &mut file)?,
        }
    }
    anyhow::ensure!(documents > 0, "the file is empty; {JOBS_HINT}");
    Ok(file)
}

fn collect_page(page: Value, file: &mut JobsFile) -> Result<()> {
    let Value::Object(mut page) = page else {
        bail!("expected a GitHub Actions jobs response; {JOBS_HINT}");
    };
    let Some(list) = page.remove("jobs") else {
        bail!("expected a GitHub Actions jobs response with `jobs`; {JOBS_HINT}");
    };
    if let Some(total) = page.get("total_count") {
        file.totals
            .insert(total.as_u64().context("`total_count` is not a count")?);
    }
    file.jobs.extend(jobs(list)?);
    Ok(())
}

fn jobs(list: Value) -> Result<Vec<GithubJob>> {
    serde_json::from_value(list).context("`jobs` is not a list of GitHub Actions jobs")
}

/// A job with parsed times, in Unix milliseconds.
struct Job<'a> {
    stage: Stage,
    job: &'a GithubJob,
    executed: bool,
    /// When the job entered the timeline: a usable `created_at`, otherwise `started_at`.
    queued: Option<i64>,
    /// Queue time, known only with a `created_at` no later than `started_at`.
    queue_ms: Option<u64>,
    started: Option<i64>,
    completed: Option<i64>,
}

impl Job<'_> {
    fn duration_ms(&self) -> Option<u64> {
        self.started
            .zip(self.completed)
            .filter(|_| self.executed)
            .map(|(started, completed)| span(started, completed))
    }

    fn reference(&self) -> JobRef {
        JobRef {
            stage: self.stage,
            id: self.job.id,
            name: self.job.name.clone(),
            duration_ms: self.duration_ms(),
            slowest_step: slowest_github_step(self.job),
        }
    }
}

fn timestamp(text: Option<&str>) -> Option<i64> {
    text.and_then(|text| parse_timestamp(text).ok())
        .and_then(|seconds| seconds.checked_mul(1000))
}

fn build(
    hook: Option<&HookReport>,
    files: &[(Stage, usize, JobsFile)],
    sha: Option<&str>,
    budget: Option<Duration>,
) -> ReleaseTiming {
    let mut problems = Vec::new();
    let mut intervals: Vec<(Stage, i64, i64)> = Vec::new();
    let mut stages = Vec::new();

    let mut hook_end = None;
    if let Some(hook) = hook {
        verify_hook(hook, &mut problems);
        let start = i64::try_from(hook.started_at_unix_ms).ok();
        let end = start
            .zip(i64::try_from(hook.duration_ms).ok())
            .and_then(|(start, duration)| start.checked_add(duration));
        match start.zip(end) {
            Some((start, end)) => {
                hook_end = Some(end);
                intervals.push((Stage::PrePush, start, end));
                let wall = span(start, end);
                stages.push(StageTiming {
                    stage: Stage::PrePush,
                    started_at_unix_ms: start,
                    finished_at_unix_ms: end,
                    wall_ms: wall,
                    active_ms: wall,
                    jobs: 1,
                    skipped_jobs: 0,
                    runner_ms: wall,
                    queue_ms_max: None,
                    queue_ms_total: None,
                    queue_unknown_jobs: 0,
                    peak_concurrency: 1,
                    longest_job: None,
                    slowest_step: slowest(
                        hook.steps
                            .iter()
                            .filter(|step| step.status != LocalCiStatus::Skipped)
                            .map(|step| {
                                (
                                    step.name.as_str(),
                                    u64::try_from(step.duration_ms).unwrap_or(u64::MAX),
                                )
                            }),
                    ),
                });
            }
            None => problems.push("the pre-push report has timestamps out of range".to_owned()),
        }
    }

    // Every job once, in file order. A job listed twice must be listed identically.
    let mut seen: BTreeMap<u64, (Stage, &GithubJob)> = BTreeMap::new();
    let mut jobs: Vec<Job<'_>> = Vec::new();
    for (stage, number, file) in files {
        let source = format!("{} file {number}", stage.label());
        let listed = file
            .jobs
            .iter()
            .map(|job| job.id)
            .collect::<BTreeSet<_>>()
            .len();
        let listed = u64::try_from(listed).unwrap_or(u64::MAX);
        match (file.totals.len(), file.totals.first()) {
            (0, _) => {}
            (1, Some(total)) if *total == listed => {}
            (1, Some(total)) => problems.push(format!(
                "{source} lists {listed} of {total} jobs; {JOBS_HINT}"
            )),
            _ => problems.push(format!(
                "{source} mixes pages of different responses; {JOBS_HINT}"
            )),
        }
        if file.jobs.is_empty() {
            problems.push(format!("{source} lists no jobs"));
        }
        for job in &file.jobs {
            if let Some((earlier_stage, earlier)) = seen.get(&job.id) {
                if *earlier_stage != *stage {
                    problems.push(format!(
                        "job `{}` ({}) is supplied as both {} and {}",
                        job.name,
                        job.id,
                        earlier_stage.label(),
                        stage.label()
                    ));
                } else if *earlier != job {
                    problems.push(format!(
                        "job `{}` ({}) is supplied twice with different data",
                        job.name, job.id
                    ));
                }
                continue;
            }
            seen.insert(job.id, (*stage, job));
            jobs.push(verify_job(*stage, job, &mut problems));
        }
    }

    // The same job of one run twice means several attempts were mixed, which counts it twice.
    let mut attempts: BTreeMap<(u64, &str), BTreeSet<Option<u64>>> = BTreeMap::new();
    for job in &jobs {
        attempts
            .entry((job.job.run_id, job.job.name.as_str()))
            .or_default()
            .insert(job.job.run_attempt);
    }
    for ((run_id, name), attempts) in &attempts {
        if attempts.len() > 1 {
            problems.push(format!(
                "run {run_id} lists job `{name}` from several attempts; supply one attempt"
            ));
        }
    }

    if !files.iter().any(|(stage, _, _)| *stage == Stage::Ci) {
        problems.push("no CI jobs were supplied".to_owned());
    } else if !jobs
        .iter()
        .any(|job| job.stage == Stage::Ci && job.executed)
    {
        problems.push("no CI job ran".to_owned());
    }
    // Supplied publication runs that skipped every job published nothing.
    if files.iter().any(|(stage, _, _)| *stage == Stage::Publish)
        && !jobs
            .iter()
            .any(|job| job.stage == Stage::Publish && job.executed)
    {
        problems.push("no publish job ran".to_owned());
    }

    let head_sha = verify_commit(&jobs, sha, &mut problems);

    if let Some(hook_end) = hook_end {
        for job in jobs.iter().filter(|job| job.executed) {
            if job
                .queued
                .is_some_and(|queued| queued + CLOCK_TOLERANCE_MS < hook_end)
            {
                problems.push(format!(
                    "{} job `{}` was queued before the pre-push hook finished; the report belongs to another push",
                    job.stage.label(),
                    job.job.name
                ));
            }
        }
    }

    for job in &jobs {
        if let (true, Some(queued), Some(completed)) = (job.executed, job.queued, job.completed)
            && queued <= completed
        {
            intervals.push((job.stage, queued, completed));
        }
    }
    for stage in [Stage::Ci, Stage::Publish] {
        if let Some(timing) = stage_timing(stage, &jobs, &intervals) {
            stages.push(timing);
        }
    }

    let start = intervals.iter().map(|(_, start, _)| *start).min();
    let end = intervals.iter().map(|(_, _, end)| *end).max();
    let elapsed_ms = start.zip(end).map(|(start, end)| span(start, end));
    let active_ms = (!intervals.is_empty()).then(|| {
        union(
            intervals
                .iter()
                .map(|(_, start, end)| (*start, *end))
                .collect(),
        )
    });
    let running: Vec<(i64, i64)> = jobs
        .iter()
        .filter(|job| job.executed)
        .filter_map(|job| job.started.zip(job.completed))
        .collect();

    let finishing_job = jobs
        .iter()
        .filter(|job| job.executed && job.completed.is_some())
        // `max_by_key` keeps the last maximum, so search in reverse to keep the first on ties.
        .rev()
        .max_by_key(|job| job.completed)
        .map(Job::reference);

    let offset = |at: Option<i64>| at.zip(start).map(|(at, start)| span(start, at));
    let mut timings: Vec<JobTiming> = jobs
        .iter()
        .map(|job| JobTiming {
            stage: job.stage,
            run_id: job.job.run_id,
            run_attempt: job.job.run_attempt,
            id: job.job.id,
            name: job.job.name.clone(),
            conclusion: job
                .job
                .conclusion
                .clone()
                .unwrap_or_else(|| job.job.status.clone()),
            queue_ms: job.queue_ms.filter(|_| job.executed),
            duration_ms: job.duration_ms(),
            start_ms: offset(job.queued.filter(|_| job.executed)),
            finish_ms: offset(job.completed.filter(|_| job.executed)),
        })
        .collect();
    timings.sort_by(|left, right| {
        (
            left.stage,
            left.start_ms.is_none(),
            left.start_ms,
            &left.name,
            left.id,
        )
            .cmp(&(
                right.stage,
                right.start_ms.is_none(),
                right.start_ms,
                &right.name,
                right.id,
            ))
    });

    let verified = problems.is_empty();
    ReleaseTiming {
        schema_version: SCHEMA_VERSION,
        verified,
        problems,
        head_sha,
        started_at_unix_ms: start,
        finished_at_unix_ms: end,
        elapsed_ms,
        active_ms,
        idle_ms: elapsed_ms
            .zip(active_ms)
            .map(|(elapsed, active)| elapsed.saturating_sub(active)),
        peak_concurrency: peak(&running),
        stages,
        jobs: timings,
        finishing_job,
        budget: budget.map(|budget| {
            let budget_ms = millis(budget);
            ReleaseBudget {
                budget_ms,
                counted: verified && elapsed_ms.is_some(),
                exceeded: elapsed_ms.is_none_or(|elapsed| elapsed >= budget_ms),
                margin_ms: elapsed_ms.map(|elapsed| signed_delta(elapsed, budget_ms)),
            }
        }),
    }
}

fn verify_hook(hook: &HookReport, problems: &mut Vec<String>) {
    if hook.schema_version != REPORT_SCHEMA_VERSION
        && hook.schema_version != LEGACY_REPORT_SCHEMA_VERSION
    {
        problems.push(format!(
            "the pre-push report has unsupported schema {}",
            hook.schema_version
        ));
    }
    if hook.hook != "pre-push" {
        problems.push(format!(
            "the hook report is from `{}`, not pre-push",
            hook.hook
        ));
    }
    if hook.ok == Some(false) && hook.status == LocalCiStatus::Passed {
        problems.push("the pre-push report disagrees about its outcome".to_owned());
    }
    match hook.status {
        LocalCiStatus::Failed => problems.push("the pre-push hook failed".to_owned()),
        LocalCiStatus::Skipped => problems.push("the pre-push hook was skipped".to_owned()),
        // A focused `--step` run passes without doing the whole hook's work.
        LocalCiStatus::Passed
            if hook.steps.is_empty()
                || hook
                    .steps
                    .iter()
                    .any(|step| step.status != LocalCiStatus::Passed) =>
        {
            problems.push("the pre-push report is incomplete: not every step ran".to_owned());
        }
        LocalCiStatus::Passed => {}
    }
}

fn verify_job<'a>(stage: Stage, job: &'a GithubJob, problems: &mut Vec<String>) -> Job<'a> {
    let label = format!("{} job `{}` ({})", stage.label(), job.name, job.id);
    let completed_status = job.status == "completed";
    if !completed_status {
        problems.push(format!("{label} is {}, not completed", job.status));
    }
    let skipped = job.conclusion.as_deref() == Some("skipped");
    match job.conclusion.as_deref() {
        Some("success" | "skipped") => {}
        Some(conclusion) => problems.push(format!("{label} concluded {conclusion}")),
        None if completed_status => problems.push(format!("{label} has no conclusion")),
        None => {}
    }
    let executed = !skipped;
    let started = timestamp(job.started_at.as_deref());
    let completed = timestamp(job.completed_at.as_deref());
    // Older GitHub servers have no `created_at`; queue time is then unknown.
    let created = timestamp(job.created_at.as_deref());
    if job.created_at.is_some() && created.is_none() {
        problems.push(format!("{label} has an invalid created_at"));
    }
    if executed && completed_status {
        match (started, completed) {
            (Some(started), Some(completed)) => {
                if completed < started || created.is_some_and(|created| created > started) {
                    problems.push(format!("{label} has timestamps out of order"));
                }
            }
            _ => problems.push(format!("{label} has no valid start and completion times")),
        }
    }
    // A partial re-run can reuse a job with a `created_at` after it started; the timeline then
    // starts at `started_at` and its queue time is unknown rather than negative.
    let created = created.filter(|created| started.is_some_and(|started| *created <= started));
    Job {
        stage,
        job,
        executed,
        queued: created.or(started),
        queue_ms: created
            .zip(started)
            .map(|(created, started)| span(created, started)),
        started,
        completed,
    }
}

/// Every job must name the same commit, and the expected one when `--sha` is given.
fn verify_commit(
    jobs: &[Job<'_>],
    sha: Option<&str>,
    problems: &mut Vec<String>,
) -> Option<String> {
    let mut commits = BTreeSet::new();
    for job in jobs {
        let label = format!(
            "{} job `{}` ({})",
            job.stage.label(),
            job.job.name,
            job.job.id
        );
        match job.job.head_sha.as_deref() {
            // A full SHA-1 or SHA-256 object name.
            Some(head)
                if matches!(head.len(), 40 | 64)
                    && head.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
            {
                commits.insert(head.to_ascii_lowercase());
            }
            None | Some("") => problems.push(format!("{label} names no commit")),
            Some(_) => problems.push(format!("{label} names an invalid commit")),
        }
    }
    if commits.len() > 1 {
        let short: Vec<&str> = commits.iter().map(|sha| short_sha(sha)).collect();
        problems.push(format!(
            "the jobs describe different commits: {}",
            short.join(", ")
        ));
    }
    if let (Some(expected), Some(found)) = (sha, commits.first())
        && !commits.iter().all(|commit| commit.starts_with(expected))
    {
        problems.push(format!(
            "the jobs describe {}, not {}",
            short_sha(found),
            short_sha(expected)
        ));
    }
    if commits.len() == 1 {
        commits.pop_first()
    } else {
        None
    }
}

fn short_sha(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

fn stage_timing(
    stage: Stage,
    jobs: &[Job<'_>],
    intervals: &[(Stage, i64, i64)],
) -> Option<StageTiming> {
    let own: Vec<(i64, i64)> = intervals
        .iter()
        .filter(|(owner, _, _)| *owner == stage)
        .map(|(_, start, end)| (*start, *end))
        .collect();
    let start = own.iter().map(|(start, _)| *start).min()?;
    let end = own.iter().map(|(_, end)| *end).max()?;
    let executed: Vec<&Job<'_>> = jobs
        .iter()
        .filter(|job| job.stage == stage && job.executed)
        .collect();
    let running: Vec<(i64, i64)> = executed
        .iter()
        .filter_map(|job| job.started.zip(job.completed))
        .collect();
    let queues: Vec<u64> = executed.iter().filter_map(|job| job.queue_ms).collect();
    let longest_job = executed
        .iter()
        .filter(|job| job.duration_ms().is_some())
        .rev()
        .max_by_key(|job| job.duration_ms())
        .map(|job| job.reference());
    Some(StageTiming {
        stage,
        started_at_unix_ms: start,
        finished_at_unix_ms: end,
        wall_ms: span(start, end),
        active_ms: union(own),
        jobs: executed.len(),
        skipped_jobs: jobs
            .iter()
            .filter(|job| job.stage == stage && !job.executed)
            .count(),
        runner_ms: running
            .iter()
            .map(|(start, end)| span(*start, *end))
            .fold(0, u64::saturating_add),
        queue_ms_max: queues.iter().copied().max(),
        queue_ms_total: (!queues.is_empty())
            .then(|| queues.iter().copied().fold(0, u64::saturating_add)),
        queue_unknown_jobs: executed.len().saturating_sub(queues.len()),
        peak_concurrency: peak(&running),
        slowest_step: None,
        longest_job,
    })
}

fn slowest_github_step(job: &GithubJob) -> Option<StepTiming> {
    let steps = job.steps.as_deref().unwrap_or_default();
    let timed: Vec<(&str, u64)> = steps
        .iter()
        .filter(|step| step.conclusion.as_deref() != Some("skipped"))
        .filter_map(|step| {
            let started = timestamp(step.started_at.as_deref())?;
            let completed = timestamp(step.completed_at.as_deref())?;
            (completed >= started).then(|| (step.name.as_str(), span(started, completed)))
        })
        .collect();
    slowest(timed.into_iter())
}

/// The longest step; ties keep the earlier one.
fn slowest<'a>(steps: impl DoubleEndedIterator<Item = (&'a str, u64)>) -> Option<StepTiming> {
    steps
        .rev()
        .max_by_key(|(_, duration)| *duration)
        .map(|(name, duration_ms)| StepTiming {
            name: name.to_owned(),
            duration_ms,
        })
}

fn span(start: i64, end: i64) -> u64 {
    u64::try_from(end.saturating_sub(start)).unwrap_or(0)
}

/// The length covered by the intervals; overlapping time counts once.
fn union(mut intervals: Vec<(i64, i64)>) -> u64 {
    intervals.sort_unstable();
    let mut total = 0_u64;
    let mut current: Option<(i64, i64)> = None;
    for (start, end) in intervals {
        current = match current {
            Some((open, close)) if start <= close => Some((open, close.max(end))),
            Some((open, close)) => {
                total = total.saturating_add(span(open, close));
                Some((start, end))
            }
            None => Some((start, end)),
        };
    }
    if let Some((open, close)) = current {
        total = total.saturating_add(span(open, close));
    }
    total
}

/// The most intervals open at one moment. One ending as another starts does not overlap it.
fn peak(intervals: &[(i64, i64)]) -> usize {
    let mut events: Vec<(i64, i8)> = intervals
        .iter()
        .flat_map(|(start, end)| [(*start, 1), (*end, -1)])
        .collect();
    events.sort_unstable();
    let (mut open, mut most) = (0_i64, 0_i64);
    for (_, change) in events {
        open += i64::from(change);
        most = most.max(open);
    }
    usize::try_from(most).unwrap_or(0)
}

fn signed_delta(from: u64, to: u64) -> i64 {
    if to >= from {
        i64::try_from(to - from).unwrap_or(i64::MAX)
    } else {
        -i64::try_from(from - to).unwrap_or(i64::MAX)
    }
}

fn elapsed_time(ms: u64) -> String {
    let hundredths = ms.saturating_add(5) / 10;
    let minutes = hundredths / 6_000;
    let seconds = hundredths / 100 % 60;
    let fraction = hundredths % 100;
    match minutes {
        0 => format!("{seconds}.{fraction:02}s"),
        1..60 => format!("{minutes}m{seconds:02}.{fraction:02}s"),
        _ => format!(
            "{}h{:02}m{seconds:02}.{fraction:02}s",
            minutes / 60,
            minutes % 60
        ),
    }
}

/// `Name 1.00s, slowest step Build 0.80s`.
fn describe(job: &JobRef) -> String {
    let duration = job.duration_ms.map_or_else(String::new, |duration| {
        format!(" {}", elapsed_time(duration))
    });
    let step = job.slowest_step.as_ref().map_or_else(String::new, |step| {
        format!(
            ", slowest step {} {}",
            step.name,
            elapsed_time(step.duration_ms)
        )
    });
    format!("{}{duration}{step}", job.name)
}

fn print(timing: &ReleaseTiming) {
    let elapsed = timing
        .elapsed_ms
        .map_or_else(|| "no timed work".to_owned(), elapsed_time);
    let standing = if timing.verified {
        "verified"
    } else {
        "not verified"
    };
    println!("Release timing: {standing}, {elapsed}");
    println!();
    if let Some(sha) = &timing.head_sha {
        println!("  Commit     {}", short_sha(sha));
    }
    if let (Some(active), Some(idle)) = (timing.active_ms, timing.idle_ms) {
        println!(
            "  Elapsed    {} active, {} idle, peak {} concurrent jobs",
            elapsed_time(active),
            elapsed_time(idle),
            timing.peak_concurrency
        );
    }
    if let Some(budget) = &timing.budget {
        let gap = budget
            .margin_ms
            .map(|margin| elapsed_time(margin.unsigned_abs()));
        let standing = match (budget.counted, budget.exceeded, gap) {
            (false, _, _) => "not counted: the release is not verified".to_owned(),
            (true, true, Some(gap)) => format!("over by {gap}"),
            (true, false, Some(gap)) => format!("{gap} left"),
            (true, _, None) => "not measured".to_owned(),
        };
        println!(
            "  Budget     {}, {standing}",
            elapsed_time(budget.budget_ms)
        );
    }
    for stage in &timing.stages {
        let mut detail = vec![format!("{} wall", elapsed_time(stage.wall_ms))];
        if stage.stage == Stage::PrePush {
            if let Some(step) = &stage.slowest_step {
                detail.push(format!(
                    "slowest step {} {}",
                    step.name,
                    elapsed_time(step.duration_ms)
                ));
            }
        } else {
            let skipped = if stage.skipped_jobs > 0 {
                format!(" ({} skipped)", stage.skipped_jobs)
            } else {
                String::new()
            };
            detail.push(format!(
                "{}{skipped}",
                crate::term::plural(stage.jobs, "job")
            ));
            detail.push(format!("peak {} concurrent", stage.peak_concurrency));
            detail.push(format!("{} runner time", elapsed_time(stage.runner_ms)));
            detail.push(match (stage.queue_ms_max, stage.queue_unknown_jobs) {
                (Some(max), 0) => format!("queued up to {}", elapsed_time(max)),
                (Some(max), unknown) => {
                    format!("queued up to {} ({unknown} unknown)", elapsed_time(max))
                }
                (None, _) => "queue unknown".to_owned(),
            });
        }
        println!("  {:<10} {}", stage.stage.label(), detail.join(", "));
        if let Some(job) = &stage.longest_job {
            println!("  {:<10} longest {}", "", describe(job));
        }
    }
    if let Some(job) = &timing.finishing_job {
        println!("  Finished   {} job {}", job.stage.label(), describe(job));
    }
    if !timing.jobs.is_empty() {
        println!();
        println!("  Jobs");
        for job in &timing.jobs {
            let detail = match (job.start_ms, job.queue_ms, job.duration_ms) {
                (Some(start), queue, Some(duration)) => format!(
                    "+{:<9} queued {:>8}  ran {:>8}",
                    elapsed_time(start),
                    queue.map_or_else(|| "unknown".to_owned(), elapsed_time),
                    elapsed_time(duration)
                ),
                _ => job.conclusion.clone(),
            };
            println!("    {:<8} {:<32} {detail}", job.stage.label(), job.name);
        }
    }
    if !timing.problems.is_empty() {
        println!();
        println!("  Problems");
        for problem in &timing.problems {
            println!("    - {problem}");
        }
    }
}

#[cfg(test)]
mod tests;
