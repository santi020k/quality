//! Retained local CI runs, and comparisons between them.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::step::command_display;
use super::{
    HISTORY_SCHEMA_VERSION, LEGACY_REPORT_SCHEMA_VERSION, LocalCiReport, LocalCiStatus,
    LocalCiStepResult, REPORT_SCHEMA_VERSION, print_report, write_report,
};
use crate::cli::CiOutputFormat;
use crate::config::Config;

const RETAINED_RUNS: usize = 20;

#[derive(Clone, Debug, Serialize)]
pub struct LocalCiHistory {
    pub schema_version: u8,
    pub runs: Vec<LocalCiHistoryEntry>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LocalCiHistoryEntry {
    pub id: String,
    pub hook: String,
    pub started_at_unix_ms: u128,
    pub duration_ms: u128,
    pub status: LocalCiStatus,
    pub steps: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct LocalCiComparison {
    pub schema_version: u8,
    pub base: LocalCiHistoryEntry,
    pub head: LocalCiHistoryEntry,
    pub duration_delta_ms: i128,
    pub duration_delta_percent: Option<f64>,
    pub steps: Vec<LocalCiStepComparison>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LocalCiStepComparison {
    pub name: String,
    pub command: String,
    pub base_duration_ms: Option<u128>,
    pub head_duration_ms: Option<u128>,
    pub duration_delta_ms: Option<i128>,
    pub base_status: Option<LocalCiStatus>,
    pub head_status: Option<LocalCiStatus>,
}

pub fn retain_report(
    root: &Path,
    config: &Config,
    report: &LocalCiReport,
) -> Result<Option<PathBuf>> {
    let Some(directory) = history_directory(root)? else {
        return Ok(None);
    };
    fs::create_dir_all(&directory)
        .with_context(|| format!("could not create {}", directory.display()))?;
    let mut retained = report.clone();
    let configured_steps = config
        .hooks
        .get(&report.hook)
        .map(|hook| hook.steps.as_slice())
        .unwrap_or_default();
    for (index, step) in retained.steps.iter_mut().enumerate() {
        step.output.clear();
        step.output_truncated = false;
        step.diagnostics.clear();
        if let Some(configured) = configured_steps.get(index) {
            step.command = command_display(configured, &[]);
        }
    }
    // Each run stores the same sanitized outcome as latest.json. Runs retained by Quality 4
    // and 5 in report schema 1 are still read below.
    retained.schema_version = REPORT_SCHEMA_VERSION;
    let run_path = write_history_report(&directory, &retained)?;
    write_report(&retained, &directory.join("latest.json"))?;
    prune_history(&directory)?;
    Ok(Some(run_path))
}

pub fn print_history(
    root: &Path,
    hook: Option<&str>,
    limit: usize,
    budget_seconds: Option<u64>,
    format: CiOutputFormat,
) -> Result<()> {
    if budget_seconds.is_some() && matches!(format, CiOutputFormat::Json) {
        anyhow::bail!(
            "`--budget-seconds` only annotates pretty output; omit it with `--format json`, whose schema does not change"
        );
    }
    let runs = read_history(root, hook)?
        .into_iter()
        .take(limit)
        .collect::<Vec<_>>();
    let entries = runs
        .iter()
        .map(|run| history_entry(&run.id, &run.report))
        .collect::<Vec<_>>();
    match format {
        CiOutputFormat::Json => println!(
            "{}",
            serde_json::to_string_pretty(&LocalCiHistory {
                schema_version: HISTORY_SCHEMA_VERSION,
                runs: entries,
            })?
        ),
        CiOutputFormat::Pretty => {
            if entries.is_empty() {
                println!("No retained local CI runs found.");
            } else {
                let budget_ms = budget_seconds.map(|seconds| u128::from(seconds) * 1000);
                match (budget_seconds, hook) {
                    (Some(seconds), Some(hook)) => {
                        println!("Local CI history ({hook}, budget {seconds}s)");
                    }
                    _ => println!("Local CI history"),
                }
                println!();
                let term = crate::term::terminal();
                let mut counts = [0_usize; 3];
                for (entry, run) in entries.into_iter().zip(&runs) {
                    // A person gets each run's mark; pipes keep the columns they always had.
                    let mark = if term.rich {
                        format!("{} ", term.mark(status_mark(entry.status)))
                    } else {
                        String::new()
                    };
                    let line = format!(
                        "  {mark}{:<22} {:<12} {:<8} {:>8.2}s  {}",
                        entry.id,
                        entry.hook,
                        status_label(entry.status),
                        entry.duration_ms as f64 / 1000.0,
                        crate::term::plural(entry.steps, "step")
                    );
                    match budget_ms {
                        None => println!("{line}"),
                        Some(budget_ms) => {
                            let standing = budget_standing(&run.report, budget_ms);
                            counts[match standing {
                                BudgetStanding::Under => 0,
                                BudgetStanding::AtOrOver => 1,
                                BudgetStanding::NotCounted(_) => 2,
                            }] += 1;
                            println!("{line}  {}", budget_note(&run.report, budget_ms, standing));
                        }
                    }
                }
                if budget_ms.is_some() {
                    let [under, over, not_counted] = counts;
                    println!();
                    println!(
                        "  {under} under budget, {over} at or over, {not_counted} not counted (failed, skipped or incomplete)"
                    );
                }
            }
        }
    }
    Ok(())
}

/// Where a retained run stands against a wall-clock budget. Only a complete passing run counts:
/// a failed, skipped or focused run did not do the whole hook's work, so it proves nothing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BudgetStanding {
    /// Strictly less elapsed time than the budget.
    Under,
    AtOrOver,
    NotCounted(&'static str),
}

fn budget_standing(report: &LocalCiReport, budget_ms: u128) -> BudgetStanding {
    match report.status {
        LocalCiStatus::Failed => BudgetStanding::NotCounted("failed"),
        LocalCiStatus::Skipped => BudgetStanding::NotCounted("skipped"),
        // A passed report with no steps did none of the hook's work either.
        LocalCiStatus::Passed
            if report.steps.is_empty()
                || report
                    .steps
                    .iter()
                    .any(|step| step.status != LocalCiStatus::Passed) =>
        {
            BudgetStanding::NotCounted("incomplete")
        }
        LocalCiStatus::Passed if report.duration_ms < budget_ms => BudgetStanding::Under,
        LocalCiStatus::Passed => BudgetStanding::AtOrOver,
    }
}

fn budget_note(report: &LocalCiReport, budget_ms: u128, standing: BudgetStanding) -> String {
    use std::cmp::Ordering;

    let position = report.duration_ms.cmp(&budget_ms);
    let gap = budget_gap(report.duration_ms.abs_diff(budget_ms));
    let margin = match position {
        Ordering::Less => format!("{gap} left"),
        Ordering::Equal => "at budget".to_owned(),
        Ordering::Greater => format!("{gap} over"),
    };
    let note = match (standing, position) {
        (BudgetStanding::NotCounted(reason), _) => format!("not counted ({reason}), {margin}"),
        (_, Ordering::Less) => format!("under budget, {margin}"),
        // Exactly the limit is still a miss; the summary counts it as at or over.
        (_, Ordering::Equal) => margin,
        (_, Ordering::Greater) => format!("over budget by {gap}"),
    };
    match slowest_timed_step(report).filter(|_| position != Ordering::Less) {
        Some(step) => format!(
            "{note}, slowest {} {:.2}s ({:.0}%)",
            step.name,
            step.duration_ms as f64 / 1000.0,
            step.duration_ms as f64 / report.duration_ms as f64 * 100.0
        ),
        None => note,
    }
}

/// A distance from the budget. Differences under 10 ms would round to `0.00s`, so they show
/// in whole milliseconds instead.
fn budget_gap(ms: u128) -> String {
    if ms < 10 {
        format!("{ms}ms")
    } else {
        format!("{:.2}s", ms as f64 / 1000.0)
    }
}

/// The longest step that ran; skipped steps record 0 ms without measuring anything.
/// Ties keep the earlier step: `max_by_key` returns the last maximum, so search in reverse.
fn slowest_timed_step(report: &LocalCiReport) -> Option<&LocalCiStepResult> {
    report
        .steps
        .iter()
        .rev()
        .filter(|step| step.status != LocalCiStatus::Skipped)
        .max_by_key(|step| step.duration_ms)
}

pub fn print_history_run(
    root: &Path,
    hook: Option<&str>,
    selector: &str,
    format: CiOutputFormat,
) -> Result<()> {
    let runs = read_history(root, hook)?;
    let run = select_history_run(&runs, selector)?;
    if matches!(format, CiOutputFormat::Pretty) {
        println!("Retained run {}", run.id);
        println!();
    }
    print_report(&run.report, format)
}

pub fn print_comparison(
    root: &Path,
    hook: Option<&str>,
    base_selector: Option<&str>,
    head_selector: Option<&str>,
    format: CiOutputFormat,
) -> Result<()> {
    let runs = read_history(root, hook)?;
    let head = select_history_run(&runs, head_selector.unwrap_or("latest"))?;
    let base = if let Some(selector) = base_selector {
        select_history_run(&runs, selector)?
    } else {
        previous_history_run(&runs, head)?
    };
    if base.id == head.id {
        anyhow::bail!("comparison requires two different retained runs");
    }
    if base.report.hook != head.report.hook {
        anyhow::bail!(
            "cannot compare hook `{}` with hook `{}`; pass --hook or choose matching runs",
            base.report.hook,
            head.report.hook
        );
    }
    let comparison = compare_runs(base, head);
    match format {
        CiOutputFormat::Json => println!("{}", serde_json::to_string_pretty(&comparison)?),
        CiOutputFormat::Pretty => print_comparison_pretty(&comparison),
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct StoredRun {
    id: String,
    report: LocalCiReport,
}

fn history_directory(root: &Path) -> Result<Option<PathBuf>> {
    // Hooks can export another repository's paths, so resolve history from the given root.
    let output = crate::git::command(root)
        .args(["rev-parse", "--git-path", "quality/local-ci"])
        .output()
        .context("could not inspect the Git directory for local CI history")?;
    if !output.status.success() {
        return Ok(None);
    }
    let raw = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if raw.is_empty() {
        return Ok(None);
    }
    let directory = PathBuf::from(raw);
    let directory = if directory.is_absolute() {
        directory
    } else {
        root.join(directory)
    };
    Ok(Some(directory))
}

fn read_history(root: &Path, hook: Option<&str>) -> Result<Vec<StoredRun>> {
    let Some(directory) = history_directory(root)? else {
        return Ok(Vec::new());
    };
    read_history_in(&directory, hook)
}

fn read_history_in(directory: &Path, hook: Option<&str>) -> Result<Vec<StoredRun>> {
    if !directory.is_dir() {
        return Ok(Vec::new());
    }
    let mut runs = Vec::new();
    for entry in fs::read_dir(directory)
        .with_context(|| format!("could not read {}", directory.display()))?
    {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(OsStr::to_str) else {
            continue;
        };
        if !name.starts_with("run-") || !name.ends_with(".json") {
            continue;
        }
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("could not read {}", path.display()));
            }
        };
        let mut report: LocalCiReport = serde_json::from_str(&text)
            .with_context(|| format!("invalid local CI history in {}", path.display()))?;
        if report.schema_version != REPORT_SCHEMA_VERSION
            && report.schema_version != LEGACY_REPORT_SCHEMA_VERSION
        {
            anyhow::bail!(
                "unsupported local CI history schema {} in {}; expected {} or {}",
                report.schema_version,
                path.display(),
                LEGACY_REPORT_SCHEMA_VERSION,
                REPORT_SCHEMA_VERSION
            );
        }
        // A run retained before Quality 5 has the same fields; `ok` is derived when it is shown,
        // so it is shown as the current report version.
        report.schema_version = REPORT_SCHEMA_VERSION;
        if hook.is_some_and(|selected| selected != report.hook) {
            continue;
        }
        runs.push(StoredRun {
            id: name.trim_end_matches(".json").to_owned(),
            report,
        });
    }
    runs.sort_by(|left, right| {
        right
            .report
            .started_at_unix_ms
            .cmp(&left.report.started_at_unix_ms)
            .then_with(|| right.id.cmp(&left.id))
    });
    Ok(runs)
}

fn write_history_report(directory: &Path, report: &LocalCiReport) -> Result<PathBuf> {
    let serialized = serde_json::to_vec_pretty(&report.outcome())?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory).with_context(|| {
        format!(
            "could not create temporary history in {}",
            directory.display()
        )
    })?;
    temporary
        .write_all(&serialized)
        .context("could not write temporary local CI history")?;
    temporary
        .as_file()
        .sync_all()
        .context("could not sync temporary local CI history")?;

    let started_at_unix_ms = report.started_at_unix_ms;
    for suffix in 0..=9999_u16 {
        let name = if suffix == 0 {
            format!("run-{started_at_unix_ms}.json")
        } else {
            format!("run-{started_at_unix_ms}-{suffix:04}.json")
        };
        let candidate = directory.join(name);
        // Publish the complete report without replacing a run created by a
        // concurrent process between filename selection and persistence.
        match temporary.persist_noclobber(&candidate) {
            Ok(_) => return Ok(candidate),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                temporary = error.file;
            }
            Err(error) => {
                return Err(error.error).with_context(|| {
                    format!("could not retain history in {}", candidate.display())
                });
            }
        }
    }
    anyhow::bail!("could not allocate a unique local CI history file")
}

