//! Release timing: how long a hosted run took and where its time went.
//!
//! Everything comes from timestamps in the evidence, never from the clock, so the same evidence
//! always gives the same result. A start delay runs from the start of the run to the start of the
//! job. It includes waiting for `needs` and for a runner, so it is not pure queue time.

use std::cmp::Reverse;

use serde::Serialize;

use super::{Evidence, EvidenceJob, JobStatus, parse_timestamp, text};

/// How many jobs the slowest and start-delay lists keep.
const LISTED: usize = 5;

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct Timing {
    /// The timestamp durations are measured from: the run attempt's start, else its creation.
    pub(crate) origin: String,
    /// Seconds from `origin` to the latest job timestamp in the evidence. While jobs are still
    /// active this is the time elapsed so far, not the run's total.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) wall_elapsed_seconds: Option<u64>,
    /// False while any job is queued, pending or in progress.
    pub(crate) finished: bool,
    /// Jobs that ran and have at least one timestamp. Skipped jobs are not counted.
    pub(crate) timed_jobs: usize,
    /// Finished jobs with the longest run time, longest first.
    pub(crate) slowest: Vec<TimedJob>,
    /// Started jobs with the longest delay after `origin`, longest first.
    pub(crate) start_delays: Vec<TimedJob>,
    /// Jobs without a final result, in evidence order.
    pub(crate) active: Vec<TimedJob>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct TimedJob {
    pub(crate) name: String,
    pub(crate) status: JobStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) completed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) start_delay_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) duration_seconds: Option<u64>,
}

fn unix(value: Option<&String>) -> Option<i64> {
    value.and_then(|value| parse_timestamp(value).ok())
}

/// Seconds between two instants; a clock skew that puts `to` first reads as zero.
fn seconds(from: i64, to: i64) -> u64 {
    u64::try_from(to.saturating_sub(from)).unwrap_or(0)
}

fn is_active(job: &EvidenceJob) -> bool {
    match job.status {
        JobStatus::InProgress | JobStatus::Queued | JobStatus::Pending => true,
        JobStatus::Unknown => job.completed_at.is_none(),
        _ => false,
    }
}

fn timed(job: &EvidenceJob, origin: i64) -> TimedJob {
    let started = unix(job.started_at.as_ref());
    let completed = unix(job.completed_at.as_ref());
    TimedJob {
        name: job.name.clone(),
        status: job.status,
        started_at: job.started_at.clone(),
        completed_at: job.completed_at.clone(),
        start_delay_seconds: started.map(|started| seconds(origin, started)),
        duration_seconds: started
            .zip(completed)
            .map(|(started, completed)| seconds(started, completed)),
    }
}

fn origin_text(evidence: &Evidence) -> String {
    evidence
        .workflow
        .started_at
        .as_ref()
        .filter(|started| parse_timestamp(started).is_ok())
        .unwrap_or(&evidence.created_at)
        .clone()
}

impl Timing {
    /// Timing for a run, or `None` when the evidence has no job timestamps and no active job, as
    /// in evidence written before timestamps were collected.
    pub(crate) fn of(evidence: &Evidence) -> Option<Self> {
        let origin = evidence.timing_origin_unix();
        let ran: Vec<(&EvidenceJob, TimedJob)> = evidence
            .jobs
            .iter()
            .filter(|job| job.status != JobStatus::Skipped)
            .map(|job| (job, timed(job, origin)))
            .collect();
        let active: Vec<TimedJob> = ran
            .iter()
            .filter(|(job, _)| is_active(job))
            .map(|(_, timed)| timed.clone())
            .collect();
        let timed_jobs = ran
            .iter()
            .filter(|(job, _)| job.started_at.is_some() || job.completed_at.is_some())
            .count();
        if timed_jobs == 0 && active.is_empty() {
            return None;
        }
        let latest = evidence
            .jobs
            .iter()
            .flat_map(|job| {
                [
                    unix(job.started_at.as_ref()),
                    unix(job.completed_at.as_ref()),
                ]
            })
            .flatten()
            .max();
        let ranked = |key: fn(&TimedJob) -> Option<u64>| -> Vec<TimedJob> {
            let mut jobs: Vec<TimedJob> = ran
                .iter()
                .map(|(_, timed)| timed)
                .filter(|timed| key(timed).is_some())
                .cloned()
                .collect();
            // Stable: equal values keep name order, then evidence order.
            jobs.sort_by(|left, right| {
                (Reverse(key(left)), &left.name).cmp(&(Reverse(key(right)), &right.name))
            });
            jobs.truncate(LISTED);
            jobs
        };
        Some(Self {
            origin: origin_text(evidence),
            wall_elapsed_seconds: latest.map(|latest| seconds(origin, latest)),
            finished: active.is_empty(),
            timed_jobs,
            slowest: ranked(|job| job.duration_seconds),
            start_delays: ranked(|job| job.start_delay_seconds),
            active,
        })
    }

