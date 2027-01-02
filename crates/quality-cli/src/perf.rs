//! `quality perf`: profiles a real check, retains a sanitized summary in this worktree and
//! compares retained profiles.
//!
//! The runner reports what happens through the free functions below. They record
//! only on the scheduling thread while a profiled check is active.

mod history;
mod profile;
mod release;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::Serialize;

use crate::cli::{CiOutputFormat, PerfCommand};
use crate::runner::RunReport;

use profile::{PerfComparison, PerfRun};

/// Timestamps of one task, relative to the start of the session.
#[derive(Clone, Debug, Default)]
pub(crate) struct Marks {
    pub ready: Option<Duration>,
    pub started: Option<Duration>,
    pub finished: Option<Duration>,
    pub dependencies: Vec<String>,
    /// Index of the first identical invocation in this plan. Never persisted.
    pub identity: Option<usize>,
}

/// Everything the runner reported during one session.
#[derive(Debug, Default)]
pub(crate) struct Recording {
    pub phases: Vec<(&'static str, Duration)>,
    pub tasks: BTreeMap<String, Marks>,
}

struct Recorder {
    origin: Instant,
    recording: Recording,
}

// The scheduler observes all transitions, including the results from worker threads.
thread_local! {
    static RECORDER: RefCell<Option<Recorder>> = const { RefCell::new(None) };
}

fn with(change: impl FnOnce(&mut Recorder)) {
    RECORDER.with_borrow_mut(|slot| {
        if let Some(recorder) = slot {
            change(recorder);
        }
    });
}

fn mark(id: &str, slot: fn(&mut Marks) -> &mut Option<Duration>) {
    with(|recorder| {
        let at = recorder.origin.elapsed();
        let marks = recorder.recording.tasks.entry(id.to_owned()).or_default();
        // The scheduler can observe the same transition more than once; the first one counts.
        slot(marks).get_or_insert(at);
    });
}

/// Time spent in a named phase of the run, such as discovery or cache planning.
/// Repeated names are summed.
pub fn phase(name: &'static str, duration: Duration) {
    with(|recorder| recorder.recording.phases.push((name, duration)));
}

/// Every dependency of `id` has settled; from here it waits only for a worker.
pub fn ready(id: &str) {
    mark(id, |marks| &mut marks.ready);
}

/// `id` was handed to a worker.
pub fn start(id: &str) {
    mark(id, |marks| &mut marks.started);
}

/// `id` settled: it passed, failed, or was reused from the cache.
pub fn finish(id: &str) {
    mark(id, |marks| &mut marks.finished);
}

/// Group identical invocations by reference. No command or environment data leaves this call.
pub fn plan(invocations: &[crate::tools::Invocation], present: &BTreeSet<String>) {
    with(|recorder| {
        let mut commands = BTreeMap::new();
        for (index, item) in invocations.iter().enumerate() {
            let key = (
                &item.command,
                &item.args,
                &item.working_directory,
                &item.env,
            );
            let marks = recorder.recording.tasks.entry(item.id.clone()).or_default();
            marks.identity = Some(*commands.entry(key).or_insert(index));
            marks.dependencies = item
                .depends_on
                .iter()
                .filter(|id| present.contains(*id))
                .cloned()
                .collect();
        }
    });
}

/// Collects instrumentation until it ends; dropping it stops collection.
pub struct Session {
    started: Instant,
    started_at_unix_ms: u64,
}

impl Session {
    pub fn begin() -> Self {
        let started = Instant::now();
        RECORDER.set(Some(Recorder {
            origin: started,
            recording: Recording::default(),
        }));
        Self {
            started,
            started_at_unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, millis),
        }
    }

    fn end(self) -> (Recording, Duration, u64) {
        let recording = RECORDER
            .take()
            .map(|recorder| recorder.recording)
            .unwrap_or_default();
        (recording, self.started.elapsed(), self.started_at_unix_ms)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        RECORDER.take();
    }
}