fn select_history_run<'a>(runs: &'a [StoredRun], selector: &str) -> Result<&'a StoredRun> {
    match selector {
        "latest" => runs
            .first()
            .with_context(|| "no retained local CI runs found"),
        "previous" => runs
            .get(1)
            .with_context(|| "no previous retained local CI run found"),
        value => {
            let without_suffix = value.strip_suffix(".json").unwrap_or(value);
            let normalized = without_suffix
                .strip_prefix("run-")
                .unwrap_or(without_suffix);
            runs.iter()
                .find(|run| run.id == value || run.id == format!("run-{normalized}"))
                .with_context(|| format!("retained local CI run `{value}` was not found"))
        }
    }
}

/// The newest earlier run of the same hook that executed the same commands in
/// the same order. Fail-fast and focused runs can both skip steps; compare what
/// actually ran instead of trying to infer which selection produced the report.
fn previous_history_run<'a>(runs: &'a [StoredRun], head: &StoredRun) -> Result<&'a StoredRun> {
    let selection = executed_steps(&head.report);
    runs.iter()
        .skip_while(|run| run.id != head.id)
        .skip(1)
        .find(|run| {
            run.report.hook == head.report.hook && executed_steps(&run.report) == selection
        })
        .with_context(|| {
            format!(
                "no retained local CI run before `{}` matches hook `{}` and its executed steps; pass an explicit base run",
                head.id, head.report.hook
            )
        })
}