    pub(super) fn render_human(&self, out: &mut String) {
        use std::fmt::Write as _;
        let _ = writeln!(
            out,
            "\nTiming, measured from the run start at {}:",
            text::clean(&self.origin)
        );
        match (self.wall_elapsed_seconds, self.finished) {
            (Some(elapsed), true) => {
                let _ = writeln!(out, "  wall elapsed: {}", duration(elapsed));
            }
            (Some(elapsed), false) => {
                let _ = writeln!(
                    out,
                    "  wall elapsed: {} so far, up to the latest job timestamp",
                    duration(elapsed)
                );
            }
            (None, _) => out.push_str("  wall elapsed: unknown, no job timestamps\n"),
        }
        if !self.slowest.is_empty() {
            out.push_str("  slowest jobs:\n");
            for job in &self.slowest {
                let _ = writeln!(
                    out,
                    "    {}: {}",
                    text::clean(&job.name),
                    duration(job.duration_seconds.unwrap_or_default())
                );
            }
        }
        if !self.start_delays.is_empty() {
            out.push_str(
                "  longest start delays (include waiting for needs and runners, not only queue):\n",
            );
            for job in &self.start_delays {
                let _ = writeln!(
                    out,
                    "    {}: {}",
                    text::clean(&job.name),
                    duration(job.start_delay_seconds.unwrap_or_default())
                );
            }
        }
        if !self.active.is_empty() {
            out.push_str("  active jobs:\n");
            for job in &self.active {
                let _ = write!(
                    out,
                    "    {}: {}",
                    text::clean(&job.name),
                    job.status.as_str()
                );
                if let Some(delay) = job.start_delay_seconds {
                    let _ = write!(out, ", started {} after the run start", duration(delay));
                }
                out.push('\n');
            }
        }
    }
}

/// `45s`, `2m 05s` or `1h 02m 03s`.
pub(super) fn duration(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}h {minutes:02}m {seconds:02}s")
    } else if minutes > 0 {
        format!("{minutes}m {seconds:02}s")
    } else {
        format!("{seconds}s")
    }
}

#[cfg(test)]
mod tests {
    use super::super::evidence::tests::evidence;
    use super::*;

    #[test]
    fn formats_durations() {
        assert_eq!(duration(0), "0s");
        assert_eq!(duration(45), "45s");
        assert_eq!(duration(125), "2m 05s");
        assert_eq!(duration(3723), "1h 02m 03s");
    }

