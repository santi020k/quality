//! Normalized CI evidence: what a workflow run reported for one revision.

use std::collections::BTreeMap;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};

const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Evidence {
    #[serde(rename = "$schema", default, skip_serializing)]
    json_schema: Option<String>,
    pub(crate) schema_version: u32,
    pub(crate) revision: String,
    pub(crate) created_at: String,
    pub(crate) workflow: EvidenceWorkflow,
    pub(crate) jobs: Vec<EvidenceJob>,
    #[serde(default)]
    pub(crate) tools: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) environment: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EvidenceWorkflow {
    pub(crate) name: String,
    pub(crate) path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) event: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) url: Option<String>,
    /// When the current run attempt started (GitHub's `run_started_at`). Timing measures from here,
    /// or from `created_at` when it is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) started_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EvidenceJob {
    pub(crate) name: String,
    pub(crate) status: JobStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) failing_step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) needs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) url: Option<String>,
    /// When a runner started the job. Absent while it waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) started_at: Option<String>,
    /// When the job finished. Absent until it has a conclusion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) completed_at: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum JobStatus {
    Success,
    Failure,
    Cancelled,
    TimedOut,
    Skipped,
    Neutral,
    InProgress,
    Queued,
    Pending,
    #[serde(other)]
    Unknown,
}

impl JobStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
            Self::Skipped => "skipped",
            Self::Neutral => "neutral",
            Self::InProgress => "in_progress",
            Self::Queued => "queued",
            Self::Pending => "pending",
            Self::Unknown => "unknown",
        }
    }

    /// The job ran and did not succeed.
    pub(crate) fn is_failure(self) -> bool {
        matches!(self, Self::Failure | Self::Cancelled | Self::TimedOut)
    }

    /// The job has no final, usable result yet.
    pub(crate) fn is_incomplete(self) -> bool {
        matches!(
            self,
            Self::Neutral | Self::InProgress | Self::Queued | Self::Pending | Self::Unknown
        )
    }

    /// Lower is worse; used to pick one result when a display name repeats.
    fn rank(self) -> u8 {
        if self.is_failure() {
            0
        } else if self.is_incomplete() {
            1
        } else if self == Self::Skipped {
            2
        } else {
            3
        }
    }
}

impl Evidence {
    pub(crate) fn parse(text: &str) -> Result<Self> {
        let evidence: Self = serde_json::from_str(text)?;
        if evidence.schema_version != SCHEMA_VERSION {
            bail!(
                "schema_version {} is not supported; use {SCHEMA_VERSION}",
                evidence.schema_version
            );
        }
        let revision = &evidence.revision;
        if !matches!(revision.len(), 40 | 64)
            || !revision.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            bail!("revision must be a full 40- or 64-character hex commit SHA");
        }
        parse_timestamp(&evidence.created_at)?;
        if evidence.workflow.name.trim().is_empty() || evidence.workflow.path.trim().is_empty() {
            bail!("workflow.name and workflow.path must not be empty");
        }
        if evidence.jobs.iter().any(|job| job.name.trim().is_empty()) {
            bail!("a job name must not be empty");
        }
        if let Some(started) = &evidence.workflow.started_at {
            parse_timestamp(started).map_err(|error| anyhow!("workflow.started_at: {error}"))?;
        }
        for job in &evidence.jobs {
            for (field, value) in [
                ("started_at", &job.started_at),
                ("completed_at", &job.completed_at),
            ] {
                if let Some(value) = value {
                    parse_timestamp(value)
                        .map_err(|error| anyhow!("job `{}` {field}: {error}", job.name))?;
                }
            }
        }
        Ok(evidence)
    }

    /// The Unix second that job timing is measured from: the run attempt's start, else creation.
    pub(crate) fn timing_origin_unix(&self) -> i64 {
        self.workflow
            .started_at
            .as_deref()
            .and_then(|started| parse_timestamp(started).ok())
            .unwrap_or_else(|| self.created_at_unix())
    }

    pub(crate) fn created_at_unix(&self) -> i64 {
        // Validated by `parse`; a hand-built value that fails reads as the epoch, which is stale.
        parse_timestamp(&self.created_at).unwrap_or(0)
    }

    /// The result for a display name. When a name repeats, the worst result wins.
    pub(crate) fn job(&self, name: &str) -> Option<&EvidenceJob> {
        self.jobs
            .iter()
            .filter(|job| job.name == name)
            .min_by_key(|job| job.status.rank())
    }

    /// A `gh` command that reruns the failed jobs of this run, when the run id is a plain number.
    pub(crate) fn rerun_failed_command(&self) -> Option<Vec<String>> {
        let run_id = self.workflow.run_id.as_deref()?;
        (!run_id.is_empty() && run_id.bytes().all(|byte| byte.is_ascii_digit())).then(|| {
            ["gh", "run", "rerun", run_id, "--failed"]
                .map(str::to_owned)
                .to_vec()
        })
    }
}