type StepIdentity<'a> = (&'a str, &'a str, Option<&'a str>);

fn executed_steps(report: &LocalCiReport) -> Vec<StepIdentity<'_>> {
    report
        .steps
        .iter()
        .filter(|step| step.status != LocalCiStatus::Skipped)
        .map(|step| {
            (
                step.name.as_str(),
                step.command.as_str(),
                step.working_directory.as_deref(),
            )
        })
        .collect()
}

fn history_entry(id: &str, report: &LocalCiReport) -> LocalCiHistoryEntry {
    LocalCiHistoryEntry {
        id: id.to_owned(),
        hook: report.hook.clone(),
        started_at_unix_ms: report.started_at_unix_ms,
        duration_ms: report.duration_ms,
        status: report.status,
        steps: report.steps.len(),
    }
}

fn compare_runs(base: &StoredRun, head: &StoredRun) -> LocalCiComparison {
    let mut used_head = vec![false; head.report.steps.len()];
    let mut steps = Vec::new();
    for base_step in &base.report.steps {
        let matching = head
            .report
            .steps
            .iter()
            .enumerate()
            .find(|(index, head_step)| {
                !used_head[*index]
                    && head_step.name == base_step.name
                    && head_step.command == base_step.command
                    && head_step.working_directory == base_step.working_directory
            });
        if let Some((index, head_step)) = matching {
            used_head[index] = true;
            steps.push(step_comparison(Some(base_step), Some(head_step)));
        } else {
            steps.push(step_comparison(Some(base_step), None));
        }
    }
    for (index, head_step) in head.report.steps.iter().enumerate() {
        if !used_head[index] {
            steps.push(step_comparison(None, Some(head_step)));
        }
    }
    let duration_delta_ms = signed_delta(base.report.duration_ms, head.report.duration_ms);
    LocalCiComparison {
        schema_version: HISTORY_SCHEMA_VERSION,
        base: history_entry(&base.id, &base.report),
        head: history_entry(&head.id, &head.report),
        duration_delta_ms,
        duration_delta_percent: (base.report.duration_ms > 0)
            .then_some(duration_delta_ms as f64 / base.report.duration_ms as f64 * 100.0),
        steps,
    }
}