pub(crate) fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// How the profiled check was selected, kept with the profile.
#[derive(Clone, Copy, Debug)]
pub struct CheckOptions {
    pub quick: bool,
    pub strict: bool,
    pub budget: Option<Duration>,
    pub retain: bool,
    pub threshold_percent: u32,
}

#[derive(Serialize)]
struct CheckOutput<'a> {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<&'a str>,
    #[serde(flatten)]
    run: &'a PerfRun,
    #[serde(skip_serializing_if = "Option::is_none")]
    previous: Option<&'a PerfComparison>,
}

/// Ends the session, profiles `report`, retains it and prints the profile.
/// Returns whether the check passed and stayed within its budget.
pub fn finish_check(
    root: &Path,
    session: Session,
    report: &RunReport,
    passed: bool,
    options: CheckOptions,
    format: CiOutputFormat,
) -> Result<bool> {
    let (recording, elapsed, started_at_unix_ms) = session.end();
    let run = profile::build(
        &recording,
        report,
        passed,
        profile::Context {
            started_at_unix_ms,
            duration: elapsed,
            quick: options.quick,
            strict: options.strict,
            budget: options.budget,
        },
    );
    // The check already ran; an unreadable history must not hide its profile.
    let stored = if options.retain {
        history::read(root).unwrap_or_else(|error| {
            eprintln!("Warning: could not read performance history: {error:#}");
            Vec::new()
        })
    } else {
        Vec::new()
    };
    let previous = history::latest_matching(&stored, &run).map(|base| {
        profile::compare(
            &base.run,
            &run,
            (Some(base.id.as_str()), None),
            options.threshold_percent,
        )
    });
    let id = if options.retain {
        match history::retain(root, &run) {
            Ok(id) => id,
            Err(error) => {
                eprintln!("Warning: could not retain the performance profile: {error:#}");
                None
            }
        }
    } else {
        None
    };
    let within_budget = run.budget.as_ref().is_none_or(|budget| !budget.exceeded);
    let ok = passed && within_budget;
    match format {
        CiOutputFormat::Json => println!(
            "{}",
            serde_json::to_string_pretty(&CheckOutput {
                ok,
                id: id.as_deref(),
                run: &run,
                previous: previous.as_ref(),
            })?
        ),
        CiOutputFormat::Pretty => {
            profile::print_run(&run, id.as_deref());
            if let Some(comparison) = &previous {
                println!();
                profile::print_comparison(comparison);
            }
        }
    }
    Ok(ok)
}

// Feed the embedded helper over stdin. Paths stay separate arguments and the checkout never
// supplies executable JavaScript. Passing the module on the command line exceeds Windows limits.
fn dashboard(root: &Path, directories: &[std::path::PathBuf]) -> Result<bool> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut child = Command::new("node")
        .args(["--input-type=module", "-"])
        .args(directories)
        .current_dir(root)
        .stdin(Stdio::piped())
        .spawn()
        .context("could not start Node.js for the performance dashboard")?;
    let script = concat!(
        include_str!("../templates/parallel-hooks.mjs"),
        "\nfor (const dir of process.argv.slice(2)) process.stdout.write(performanceDashboard(dir));\n"
    );
    let written = child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(script.as_bytes());
    // Node can close stdin early when it fails. Keep its failure status and stderr
    // instead of turning the resulting broken pipe into a CLI invocation error.
    if !child.wait()?.success() {
        return Ok(false);
    }
    written.context("could not send the performance dashboard to Node.js")?;
    Ok(true)
}