/// Evidence as the caller found it. Reading never fails; problems become findings.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum EvidenceSource {
    Missing,
    Invalid(String),
    Loaded(Box<Evidence>),
}

impl EvidenceSource {
    pub(crate) fn loaded(&self) -> Option<&Evidence> {
        match self {
            Self::Loaded(evidence) => Some(evidence.as_ref()),
            Self::Missing | Self::Invalid(_) => None,
        }
    }
}

/// Reads an RFC 3339 timestamp such as `2026-12-27T10:00:00Z` or `2026-12-27T12:00:00.5+02:00`
/// as Unix seconds.
pub(crate) fn parse_timestamp(text: &str) -> Result<i64> {
    let invalid = || anyhow!("`{text}` is not an RFC 3339 timestamp such as 2026-12-27T10:00:00Z");
    let bytes = text.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return Err(invalid());
    }
    let number = |start: usize, end: usize| -> Option<i64> {
        let digits = text.get(start..end)?;
        if digits.bytes().all(|byte| byte.is_ascii_digit()) {
            digits.parse().ok()
        } else {
            None
        }
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        number(0, 4),
        number(5, 7),
        number(8, 10),
        number(11, 13),
        number(14, 16),
        number(17, 19),
    ) else {
        return Err(invalid());
    };
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return Err(invalid());
    }
    let mut rest = text.get(19..).ok_or_else(invalid)?;
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return Err(invalid());
        }
        rest = &fraction[digits..];
    }
    let offset = match rest {
        "Z" | "z" => 0,
        _ => {
            let sign = match rest.as_bytes().first() {
                Some(b'+') => 1,
                Some(b'-') => -1,
                _ => return Err(invalid()),
            };
            if rest.len() != 6 || rest.as_bytes()[3] != b':' {
                return Err(invalid());
            }
            let parse = |part: &str| -> Option<i64> {
                part.bytes()
                    .all(|byte| byte.is_ascii_digit())
                    .then(|| part.parse().ok())
                    .flatten()
            };
            let (Some(hours), Some(minutes)) = (parse(&rest[1..3]), parse(&rest[4..6])) else {
                return Err(invalid());
            };
            if hours > 23 || minutes > 59 {
                return Err(invalid());
            }
            sign * (hours * 3600 + minutes * 60)
        }
    };
    let second = second.min(59);
    Ok(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let shifted_month = (month + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(crate) const REVISION: &str = "0123456789abcdef0123456789abcdef01234567";
    /// 2026-12-27T10:00:00Z.
    pub(crate) const CREATED: i64 = 1_798_365_600;

    pub(crate) fn evidence(jobs: &str) -> Evidence {
        Evidence::parse(&format!(
            r#"{{
                "schema_version": 1,
                "revision": "{REVISION}",
                "created_at": "2026-12-27T10:00:00Z",
                "workflow": {{ "name": "CI", "path": ".github/workflows/ci.yml",
                               "event": "pull_request", "run_id": "42" }},
                "jobs": {jobs},
                "tools": {{ "node": "v22.11.0", "rustc": "rustc 1.92.0 (abc 2026-01-01)" }},
                "environment": {{ "TZ": "UTC", "LANG": "C.UTF-8" }}
            }}"#
        ))
        .expect("fixture evidence is valid")
    }

    #[test]
    fn parses_timestamps() {
        assert_eq!(parse_timestamp("1970-01-01T00:00:00Z").ok(), Some(0));
        assert_eq!(
            parse_timestamp("2000-01-01T00:00:00Z").ok(),
            Some(946_684_800)
        );
        assert_eq!(parse_timestamp("2026-12-27T10:00:00Z").ok(), Some(CREATED));
        assert_eq!(
            parse_timestamp("2026-12-27T12:00:00.123+02:00").ok(),
            Some(CREATED)
        );
        assert_eq!(
            parse_timestamp("2026-12-27T05:30:00-04:30").ok(),
            Some(CREATED)
        );
        assert_eq!(
            parse_timestamp("2024-02-29T00:00:00Z").ok(),
            Some(1_709_164_800)
        );
        for bad in [
            "",
            "2026-12-27",
            "2026-12-27 10:00:00Z",
            "2026-13-01T00:00:00Z",
            "2025-02-29T00:00:00Z",
            "2026-12-27T10:00:00",
            "2026-12-27T10:00:00.Z",
            "2026-12-27T10:00:00+0200",
            "2026-12-27T10:00:00+2:00",
            "2026-12-27T1a:00:00Z",
        ] {
            assert!(parse_timestamp(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parses_and_validates_evidence() {
        let evidence = evidence(r#"[{"name":"Rust","status":"success"}]"#);
        assert_eq!(evidence.created_at_unix(), CREATED);
        assert_eq!(
            evidence.rerun_failed_command(),
            Some(
                ["gh", "run", "rerun", "42", "--failed"]
                    .map(str::to_owned)
                    .to_vec()
            )
        );
        let short = r#"{"schema_version":1,"revision":"abc1234","created_at":"2026-12-27T10:00:00Z","workflow":{"name":"CI","path":"x"},"jobs":[]}"#;
        assert!(Evidence::parse(short).is_err());
        assert!(Evidence::parse("{").is_err());
    }

    #[test]
    fn unknown_statuses_are_incomplete_and_repeated_names_take_the_worst() {
        let evidence = evidence(
            r#"[{"name":"Test","status":"success"},{"name":"Test","status":"timed_out"},
                {"name":"Odd","status":"startup_failure"}]"#,
        );
        assert_eq!(
            evidence.job("Test").map(|job| job.status),
            Some(JobStatus::TimedOut)
        );
        assert_eq!(
            evidence.job("Odd").map(|job| job.status),
            Some(JobStatus::Unknown)
        );
        assert!(JobStatus::Unknown.is_incomplete());
        assert!(evidence.job("None").is_none());
    }

    #[test]
    fn job_and_run_timestamps_are_optional_but_must_be_valid() {
        let timed = evidence(
            r#"[{"name":"Rust","status":"success",
                 "started_at":"2026-12-27T10:00:05Z","completed_at":"2026-12-27T10:01:05Z"}]"#,
        );
        assert_eq!(
            timed.jobs[0].started_at.as_deref(),
            Some("2026-12-27T10:00:05Z")
        );
        assert_eq!(timed.timing_origin_unix(), CREATED);
        let mut restarted = timed.clone();
        restarted.workflow.started_at = Some("2026-12-27T10:05:00Z".to_owned());
        assert_eq!(restarted.timing_origin_unix(), CREATED + 300);
        let round_trip =
            Evidence::parse(&serde_json::to_string(&restarted).expect("evidence serializes"))
                .expect("serialized evidence parses");
        assert_eq!(round_trip, restarted);

        let base = r#"{"schema_version":1,"revision":"0123456789abcdef0123456789abcdef01234567","created_at":"2026-12-27T10:00:00Z","workflow":{"name":"CI","path":"x"JOB_RUN},"jobs":[{"name":"Rust","status":"success"JOB}]}"#;
        let bad_job = base
            .replace("JOB_RUN", "")
            .replace("JOB", r#","started_at":"yesterday""#);
        let error = Evidence::parse(&bad_job).expect_err("bad job timestamp");
        assert!(
            error.to_string().contains("job `Rust` started_at"),
            "{error}"
        );
        let bad_run = base
            .replace("JOB_RUN", r#","started_at":"2026-12-27""#)
            .replace("JOB", "");
        assert!(Evidence::parse(&bad_run).is_err());
    }

    #[test]
    fn rerun_commands_need_a_numeric_run_id() {
        let mut evidence = evidence("[]");
        evidence.workflow.run_id = Some("1; rm -rf /".to_owned());
        assert_eq!(evidence.rerun_failed_command(), None);
    }
}