fn step_comparison(
    base: Option<&LocalCiStepResult>,
    head: Option<&LocalCiStepResult>,
) -> LocalCiStepComparison {
    let reference = head.or(base).expect("a comparison has at least one step");
    LocalCiStepComparison {
        name: reference.name.clone(),
        command: reference.command.clone(),
        base_duration_ms: base.map(|step| step.duration_ms),
        head_duration_ms: head.map(|step| step.duration_ms),
        // A skipped step records 0 ms without running, so it measures nothing.
        duration_delta_ms: base
            .zip(head)
            .filter(|(base, head)| {
                base.status != LocalCiStatus::Skipped && head.status != LocalCiStatus::Skipped
            })
            .map(|(base, head)| signed_delta(base.duration_ms, head.duration_ms)),
        base_status: base.map(|step| step.status),
        head_status: head.map(|step| step.status),
    }
}

fn signed_delta(base: u128, head: u128) -> i128 {
    if head >= base {
        i128::try_from(head - base).unwrap_or(i128::MAX)
    } else {
        -i128::try_from(base - head).unwrap_or(i128::MAX)
    }
}

fn print_comparison_pretty(comparison: &LocalCiComparison) {
    let term = crate::term::terminal();
    let arrow = if term.rich { term.symbols.arrow } else { "->" };
    println!("Local CI comparison ({})", comparison.head.hook);
    println!();
    println!(
        "  base  {}  {:.2}s  {}",
        comparison.base.id,
        comparison.base.duration_ms as f64 / 1000.0,
        status_label(comparison.base.status)
    );
    println!(
        "  head  {}  {:.2}s  {}",
        comparison.head.id,
        comparison.head.duration_ms as f64 / 1000.0,
        status_label(comparison.head.status)
    );
    let percent = comparison
        .duration_delta_percent
        .map(|value| format!(", {value:+.1}%"))
        .unwrap_or_default();
    println!(
        "  total change {:+.2}s{percent}",
        comparison.duration_delta_ms as f64 / 1000.0
    );
    println!();
    for step in &comparison.steps {
        match (
            step.base_duration_ms,
            step.head_duration_ms,
            step.duration_delta_ms,
        ) {
            (Some(base), Some(head), Some(delta)) => println!(
                "  {:<36} {:>7.2}s {arrow} {:>7.2}s  ({:+.2}s)  {} {arrow} {}",
                step.name,
                base as f64 / 1000.0,
                head as f64 / 1000.0,
                delta as f64 / 1000.0,
                step.base_status.map(status_label).unwrap_or("missing"),
                step.head_status.map(status_label).unwrap_or("missing")
            ),
            (Some(base), Some(head), None) => println!(
                "  {:<36} {:>8} {arrow} {:>8}  (not compared)  {} {arrow} {}",
                step.name,
                step_timing(base, step.base_status),
                step_timing(head, step.head_status),
                step.base_status.map(status_label).unwrap_or("missing"),
                step.head_status.map(status_label).unwrap_or("missing")
            ),
            (Some(base), None, None) => println!(
                "  {:<36} removed (was {:.2}s, {})",
                step.name,
                base as f64 / 1000.0,
                step.base_status.map(status_label).unwrap_or("missing")
            ),
            (None, Some(head), None) => {
                println!(
                    "  {:<36} added ({:.2}s, {})",
                    step.name,
                    head as f64 / 1000.0,
                    step.head_status.map(status_label).unwrap_or("missing")
                )
            }
            _ => {}
        }
    }
}

