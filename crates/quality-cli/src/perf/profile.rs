//! The profile of one check, comparisons between profiles, and their text reports.
//!
//! A profile holds task IDs, names, statuses and timings. It never holds commands,
//! arguments, output, diagnostics or environment values.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{Recording, millis};
use crate::runner::{RunReport, Status};

pub const SCHEMA_VERSION: u8 = 1;
/// Retained profiles keep at most this many tasks and phases, so a file stays small.
pub(super) const MAX_TASKS: usize = 1_000;
const MAX_PHASES: usize = 64;
/// Slowdowns shorter than this are scheduling noise, whatever their percentage.
const NOISE_MS: u64 = 100;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PerfRun {
    pub schema_version: u8,
    pub quality_version: String,
    pub started_at_unix_ms: u64,
    /// The whole profiled command: discovery, scheduling, execution and baseline.
    pub duration_ms: u64,
    /// The runner's share of `duration_ms`.
    pub execution_ms: u64,
    pub status: RunStatus,
    pub scope: Scope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<Budget>,
    pub cache: CacheProfile,
    pub phases: Vec<Phase>,
    pub tasks: Vec<TaskProfile>,
    pub critical_path: CriticalPath,
    pub repeated: Vec<Repeated>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Passed,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Scope {
    /// `full`, or `changed` for a changed-file run.
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_files: Option<usize>,
    pub quick: bool,
    pub strict: bool,
    pub jobs: usize,
    pub cache: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Budget {
    pub budget_ms: u64,
    /// Reaching the budget exactly is a miss, as in `quality ci history`.
    pub exceeded: bool,
    /// Time left, negative when over.
    pub margin_ms: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CacheProfile {
    pub enabled: bool,
    pub hits: usize,
    pub executed: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_rate: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Phase {
    pub name: String,
    pub duration_ms: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    Passed,
    Failed,
    Missing,
    Cached,
    Skipped,
}

impl TaskStatus {
    fn executed(self) -> bool {
        matches!(self, Self::Passed | Self::Failed)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Missing => "missing",
            Self::Cached => "cached",
            Self::Skipped => "skipped",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TaskProfile {
    pub id: String,
    pub name: String,
    pub status: TaskStatus,
    pub duration_ms: u64,
    /// Offsets from the moment the first task could be scheduled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_ms: Option<u64>,
    /// Time spent waiting for dependencies to settle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency_wait_ms: Option<u64>,
    /// Time spent ready, waiting for a free worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_wait_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct CriticalPath {
    /// The sum of task durations along the chain.
    pub duration_ms: u64,
    pub tasks: Vec<String>,
}

/// Executed tasks that ran an identical command in the same directory and environment.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Repeated {
    pub tasks: Vec<String>,
    pub duration_ms: u64,
    /// Combined task time beyond the slowest execution. Some repeats are necessary.
    pub repeated_ms: u64,
}

pub struct Context {
    pub started_at_unix_ms: u64,
    pub duration: Duration,
    pub quick: bool,
    pub strict: bool,
    pub budget: Option<Duration>,
}

fn clamp(value: u128) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

pub fn build(recording: &Recording, report: &RunReport, passed: bool, context: Context) -> PerfRun {
    let origin = recording
        .tasks
        .values()
        .filter_map(|marks| marks.ready.or(marks.started).or(marks.finished))
        .min();
    let offset = |at: Option<Duration>| {
        at.zip(origin)
            .map(|(at, origin)| millis(at.saturating_sub(origin)))
    };
    let mut tasks: Vec<TaskProfile> = report
        .results
        .iter()
        .map(|result| {
            let marks = recording.tasks.get(&result.tool);
            let status = if result.cached {
                TaskStatus::Cached
            } else {
                match result.status {
                    Status::Passed => TaskStatus::Passed,
                    Status::Failed => TaskStatus::Failed,
                    Status::Missing => TaskStatus::Missing,
                }
            };
            let duration_ms = clamp(result.duration_ms);
            let start_ms = marks.and_then(|marks| offset(marks.started));
            let ready_ms = marks.and_then(|marks| offset(marks.ready.or(marks.started)));
            TaskProfile {
                id: result.tool.clone(),
                name: result.name.clone(),
                status,
                duration_ms,
                start_ms,
                finish_ms: marks
                    .and_then(|marks| offset(marks.finished))
                    .or_else(|| start_ms.map(|start| start.saturating_add(duration_ms))),
                dependency_wait_ms: ready_ms,
                queue_wait_ms: start_ms
                    .zip(ready_ms)
                    .map(|(start, ready)| start.saturating_sub(ready)),
                depends_on: marks
                    .map(|marks| marks.dependencies.clone())
                    .unwrap_or_default(),
            }
        })
        .collect();
    tasks.extend(report.skipped.iter().map(|skipped| {
        TaskProfile {
            id: skipped.tool.clone(),
            name: skipped.name.clone(),
            status: TaskStatus::Skipped,
            duration_ms: 0,
            start_ms: None,
            finish_ms: None,
            dependency_wait_ms: None,
            queue_wait_ms: None,
            depends_on: recording
                .tasks
                .get(&skipped.tool)
                .map(|marks| marks.dependencies.clone())
                .unwrap_or_default(),
        }
    }));
    tasks.sort_by(|left, right| left.id.cmp(&right.id));
    tasks.dedup_by(|right, left| right.id == left.id);

    let critical_path = critical_path(&tasks);
    let repeated = repeated(recording, &tasks);
    let hits = count(&tasks, |status| status == TaskStatus::Cached);
    let executed = count(&tasks, TaskStatus::executed);
    let duration_ms = millis(context.duration);
    let mut phases: Vec<Phase> = Vec::new();
    for &(name, duration) in &recording.phases {
        let has_room = phases.len() < MAX_PHASES;
        match phases.iter_mut().find(|phase| phase.name == name) {
            Some(phase) => phase.duration_ms = phase.duration_ms.saturating_add(millis(duration)),
            None if has_room => phases.push(Phase {
                name: name.to_owned(),
                duration_ms: millis(duration),
            }),
            None => {}
        }
    }
    let scope = report.scope.as_ref();
    PerfRun {
        schema_version: SCHEMA_VERSION,
        quality_version: env!("CARGO_PKG_VERSION").to_owned(),
        started_at_unix_ms: context.started_at_unix_ms,
        duration_ms,
        execution_ms: clamp(report.duration_ms),
        status: if passed {
            RunStatus::Passed
        } else {
            RunStatus::Failed
        },
        scope: Scope {
            mode: scope
                .and_then(|scope| scope.mode)
                .unwrap_or("full")
                .to_owned(),
            changed_files: scope.and_then(|scope| scope.files),
            quick: context.quick,
            strict: context.strict,
            jobs: report.execution.settings.jobs,
            cache: report.execution.settings.cache,
        },
        budget: context.budget.map(|budget| {
            let budget_ms = millis(budget);
            Budget {
                budget_ms,
                exceeded: duration_ms >= budget_ms,
                margin_ms: signed_delta(duration_ms, budget_ms),
            }
        }),
        cache: CacheProfile {
            enabled: report.execution.settings.cache,
            hits,
            executed,
            hit_rate: (hits + executed > 0).then(|| hits as f64 / (hits + executed) as f64),
        },
        phases,
        tasks,
        critical_path,
        repeated,
    }
}

fn count(tasks: &[TaskProfile], matches: impl Fn(TaskStatus) -> bool) -> usize {
    tasks.iter().filter(|task| matches(task.status)).count()
}

/// The chain that decided when the run ended: from the task that finished last, follow
/// the dependency that settled last. Without scheduling marks, the slowest task.
fn critical_path(tasks: &[TaskProfile]) -> CriticalPath {
    let by_id: BTreeMap<&str, &TaskProfile> =
        tasks.iter().map(|task| (task.id.as_str(), task)).collect();
    // `max_by_key` keeps the last maximum, so search in reverse to keep the first ID on ties.
    let mut current = tasks
        .iter()
        .rev()
        .filter(|task| task.finish_ms.is_some())
        .max_by_key(|task| task.finish_ms)
        .or_else(|| {
            tasks
                .iter()
                .rev()
                .filter(|task| task.status != TaskStatus::Skipped)
                .max_by_key(|task| task.duration_ms)
        });
    let mut path = CriticalPath::default();
    let mut visited = BTreeSet::new();
    while let Some(task) = current {
        if !visited.insert(task.id.as_str()) {
            break;
        }
        path.tasks.push(task.id.clone());
        path.duration_ms = path.duration_ms.saturating_add(task.duration_ms);
        current = task
            .depends_on
            .iter()
            .rev()
            .filter_map(|id| by_id.get(id.as_str()).copied())
            .filter(|dependency| dependency.finish_ms.is_some())
            .max_by_key(|dependency| dependency.finish_ms);
    }
    path.tasks.reverse();
    path
}

fn repeated(recording: &Recording, tasks: &[TaskProfile]) -> Vec<Repeated> {
    let mut groups = BTreeMap::<usize, Vec<&TaskProfile>>::new();
    for task in tasks.iter().filter(|task| task.status.executed()) {
        if let Some(identity) = recording
            .tasks
            .get(&task.id)
            .and_then(|marks| marks.identity)
        {
            groups.entry(identity).or_default().push(task);
        }
    }
    let mut repeated: Vec<Repeated> = groups
        .into_values()
        .filter(|group| group.len() > 1)
        .map(|group| {
            let duration_ms = group.iter().map(|task| task.duration_ms).sum::<u64>();
            let slowest = group.iter().map(|task| task.duration_ms).max().unwrap_or(0);
            Repeated {
                tasks: group.iter().map(|task| task.id.clone()).collect(),
                duration_ms,
                repeated_ms: duration_ms - slowest,
            }
        })
        .collect();
    repeated.sort_by(|left, right| {
        right
            .repeated_ms
            .cmp(&left.repeated_ms)
            .then_with(|| left.tasks.cmp(&right.tasks))
    });
    repeated
}

fn signed_delta(from: u64, to: u64) -> i64 {
    if to >= from {
        i64::try_from(to - from).unwrap_or(i64::MAX)
    } else {
        -i64::try_from(from - to).unwrap_or(i64::MAX)
    }
}

/// Profiles compare when they selected the same work: the same mode and the same tasks
/// that were not skipped. A cache hit stays comparable, since a lost hit is a regression.
pub fn comparable(left: &PerfRun, right: &PerfRun) -> bool {
    let selected = |run: &PerfRun| {
        (
            run.scope.mode.clone(),
            run.scope.quick,
            run.tasks
                .iter()
                .filter(|task| task.status != TaskStatus::Skipped)
                .map(|task| task.id.clone())
                .collect::<Vec<_>>(),
        )
    };
    selected(left) == selected(right)
}

#[derive(Clone, Debug, Serialize)]
pub struct HistoryEntry<'a> {
    pub id: &'a str,
    pub started_at_unix_ms: u64,
    pub duration_ms: u64,
    pub status: RunStatus,
    pub mode: &'a str,
    pub tasks: usize,
    pub cache_hits: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget_exceeded: Option<bool>,
}

pub fn entry<'a>(id: &'a str, run: &'a PerfRun) -> HistoryEntry<'a> {
    HistoryEntry {
        id,
        started_at_unix_ms: run.started_at_unix_ms,
        duration_ms: run.duration_ms,
        status: run.status,
        mode: &run.scope.mode,
        tasks: run.tasks.len(),
        cache_hits: run.cache.hits,
        budget_exceeded: run.budget.as_ref().map(|budget| budget.exceeded),
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PerfComparison {
    pub schema_version: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    pub base_duration_ms: u64,
    pub head_duration_ms: u64,
    pub duration_delta_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_delta_percent: Option<f64>,
    pub threshold_percent: u32,
    pub regressed: bool,
    pub cache_hits_delta: i64,
    pub tasks: Vec<TaskDelta>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaskDelta {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_status: Option<TaskStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_status: Option<TaskStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_ms: Option<u64>,
    /// Present only when both runs executed the task; a cached or skipped run measures nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delta_ms: Option<i64>,
    pub regressed: bool,
}

/// A slowdown counts when it is at least [`NOISE_MS`] and more than `threshold` percent.
fn slower(base: u64, head: u64, threshold: u32) -> bool {
    head.saturating_sub(base) >= NOISE_MS
        && u128::from(head - base) * 100 > u128::from(base) * u128::from(threshold)
}

pub fn compare(
    base: &PerfRun,
    head: &PerfRun,
    ids: (Option<&str>, Option<&str>),
    threshold: u32,
) -> PerfComparison {
    let base_tasks: BTreeMap<&str, &TaskProfile> = base
        .tasks
        .iter()
        .map(|task| (task.id.as_str(), task))
        .collect();
    let head_tasks: BTreeMap<&str, &TaskProfile> = head
        .tasks
        .iter()
        .map(|task| (task.id.as_str(), task))
        .collect();
    let names: BTreeSet<&str> = base_tasks
        .keys()
        .chain(head_tasks.keys())
        .copied()
        .collect();
    let tasks: Vec<TaskDelta> = names
        .into_iter()
        .map(|id| {
            let (before, after) = (base_tasks.get(id), head_tasks.get(id));
            let measured = before
                .zip(after)
                .filter(|(before, after)| before.status.executed() && after.status.executed());
            TaskDelta {
                id: id.to_owned(),
                base_status: before.map(|task| task.status),
                head_status: after.map(|task| task.status),
                base_ms: before.map(|task| task.duration_ms),
                head_ms: after.map(|task| task.duration_ms),
                delta_ms: measured
                    .map(|(before, after)| signed_delta(before.duration_ms, after.duration_ms)),
                regressed: match (before, after) {
                    // A lost cache hit costs the whole run of the task.
                    (Some(before), Some(after)) if before.status == TaskStatus::Cached => {
                        after.status.executed() && after.duration_ms >= NOISE_MS
                    }
                    _ => measured.is_some_and(|(before, after)| {
                        slower(before.duration_ms, after.duration_ms, threshold)
                    }),
                },
            }
        })
        .collect();
    let duration_delta_ms = signed_delta(base.duration_ms, head.duration_ms);
    let hits = |run: &PerfRun| i64::try_from(run.cache.hits).unwrap_or(i64::MAX);
    PerfComparison {
        schema_version: SCHEMA_VERSION,
        base: ids.0.map(str::to_owned),
        head: ids.1.map(str::to_owned),
        base_duration_ms: base.duration_ms,
        head_duration_ms: head.duration_ms,
        duration_delta_ms,
        duration_delta_percent: (base.duration_ms > 0)
            .then_some(duration_delta_ms as f64 / base.duration_ms as f64 * 100.0),
        threshold_percent: threshold,
        regressed: slower(base.duration_ms, head.duration_ms, threshold)
            || tasks.iter().any(|task| task.regressed),
        cache_hits_delta: hits(head) - hits(base),
        tasks,
    }
}

fn seconds(ms: u64) -> String {
    format!("{:.2}s", ms as f64 / 1000.0)
}

fn signed_seconds(ms: i64) -> String {
    format!("{:+.2}s", ms as f64 / 1000.0)
}

fn status_label(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Passed => "passed",
        RunStatus::Failed => "failed",
    }
}

pub fn print_run(run: &PerfRun, id: Option<&str>) {
    println!(
        "Performance profile: {} in {}",
        status_label(run.status),
        seconds(run.duration_ms)
    );
    println!();
    let mode = match run.scope.changed_files {
        Some(files) => format!(
            "{} ({})",
            run.scope.mode,
            crate::term::plural(files, "changed file")
        ),
        None => run.scope.mode.clone(),
    };
    println!(
        "  Check      {}, {}, {} jobs, execution {}",
        crate::term::plural(run.tasks.len(), "task"),
        mode,
        run.scope.jobs,
        seconds(run.execution_ms)
    );
    let failed: Vec<&str> = run
        .tasks
        .iter()
        .filter(|task| {
            matches!(
                task.status,
                TaskStatus::Failed | TaskStatus::Missing | TaskStatus::Skipped
            )
        })
        .map(|task| task.id.as_str())
        .collect();
    if run.status == RunStatus::Failed {
        let tasks = if failed.is_empty() {
            String::new()
        } else {
            format!("{}; ", failed.join(", "))
        };
        println!("  Failed     {tasks}run `quality check` for diagnostics");
    }
    if let Some(budget) = &run.budget {
        let gap = seconds(budget.margin_ms.unsigned_abs());
        let standing = if budget.exceeded {
            format!("over by {gap}")
        } else {
            format!("{gap} left")
        };
        println!("  Budget     {}, {standing}", seconds(budget.budget_ms));
    }
    let cache = match (run.cache.enabled, run.cache.hit_rate) {
        (false, _) => "disabled".to_owned(),
        (true, Some(rate)) => format!(
            "{} of {} reused ({:.0}%)",
            run.cache.hits,
            run.cache.hits + run.cache.executed,
            rate * 100.0
        ),
        (true, None) => "nothing ran".to_owned(),
    };
    println!("  Cache      {cache}");
    if !run.phases.is_empty() {
        let phases: Vec<String> = run
            .phases
            .iter()
            .map(|phase| format!("{} {}", phase.name, seconds(phase.duration_ms)))
            .collect();
        println!("  Phases     {}", phases.join(", "));
    }
    if !run.critical_path.tasks.is_empty() {
        println!(
            "  Critical   {}: {}",
            seconds(run.critical_path.duration_ms),
            run.critical_path.tasks.join(" -> ")
        );
    }
    let mut slowest: Vec<&TaskProfile> = run.tasks.iter().collect();
    slowest.sort_by(|left, right| {
        right
            .duration_ms
            .cmp(&left.duration_ms)
            .then_with(|| left.id.cmp(&right.id))
    });
    if !slowest.is_empty() {
        println!();
        println!("  Slowest tasks");
        for task in slowest.into_iter().take(10) {
            let mut waits = Vec::new();
            if let Some(wait) = task.dependency_wait_ms.filter(|wait| *wait > 0) {
                waits.push(format!("{} for dependencies", seconds(wait)));
            }
            if let Some(wait) = task.queue_wait_ms.filter(|wait| *wait > 0) {
                waits.push(format!("{} for a worker", seconds(wait)));
            }
            let waits = if waits.is_empty() {
                String::new()
            } else {
                format!("  waited {}", waits.join(", "))
            };
            println!(
                "    {:<28} {:>8}  {:<7}{waits}",
                task.id,
                seconds(task.duration_ms),
                task.status.label()
            );
        }
    }
    if !run.repeated.is_empty() {
        println!();
        println!("  Repeated commands");
        for group in &run.repeated {
            println!(
                "    {} run the same command ({} in additional runs)",
                group.tasks.join(", "),
                seconds(group.repeated_ms)
            );
        }
    }
    if let Some(id) = id {
        println!();
        println!("Retained as {id}. Compare runs with `quality perf compare`.");
    }
}

pub fn print_history(runs: &[&super::history::StoredRun]) {
    if runs.is_empty() {
        println!("No retained performance profiles found.");
        return;
    }
    println!("Performance history");
    println!();
    for stored in runs {
        let run = &stored.run;
        let budget = match &run.budget {
            Some(budget) if budget.exceeded => "  over budget",
            Some(_) => "  within budget",
            None => "",
        };
        println!(
            "  {:<22} {:<7} {:>9}  {:<8} {}, {} cached{budget}",
            stored.id,
            status_label(run.status),
            seconds(run.duration_ms),
            run.scope.mode,
            crate::term::plural(run.tasks.len(), "task"),
            run.cache.hits
        );
    }
}

pub fn print_comparison(comparison: &PerfComparison) {
    let title = match (&comparison.base, &comparison.head) {
        (Some(base), Some(head)) => format!("Performance comparison {base} -> {head}"),
        (Some(base), None) => format!("Compared with {base}"),
        _ => "Performance comparison".to_owned(),
    };
    println!("{title}");
    let percent = comparison
        .duration_delta_percent
        .map(|percent| format!(", {percent:+.1}%"))
        .unwrap_or_default();
    println!(
        "  total {} -> {} ({}{percent}){}",
        seconds(comparison.base_duration_ms),
        seconds(comparison.head_duration_ms),
        signed_seconds(comparison.duration_delta_ms),
        if comparison.regressed {
            format!(", regressed beyond {}%", comparison.threshold_percent)
        } else {
            String::new()
        }
    );
    if comparison.cache_hits_delta != 0 {
        println!("  cache hits {:+}", comparison.cache_hits_delta);
    }
    for task in &comparison.tasks {
        let status = |status: Option<TaskStatus>| status.map_or("missing", TaskStatus::label);
        let change = match task.delta_ms {
            Some(delta) => signed_seconds(delta),
            None => format!(
                "{} -> {}",
                status(task.base_status),
                status(task.head_status)
            ),
        };
        let unchanged = match task.delta_ms {
            Some(delta) => delta.unsigned_abs() < NOISE_MS,
            None => task.base_status == task.head_status,
        };
        if unchanged && !task.regressed {
            continue;
        }
        let flag = if task.regressed { "  regressed" } else { "" };
        println!("    {:<28} {change}{flag}", task.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, status: TaskStatus, duration_ms: u64) -> TaskProfile {
        TaskProfile {
            id: id.to_owned(),
            name: id.to_owned(),
            status,
            duration_ms,
            start_ms: None,
            finish_ms: None,
            dependency_wait_ms: None,
            queue_wait_ms: None,
            depends_on: Vec::new(),
        }
    }

    fn timed(id: &str, start: u64, finish: u64, depends_on: &[&str]) -> TaskProfile {
        TaskProfile {
            start_ms: Some(start),
            finish_ms: Some(finish),
            depends_on: depends_on.iter().map(|id| (*id).to_owned()).collect(),
            ..task(id, TaskStatus::Passed, finish - start)
        }
    }

    #[test]
    fn the_critical_path_follows_the_last_settled_dependency() {
        let tasks = [
            timed("build", 0, 400, &[]),
            timed("codegen", 0, 100, &[]),
            timed("lint", 0, 900, &[]),
            timed("test", 400, 1000, &["build", "codegen"]),
            timed("e2e", 1000, 1500, &["test", "missing"]),
        ];
        let path = critical_path(&tasks);
        assert_eq!(path.tasks, ["build", "test", "e2e"]);
        assert_eq!(path.duration_ms, 1500);
        // Without scheduling marks the slowest task stands alone.
        let untimed = [
            task("a", TaskStatus::Passed, 5),
            task("b", TaskStatus::Passed, 9),
        ];
        assert_eq!(critical_path(&untimed).tasks, ["b"]);
    }

    #[test]
    fn slowdowns_need_both_the_threshold_and_the_noise_floor() {
        assert!(!slower(1000, 1099, 0));
        assert!(slower(1000, 1101, 10));
        assert!(!slower(1000, 1100, 10));
        assert!(!slower(10_000, 10_500, 10));
        assert!(slower(0, 150, 10));
        assert!(!slower(500, 100, 10));
    }
}