/// Run a performance report.
pub fn run(root: &Path, command: PerfCommand) -> Result<bool> {
    match command {
        PerfCommand::Dashboard { directories } => dashboard(root, &directories),
        PerfCommand::Check(_) => unreachable!("commands runs the profiled check"),
        PerfCommand::Release(args) => release::run(
            root,
            &release::Inputs {
                pre_push: args.pre_push.as_deref(),
                ci: &args.ci,
                publish: &args.publish,
                sha: args.sha.as_deref(),
                budget: args.budget,
            },
            args.format,
        ),
        PerfCommand::History { limit, format } => {
            let runs = history::read(root)?;
            let runs: Vec<_> = runs.iter().take(limit.get()).collect();
            match format {
                CiOutputFormat::Json => println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema_version": profile::SCHEMA_VERSION,
                        "ok": true,
                        "runs": runs.iter().map(|run| profile::entry(&run.id, &run.run)).collect::<Vec<_>>(),
                    }))?
                ),
                CiOutputFormat::Pretty => profile::print_history(&runs),
            }
            Ok(true)
        }
        PerfCommand::Compare {
            base,
            head,
            threshold,
            fail_on_regression,
            format,
        } => {
            let runs = history::read(root)?;
            let head = history::select(&runs, head.as_deref().unwrap_or("latest"))?;
            let base = match base.as_deref() {
                Some(selector) => history::select(&runs, selector)?,
                None => history::previous(&runs, head)?,
            };
            anyhow::ensure!(
                base.id != head.id,
                "comparison requires two different retained profiles"
            );
            let comparison = profile::compare(
                &base.run,
                &head.run,
                (Some(base.id.as_str()), Some(head.id.as_str())),
                threshold,
            );
            let ok = !(fail_on_regression && comparison.regressed);
            match format {
                CiOutputFormat::Json => println!(
                    "{}",
                    serde_json::to_string_pretty(&crate::output::Outcome::new(ok, &comparison))?
                ),
                CiOutputFormat::Pretty => profile::print_comparison(&comparison),
            }
            Ok(ok)
        }
    }
}

/// Parses a budget such as `90`, `90s`, `1m30s`, `1500ms` or `1h`. A bare number is seconds.
pub fn parse_budget(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let invalid = || format!("invalid duration `{text}`; use for example 90s, 2m or 1m30s");
    let total = if let Ok(seconds) = text.parse::<u64>() {
        Duration::from_secs(seconds)
    } else {
        let mut total = Duration::ZERO;
        let mut rest = text;
        while !rest.is_empty() {
            let digits = rest
                .find(|character: char| !character.is_ascii_digit())
                .unwrap_or(rest.len());
            let value: u64 = rest[..digits].parse().map_err(|_| invalid())?;
            rest = &rest[digits..];
            let unit = rest
                .find(|character: char| character.is_ascii_digit())
                .unwrap_or(rest.len());
            let scale = match &rest[..unit] {
                "ms" => 1,
                "s" => 1_000,
                "m" => 60_000,
                "h" => 3_600_000,
                _ => return Err(invalid()),
            };
            rest = &rest[unit..];
            let part = value.checked_mul(scale).ok_or_else(invalid)?;
            total = total
                .checked_add(Duration::from_millis(part))
                .ok_or_else(invalid)?;
        }
        total
    };
    if total.is_zero() {
        return Err("the budget must be longer than zero".to_owned());
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budgets_accept_compound_units_and_reject_ambiguous_text() {
        assert_eq!(parse_budget("60s"), Ok(Duration::from_secs(60)));
        assert_eq!(parse_budget("90"), Ok(Duration::from_secs(90)));
        assert_eq!(parse_budget("1m30s"), Ok(Duration::from_secs(90)));
        assert_eq!(parse_budget("1500ms"), Ok(Duration::from_millis(1500)));
        assert_eq!(parse_budget("1h"), Ok(Duration::from_secs(3600)));
        for text in ["", "0", "0s", "s", "1.5s", "10 s", "5d", "-1s", "1m30"] {
            assert!(parse_budget(text).is_err(), "{text}");
        }
    }

    #[test]
    fn hooks_record_only_inside_a_session_and_keep_the_first_mark() {
        start("outside");
        let session = Session::begin();
        ready("task");
        start("task");
        start("task");
        finish("task");
        phase("discover", Duration::from_millis(3));
        let (recording, _, _) = session.end();
        assert!(!recording.tasks.contains_key("outside"));
        let task = &recording.tasks["task"];
        assert!(task.ready <= task.started && task.started <= task.finished);
        assert_eq!(recording.phases, [("discover", Duration::from_millis(3))]);
        start("after");
        assert!(RECORDER.take().is_none());
    }
}