fn step_timing(duration_ms: u128, status: Option<LocalCiStatus>) -> String {
    if status == Some(LocalCiStatus::Skipped) {
        "skipped".to_owned()
    } else {
        format!("{:.2}s", duration_ms as f64 / 1000.0)
    }
}

fn status_mark(status: LocalCiStatus) -> crate::term::Mark {
    match status {
        LocalCiStatus::Passed => crate::term::Mark::Pass,
        LocalCiStatus::Failed => crate::term::Mark::Fail,
        LocalCiStatus::Skipped => crate::term::Mark::Skip,
    }
}

fn status_label(status: LocalCiStatus) -> &'static str {
    match status {
        LocalCiStatus::Passed => "passed",
        LocalCiStatus::Failed => "failed",
        LocalCiStatus::Skipped => "skipped",
    }
}

/// Keeps the newest runs of each hook, so frequent hooks such as `commit-msg`
/// cannot evict the history of slower ones such as `pre-push`.
fn prune_history(directory: &Path) -> Result<()> {
    let mut runs = fs::read_dir(directory)
        .with_context(|| format!("could not read {}", directory.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter_map(|path| history_file_order(&path).map(|order| (order, path)))
        .collect::<Vec<_>>();
    runs.sort_by(|left, right| right.cmp(left));
    let mut retained_by_hook = BTreeMap::<String, usize>::new();
    for (position, (_, path)) in runs.iter().enumerate() {
        let hook = match fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<RetainedHook>(&bytes)
                .ok()
                .map(|run| run.hook),
            // A concurrent prune already removed it.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => None,
        };
        let keep = match hook {
            Some(hook) => {
                let retained = retained_by_hook.entry(hook).or_default();
                *retained += 1;
                *retained <= RETAINED_RUNS
            }
            // Files without a readable hook keep the overall bound and cannot accumulate.
            None => position < RETAINED_RUNS,
        };
        if keep {
            continue;
        }
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("could not prune {}", path.display()));
            }
        }
    }
    Ok(())
}

/// The only field pruning needs; later report fields are ignored.
#[derive(Deserialize)]
struct RetainedHook {
    hook: String,
}