    #[test]
    fn evidence_without_timestamps_has_no_timing() {
        let run = evidence(r#"[{"name":"Rust","status":"success"}]"#);
        assert_eq!(Timing::of(&run), None);
    }

    #[test]
    fn ranks_slowest_jobs_and_start_delays_from_the_run_start() {
        // The run was created at 10:00:00Z; this attempt started at 10:00:30Z.
        let mut run = evidence(
            r#"[
                {"name":"Lint","status":"success",
                 "started_at":"2026-12-27T10:01:00Z","completed_at":"2026-12-27T10:03:00Z"},
                {"name":"Rust","status":"failure",
                 "started_at":"2026-12-27T10:00:40Z","completed_at":"2026-12-27T10:10:40Z"},
                {"name":"Docs","status":"skipped",
                 "started_at":"2026-12-27T10:11:00Z","completed_at":"2026-12-27T10:11:00Z"},
                {"name":"Gate","status":"success","needs":["Rust"],
                 "started_at":"2026-12-27T10:11:30Z","completed_at":"2026-12-27T10:12:00Z"}
            ]"#,
        );
        run.workflow.started_at = Some("2026-12-27T10:00:30Z".to_owned());
        let timing = Timing::of(&run).expect("timing");
        assert_eq!(timing.origin, "2026-12-27T10:00:30Z");
        assert!(timing.finished);
        assert_eq!(timing.timed_jobs, 3, "skipped jobs are not timed");
        assert_eq!(timing.wall_elapsed_seconds, Some(690));
        let slowest: Vec<(&str, Option<u64>)> = timing
            .slowest
            .iter()
            .map(|job| (job.name.as_str(), job.duration_seconds))
            .collect();
        assert_eq!(
            slowest,
            [("Rust", Some(600)), ("Lint", Some(120)), ("Gate", Some(30))]
        );
        let delays: Vec<(&str, Option<u64>)> = timing
            .start_delays
            .iter()
            .map(|job| (job.name.as_str(), job.start_delay_seconds))
            .collect();
        assert_eq!(
            delays,
            [("Gate", Some(660)), ("Lint", Some(30)), ("Rust", Some(10))]
        );
        assert!(timing.active.is_empty());

        let mut human = String::new();
        timing.render_human(&mut human);
        assert!(human.contains("measured from the run start at 2026-12-27T10:00:30Z"));
        assert!(human.contains("wall elapsed: 11m 30s\n"));
        assert!(human.contains("    Rust: 10m 00s\n"));
        assert!(human.contains("not only queue"));
        assert!(human.contains("    Gate: 11m 00s\n"));
        assert!(!human.contains("Docs"));
        assert_eq!(Timing::of(&run), Some(timing), "timing is deterministic");
    }

    #[test]
    fn active_jobs_are_listed_without_reading_the_clock() {
        let run = evidence(
            r#"[
                {"name":"Rust","status":"success",
                 "started_at":"2026-12-27T10:00:10Z","completed_at":"2026-12-27T10:02:10Z"},
                {"name":"Windows","status":"in_progress","started_at":"2026-12-27T10:01:00Z"},
                {"name":"Fuzz","status":"queued"}
            ]"#,
        );
        let timing = Timing::of(&run).expect("timing");
        assert_eq!(timing.origin, "2026-12-27T10:00:00Z");
        assert!(!timing.finished);
        assert_eq!(timing.wall_elapsed_seconds, Some(130));
        let active: Vec<(&str, JobStatus, Option<u64>)> = timing
            .active
            .iter()
            .map(|job| (job.name.as_str(), job.status, job.start_delay_seconds))
            .collect();
        assert_eq!(
            active,
            [
                ("Windows", JobStatus::InProgress, Some(60)),
                ("Fuzz", JobStatus::Queued, None)
            ]
        );
        assert_eq!(timing.slowest.len(), 1, "unfinished jobs have no duration");
        let mut human = String::new();
        timing.render_human(&mut human);
        assert!(human.contains("2m 10s so far"));
        assert!(human.contains("    Windows: in_progress, started 1m 00s after the run start\n"));
        assert!(human.contains("    Fuzz: queued\n"));
    }

    #[test]
    fn lists_keep_the_longest_five_with_ties_in_name_order() {
        let jobs: Vec<String> = ["F", "E", "D", "C", "B", "A"]
            .iter()
            .map(|name| {
                format!(
                    r#"{{"name":"{name}","status":"success","started_at":"2026-12-27T10:00:00Z","completed_at":"2026-12-27T10:01:00Z"}}"#
                )
            })
            .collect();
        let timing = Timing::of(&evidence(&format!("[{}]", jobs.join(",")))).expect("timing");
        let names: Vec<&str> = timing.slowest.iter().map(|job| job.name.as_str()).collect();
        assert_eq!(names, ["A", "B", "C", "D", "E"]);
        assert_eq!(timing.start_delays[0].start_delay_seconds, Some(0));
    }
}