fn history_file_order(path: &Path) -> Option<(u128, u16)> {
    let id = path
        .file_name()?
        .to_str()?
        .strip_prefix("run-")?
        .strip_suffix(".json")?;
    let (timestamp, suffix) = match id.split_once('-') {
        Some((timestamp, suffix)) => (timestamp, suffix.parse().ok()?),
        None => (id, 0),
    };
    Some((timestamp.parse().ok()?, suffix))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn retained_history_keeps_only_the_latest_twenty_runs() {
        let temporary = tempfile::tempdir().unwrap();
        for number in 0..22 {
            fs::write(temporary.path().join(format!("run-{number:02}.json")), "{}").unwrap();
        }
        fs::write(temporary.path().join("latest.json"), "{}").unwrap();

        prune_history(temporary.path()).unwrap();

        let mut names = fs::read_dir(temporary.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names.len(), 21);
        assert!(!names.contains(&"run-00.json".to_owned()));
        assert!(!names.contains(&"run-01.json".to_owned()));
        assert!(names.contains(&"run-21.json".to_owned()));
        assert!(names.contains(&"latest.json".to_owned()));
    }

    #[test]
    fn retained_history_does_not_replace_runs_started_in_the_same_millisecond() {
        let temporary = tempfile::tempdir().unwrap();
        let first = write_history_report(temporary.path(), &history_report(123, 1)).unwrap();
        let second = write_history_report(temporary.path(), &history_report(123, 2)).unwrap();

        assert_eq!(first.file_name().unwrap(), "run-123.json");
        assert_eq!(second.file_name().unwrap(), "run-123-0001.json");
        let original: LocalCiReport = serde_json::from_slice(&fs::read(first).unwrap()).unwrap();
        assert_eq!(original.duration_ms, 1);
    }

    #[test]
    fn concurrent_history_writes_preserve_every_complete_report() {
        let temporary = tempfile::tempdir().unwrap();
        write_history_report(temporary.path(), &history_report(123, 0)).unwrap();
        let barrier = std::sync::Barrier::new(8);

        let paths = thread::scope(|scope| {
            let handles = (1..=8)
                .map(|duration| {
                    let directory = temporary.path();
                    let barrier = &barrier;
                    scope.spawn(move || {
                        barrier.wait();
                        write_history_report(directory, &history_report(123, duration)).unwrap()
                    })
                })
                .collect::<Vec<_>>();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect::<Vec<_>>()
        });

        let unique = paths.into_iter().collect::<std::collections::BTreeSet<_>>();
        assert_eq!(unique.len(), 8);
        let runs = read_history_in(temporary.path(), None).unwrap();
        let mut durations = runs
            .iter()
            .map(|run| run.report.duration_ms)
            .collect::<Vec<_>>();
        durations.sort();
        assert_eq!(durations, (0..=8).collect::<Vec<_>>());
        assert_eq!(fs::read_dir(temporary.path()).unwrap().count(), 9);
    }

    #[test]
    fn history_selectors_order_equal_timestamps_and_never_resolve_paths() {
        let temporary = tempfile::tempdir().unwrap();
        for name in ["run-123-0002.json", "run-123.json", "run-123-0001.json"] {
            write_report(&history_report(123, 1), &temporary.path().join(name)).unwrap();
        }

        let runs = read_history_in(temporary.path(), None).unwrap();
        assert_eq!(
            select_history_run(&runs, "latest").unwrap().id,
            "run-123-0002"
        );
        assert_eq!(
            select_history_run(&runs, "previous").unwrap().id,
            "run-123-0001"
        );
        for selector in ["123", "run-123", "123.json", "run-123.json"] {
            assert_eq!(select_history_run(&runs, selector).unwrap().id, "run-123");
        }
        for selector in [
            "../run-123.json",
            "./run-123",
            "/run-123.json",
            "..\\run-123.json",
        ] {
            assert!(select_history_run(&runs, selector).is_err());
        }
    }

    #[test]
    fn history_pruning_orders_collisions_and_timestamp_widths_numerically() {
        let temporary = tempfile::tempdir().unwrap();
        write_history_report(temporary.path(), &history_report(9, 0)).unwrap();
        for duration in 0..=20 {
            write_history_report(temporary.path(), &history_report(10, duration)).unwrap();
        }

        prune_history(temporary.path()).unwrap();

        assert!(!temporary.path().join("run-9.json").exists());
        assert!(!temporary.path().join("run-10.json").exists());
        let runs = read_history_in(temporary.path(), None).unwrap();
        assert_eq!(runs.len(), RETAINED_RUNS);
        assert_eq!(
            select_history_run(&runs, "latest").unwrap().id,
            "run-10-0020"
        );
        assert_eq!(
            select_history_run(&runs, "previous").unwrap().id,
            "run-10-0019"
        );
    }

    #[test]
    fn comparison_default_base_precedes_the_selected_head_and_matches_its_hook() {
        let temporary = tempfile::tempdir().unwrap();
        for timestamp in 1..=4 {
            let mut report = history_report(timestamp, timestamp);
            if timestamp == 2 {
                report.hook = "pre-push".to_owned();
            }
            write_history_report(temporary.path(), &report).unwrap();
        }
        let runs = read_history_in(temporary.path(), None).unwrap();

        let latest = select_history_run(&runs, "latest").unwrap();
        assert_eq!(previous_history_run(&runs, latest).unwrap().id, "run-3");
        let older = select_history_run(&runs, "run-3").unwrap();
        assert_eq!(previous_history_run(&runs, older).unwrap().id, "run-1");
        let oldest = select_history_run(&runs, "run-1").unwrap();
        assert!(previous_history_run(&runs, oldest).is_err());
        let isolated_hook = select_history_run(&runs, "run-2").unwrap();
        assert!(previous_history_run(&runs, isolated_hook).is_err());
    }

    #[test]
    fn history_retention_is_counted_separately_for_each_hook() {
        let temporary = tempfile::tempdir().unwrap();
        for timestamp in [1, 2] {
            let mut report = history_report(timestamp, 1);
            report.hook = "pre-push".to_owned();
            write_history_report(temporary.path(), &report).unwrap();
        }
        for timestamp in 10..32 {
            let mut report = history_report(timestamp, 1);
            report.hook = "commit-msg".to_owned();
            write_history_report(temporary.path(), &report).unwrap();
        }
        // An unreadable file keeps the overall bound instead of accumulating.
        fs::write(temporary.path().join("run-0.json"), "not json").unwrap();

        prune_history(temporary.path()).unwrap();

        let commit_runs = read_history_in(temporary.path(), Some("commit-msg")).unwrap();
        assert_eq!(commit_runs.len(), RETAINED_RUNS);
        assert_eq!(commit_runs.last().unwrap().id, "run-12");
        let push_runs = read_history_in(temporary.path(), Some("pre-push")).unwrap();
        assert_eq!(
            push_runs
                .iter()
                .map(|run| run.id.as_str())
                .collect::<Vec<_>>(),
            ["run-2", "run-1"]
        );
        assert!(!temporary.path().join("run-0.json").exists());
    }

    fn step(
        number: usize,
        name: &str,
        status: LocalCiStatus,
        duration_ms: u128,
    ) -> LocalCiStepResult {
        LocalCiStepResult {
            number,
            name: name.to_owned(),
            status,
            duration_ms,
            command: name.to_ascii_lowercase(),
            working_directory: None,
            exit_code: None,
            output: String::new(),
            output_truncated: false,
            diagnostics: Vec::new(),
            failure: None,
            rerun: None,
        }
    }

    fn stored(id: &str, steps: Vec<LocalCiStepResult>) -> StoredRun {
        let mut report = history_report(0, steps.iter().map(|step| step.duration_ms).sum());
        report.steps = steps;
        StoredRun {
            id: id.to_owned(),
            report,
        }
    }

    #[test]
    fn comparisons_match_executed_steps_even_when_the_first_step_fails() {
        use LocalCiStatus::{Failed, Passed, Skipped};

        let whole = stored(
            "whole",
            vec![step(1, "Build", Passed, 5), step(2, "Test", Passed, 9)],
        );
        assert_eq!(
            executed_steps(&whole.report),
            vec![("Build", "build", None), ("Test", "test", None)]
        );
        // A failed first step may be either a focused run or a fail-fast run.
        // Both executed only Build and must not match a completed whole hook.
        let failed = stored(
            "failed",
            vec![step(1, "Build", Failed, 5), step(2, "Test", Skipped, 0)],
        );
        assert_eq!(
            executed_steps(&failed.report),
            vec![("Build", "build", None)]
        );
        let focused = stored(
            "focused",
            vec![step(1, "Build", Skipped, 0), step(2, "Test", Failed, 9)],
        );
        assert_eq!(
            executed_steps(&focused.report),
            vec![("Test", "test", None)]
        );
        let first_only = stored(
            "first",
            vec![step(1, "Build", Passed, 5), step(2, "Test", Skipped, 0)],
        );
        assert_eq!(
            executed_steps(&first_only.report),
            vec![("Build", "build", None)]
        );

        let runs = [
            stored(
                "run-5",
                vec![step(1, "Build", Skipped, 0), step(2, "Test", Passed, 7)],
            ),
            stored(
                "run-4",
                vec![step(1, "Build", Passed, 4), step(2, "Test", Skipped, 0)],
            ),
            stored(
                "run-3",
                vec![step(1, "Build", Passed, 4), step(2, "Test", Passed, 8)],
            ),
            stored(
                "run-2",
                vec![step(1, "Build", Skipped, 0), step(2, "Test", Passed, 6)],
            ),
        ];
        assert_eq!(previous_history_run(&runs, &runs[0]).unwrap().id, "run-2");
        assert!(previous_history_run(&runs, &runs[1]).is_err());
        assert!(previous_history_run(&runs, &runs[2]).is_err());
    }

    #[test]
    fn budgets_are_strict_and_count_only_complete_passing_runs() {
        use LocalCiStatus::{Failed, Passed, Skipped};

        let timed = |duration_ms| {
            let mut run = stored("run", vec![step(1, "Build", Passed, duration_ms)]);
            run.report.duration_ms = duration_ms;
            run.report
        };
        assert_eq!(budget_standing(&timed(999), 1000), BudgetStanding::Under);
        assert_eq!(
            budget_standing(&timed(1000), 1000),
            BudgetStanding::AtOrOver
        );
        assert_eq!(
            budget_standing(&timed(1001), 1000),
            BudgetStanding::AtOrOver
        );
        assert_eq!(
            budget_note(&timed(1000), 1000, BudgetStanding::AtOrOver),
            "at budget, slowest Build 1.00s (100%)"
        );
        assert_eq!(
            budget_note(&timed(1001), 1000, BudgetStanding::AtOrOver),
            "over budget by 1ms, slowest Build 1.00s (100%)"
        );
        assert_eq!(
            budget_note(&timed(1250), 1000, BudgetStanding::AtOrOver),
            "over budget by 0.25s, slowest Build 1.25s (100%)"
        );
        assert_eq!(
            budget_note(&timed(999), 1000, BudgetStanding::Under),
            "under budget, 1ms left"
        );
        assert_eq!(
            budget_note(&timed(500), 1000, BudgetStanding::Under),
            "under budget, 0.50s left"
        );

        // A passed report that retained no steps proves nothing about the hook.
        let mut empty = stored("empty", Vec::new()).report;
        empty.duration_ms = 1000;
        assert_eq!(
            budget_standing(&empty, 1000),
            BudgetStanding::NotCounted("incomplete")
        );
        assert_eq!(
            budget_note(&empty, 1000, budget_standing(&empty, 1000)),
            "not counted (incomplete), at budget"
        );

        let mut failed = stored("failed", vec![step(1, "Build", Failed, 10)]).report;
        failed.status = Failed;
        assert_eq!(
            budget_standing(&failed, 1000),
            BudgetStanding::NotCounted("failed")
        );
        let mut skipped = stored("skipped", vec![step(1, "Build", Skipped, 0)]).report;
        skipped.status = Skipped;
        assert_eq!(
            budget_standing(&skipped, 1000),
            BudgetStanding::NotCounted("skipped")
        );
        // A focused `--step` run passes without running the whole hook.
        let focused = stored(
            "focused",
            vec![step(1, "Build", Skipped, 0), step(2, "Test", Passed, 10)],
        )
        .report;
        assert_eq!(
            budget_standing(&focused, 1000),
            BudgetStanding::NotCounted("incomplete")
        );
    }

    #[test]
    fn slowest_timed_step_ignores_skipped_steps_and_keeps_the_first_tie() {
        use LocalCiStatus::{Failed, Passed, Skipped};

        let mut run = stored(
            "run",
            vec![
                step(1, "Build", Passed, 300),
                step(2, "Lint", Passed, 300),
                step(3, "Test", Failed, 200),
                step(4, "Package", Skipped, 0),
            ],
        )
        .report;
        assert_eq!(slowest_timed_step(&run).unwrap().name, "Build");
        run.status = Failed;
        run.duration_ms = 1200;
        assert_eq!(
            budget_note(&run, 1000, budget_standing(&run, 1000)),
            "not counted (failed), 0.20s over, slowest Build 0.30s (25%)"
        );
        let skipped = stored("skipped", vec![step(1, "Build", Skipped, 0)]).report;
        assert!(slowest_timed_step(&skipped).is_none());
    }

    #[test]
    fn skipped_steps_have_no_duration_change() {
        use LocalCiStatus::{Passed, Skipped};

        let base = stored(
            "run-1",
            vec![step(1, "Build", Passed, 40), step(2, "Test", Passed, 10)],
        );
        let head = stored(
            "run-2",
            vec![step(1, "Build", Skipped, 0), step(2, "Test", Passed, 15)],
        );

        let comparison = compare_runs(&base, &head);

        assert_eq!(comparison.steps[0].base_duration_ms, Some(40));
        assert_eq!(comparison.steps[0].head_duration_ms, Some(0));
        assert_eq!(comparison.steps[0].duration_delta_ms, None);
        assert_eq!(comparison.steps[1].duration_delta_ms, Some(5));
    }

    #[test]
    fn history_reads_runs_retained_before_and_after_the_report_version_change() {
        let temporary = tempfile::tempdir().unwrap();
        let legacy = r#"{"schema_version":1,"hook":"pre-commit","started_at_unix_ms":1,"duration_ms":4,"status":"passed","steps":[]}"#;
        fs::write(temporary.path().join("run-1.json"), legacy).unwrap();
        write_history_report(temporary.path(), &history_report(2, 5)).unwrap();
        let unsupported = r#"{"schema_version":3,"hook":"pre-commit","started_at_unix_ms":3,"duration_ms":6,"status":"passed","steps":[]}"#;

        let runs = read_history_in(temporary.path(), None).unwrap();

        assert_eq!(runs.len(), 2);
        assert!(
            runs.iter()
                .all(|run| run.report.schema_version == REPORT_SCHEMA_VERSION)
        );
        let shown = serde_json::to_value(runs[1].report.outcome()).unwrap();
        assert_eq!(shown["schema_version"], 2);
        assert_eq!(shown["ok"], true);
        assert_eq!(compare_runs(&runs[1], &runs[0]).schema_version, 1);
        // The file on disk is left as it was retained.
        assert!(
            fs::read_to_string(temporary.path().join("run-1.json"))
                .unwrap()
                .contains(r#""schema_version":1"#)
        );
        // New runs are only written in the current report schema.
        let written: serde_json::Value =
            serde_json::from_slice(&fs::read(temporary.path().join("run-2.json")).unwrap())
                .unwrap();
        assert_eq!(written["schema_version"], REPORT_SCHEMA_VERSION);
        assert_eq!(written["ok"], true);
        fs::write(temporary.path().join("run-3.json"), unsupported).unwrap();
        assert!(read_history_in(temporary.path(), None).is_err());
    }

    fn history_report(started_at_unix_ms: u128, duration_ms: u128) -> LocalCiReport {
        LocalCiReport {
            schema_version: REPORT_SCHEMA_VERSION,
            hook: "pre-commit".to_owned(),
            started_at_unix_ms,
            duration_ms,
            status: LocalCiStatus::Passed,
            steps: Vec::new(),
        }
    }
}
