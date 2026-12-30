use super::*;

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

fn hook(start: u128, duration: u128) -> HookReport {
    serde_json::from_value(serde_json::json!({
        "schema_version": 2,
        "ok": true,
        "hook": "pre-push",
        "started_at_unix_ms": start,
        "duration_ms": duration,
        "status": "passed",
        "steps": [
            {"number": 1, "name": "Lint", "status": "passed", "duration_ms": 3000,
             "command": "pnpm lint", "output": "private output"},
            {"number": 2, "name": "Test", "status": "passed", "duration_ms": 7000,
             "command": "pnpm test"}
        ]
    }))
    .unwrap()
}

fn at(seconds: i64) -> String {
    // 2026-12-27T10:00:00Z plus `seconds`, below one hour.
    format!("2026-12-27T10:{:02}:{:02}Z", seconds / 60, seconds % 60)
}

const BASE_MS: i64 = 1_798_365_600_000;

fn job(id: u64, name: &str, queued: i64, started: i64, completed: i64) -> Value {
    serde_json::json!({
        "id": id, "run_id": 7, "run_attempt": 1, "name": name,
        "status": "completed", "conclusion": "success", "head_sha": SHA,
        "created_at": at(queued), "started_at": at(started), "completed_at": at(completed),
        "html_url": "https://example.invalid/private", "runner_name": "private-runner",
        "steps": [
            {"name": "Set up", "status": "completed", "conclusion": "success", "number": 1,
             "started_at": at(started), "completed_at": at(started + 5)},
            {"name": "Build", "status": "completed", "conclusion": "success", "number": 2,
             "started_at": at(started + 5), "completed_at": at(completed)},
            {"name": "Skipped", "status": "completed", "conclusion": "skipped", "number": 3,
             "started_at": at(started - 60), "completed_at": at(completed)}
        ]
    })
}

fn skipped(id: u64, name: &str) -> Value {
    let mut job = job(id, name, 0, 0, 0);
    job["conclusion"] = "skipped".into();
    job
}

fn page(jobs: Vec<Value>) -> JobsFile {
    let total = jobs.len();
    parse_jobs(&serde_json::json!({"total_count": total, "jobs": jobs}).to_string()).unwrap()
}

fn release(
    hook: Option<&HookReport>,
    ci: Vec<Value>,
    publish: Option<Vec<Value>>,
    budget: Option<Duration>,
) -> ReleaseTiming {
    let mut files = vec![(Stage::Ci, 1, page(ci))];
    if let Some(publish) = publish {
        files.push((Stage::Publish, 1, page(publish)));
    }
    build(hook, &files, Some("0123456"), budget)
}

#[test]
fn combines_the_hook_concurrent_jobs_and_publication_counting_overlaps_once() {
    // The hook runs 10 s; CI jobs are queued 2 s after and overlap; publication waits 20 s.
    let hook = hook(u128::try_from(BASE_MS - 12_000).unwrap(), 10_000);
    let timing = release(
        Some(&hook),
        vec![
            job(1, "Lint", 0, 5, 65),
            job(2, "Test", 0, 10, 130),
            job(3, "Build", 1, 4, 100),
        ],
        Some(vec![job(4, "Deploy", 150, 165, 240)]),
        Some(Duration::from_secs(300)),
    );
    assert!(timing.verified, "{:?}", timing.problems);
    assert!(timing.ok());
    assert_eq!(timing.head_sha.as_deref(), Some(SHA));
    assert_eq!(timing.elapsed_ms, Some(252_000));
    // Hook 10 s + CI 130 s + publication 90 s; the 2 s handoff and 20 s wait are idle.
    assert_eq!(timing.active_ms, Some(230_000));
    assert_eq!(timing.idle_ms, Some(22_000));
    assert_eq!(timing.peak_concurrency, 3);
    let ci = &timing.stages[1];
    assert_eq!((ci.stage, ci.jobs, ci.wall_ms), (Stage::Ci, 3, 130_000));
    assert_eq!(ci.runner_ms, 60_000 + 120_000 + 96_000);
    assert_eq!(
        (ci.queue_ms_max, ci.queue_ms_total, ci.queue_unknown_jobs),
        (Some(10_000), Some(18_000), 0)
    );
    assert_eq!(timing.stages[0].slowest_step.as_ref().unwrap().name, "Test");
    // The most expensive job of each hosted stage, not just the one that finished last.
    let longest = ci.longest_job.as_ref().unwrap();
    assert_eq!(
        (longest.name.as_str(), longest.duration_ms),
        ("Test", Some(120_000))
    );
    let step = longest.slowest_step.as_ref().unwrap();
    assert_eq!((step.name.as_str(), step.duration_ms), ("Build", 115_000));
    let deploy = timing.stages[2].longest_job.as_ref().unwrap();
    assert_eq!(
        (deploy.name.as_str(), deploy.duration_ms),
        ("Deploy", Some(75_000))
    );
    let finishing = timing.finishing_job.as_ref().unwrap();
    assert_eq!(
        (finishing.stage, finishing.name.as_str()),
        (Stage::Publish, "Deploy")
    );
    let step = finishing.slowest_step.as_ref().unwrap();
    assert_eq!((step.name.as_str(), step.duration_ms), ("Build", 70_000));
    let budget = timing.budget.as_ref().unwrap();
    assert!(budget.counted && !budget.exceeded);
    assert_eq!(budget.margin_ms, Some(48_000));
    assert_eq!(timing.jobs[0].name, "Lint");
    assert_eq!(timing.jobs[0].start_ms, Some(12_000));

    let text = serde_json::to_string(&timing).unwrap();
    for private in ["pnpm", "private", "example.invalid"] {
        assert!(!text.contains(private), "{private}: {text}");
    }
}

#[test]
fn queue_time_is_unknown_without_a_usable_created_at() {
    let mut missing = job(1, "Lint", 0, 5, 65);
    missing["created_at"] = Value::Null;
    let timing = release(None, vec![missing, job(2, "Test", 0, 10, 30)], None, None);
    assert!(timing.verified, "{:?}", timing.problems);
    let lint = timing.jobs.iter().find(|job| job.id == 1).unwrap();
    assert_eq!((lint.queue_ms, lint.duration_ms), (None, Some(60_000)));
    let ci = &timing.stages[0];
    assert_eq!((ci.queue_ms_max, ci.queue_unknown_jobs), (Some(10_000), 1));

    // A reused job of a partial re-run: created after it started and even after it finished.
    let reused = job(1, "Lint", 200, 5, 65);
    let timing = release(None, vec![reused], None, None);
    assert!(!timing.verified);
    assert!(
        timing
            .problems
            .iter()
            .any(|problem| problem.contains("out of order"))
    );
    let ci = &timing.stages[0];
    assert_eq!((ci.wall_ms, ci.active_ms), (60_000, 60_000));
    assert_eq!(
        (ci.queue_ms_max, ci.queue_ms_total, ci.queue_unknown_jobs),
        (None, None, 1)
    );
    assert_eq!(timing.jobs[0].queue_ms, None);
    assert_eq!(timing.jobs[0].start_ms, Some(0));
    assert_eq!(timing.elapsed_ms, Some(60_000));
}

#[test]
fn reaching_the_budget_exactly_is_a_miss() {
    let timing = release(
        None,
        vec![job(1, "Lint", 0, 0, 60)],
        None,
        Some(Duration::from_secs(60)),
    );
    assert!(timing.verified);
    assert!(timing.budget.as_ref().unwrap().exceeded);
    assert!(!timing.ok());
}

#[test]
fn failed_partial_or_mismatched_data_never_passes_the_budget() {
    let budget = Some(Duration::from_secs(3600));
    let check = |timing: ReleaseTiming, needle: &str| {
        assert!(!timing.verified, "{needle}");
        assert!(!timing.ok(), "{needle}");
        let budget = timing.budget.as_ref().unwrap();
        assert!(!budget.counted, "{needle}");
        assert!(
            timing
                .problems
                .iter()
                .any(|problem| problem.contains(needle)),
            "{needle}: {:?}",
            timing.problems
        );
    };

    let mut failed = job(2, "Test", 0, 1, 30);
    failed["conclusion"] = "failure".into();
    check(
        release(None, vec![job(1, "Lint", 0, 0, 10), failed], None, budget),
        "concluded failure",
    );

    let mut running = job(2, "Test", 0, 1, 30);
    running["status"] = "in_progress".into();
    running["conclusion"] = Value::Null;
    check(release(None, vec![running], None, budget), "not completed");

    let partial = parse_jobs(
        &serde_json::json!({"total_count": 3, "jobs": [job(1, "Lint", 0, 0, 10)]}).to_string(),
    )
    .unwrap();
    check(
        build(None, &[(Stage::Ci, 1, partial)], None, budget),
        "lists 1 of 3 jobs",
    );

    let mut other = job(9, "Deploy", 20, 21, 40);
    other["head_sha"] = "fedcba9876543210fedcba9876543210fedcba98".into();
    check(
        release(
            None,
            vec![job(1, "Lint", 0, 0, 10)],
            Some(vec![other]),
            budget,
        ),
        "different commits",
    );

    for invalid in ["0123456", "z123456789abcdef0123456789abcdef01234567"] {
        let mut odd = job(1, "Lint", 0, 0, 10);
        odd["head_sha"] = invalid.into();
        check(release(None, vec![odd], None, budget), "invalid commit");
    }

    check(
        build(
            None,
            &[(Stage::Ci, 1, page(vec![job(1, "Lint", 0, 0, 10)]))],
            Some("abcdef0"),
            budget,
        ),
        "not abcdef0",
    );

    check(
        release(
            None,
            vec![job(1, "Lint", 0, 0, 10)],
            Some(vec![skipped(2, "Deploy")]),
            budget,
        ),
        "no publish job ran",
    );

    // The hook finished after CI was queued: it describes another push.
    let late = hook(u128::try_from(BASE_MS).unwrap(), 5_000);
    check(
        release(Some(&late), vec![job(1, "Lint", 0, 0, 10)], None, budget),
        "another push",
    );

    let mut contradictory = hook(u128::try_from(BASE_MS - 20_000).unwrap(), 10_000);
    contradictory.ok = Some(false);
    check(
        release(
            Some(&contradictory),
            vec![job(1, "Lint", 0, 0, 10)],
            None,
            budget,
        ),
        "disagrees",
    );

    let mut focused = hook(u128::try_from(BASE_MS - 20_000).unwrap(), 1_000);
    focused.steps[0].status = LocalCiStatus::Skipped;
    check(
        release(Some(&focused), vec![job(1, "Lint", 0, 0, 10)], None, budget),
        "incomplete",
    );

    let mut rerun = job(2, "Lint", 20, 20, 30);
    rerun["run_attempt"] = 2.into();
    check(
        release(None, vec![job(1, "Lint", 0, 0, 10), rerun], None, budget),
        "several attempts",
    );

    let changed = job(1, "Lint", 0, 0, 12);
    check(
        build(
            None,
            &[
                (Stage::Ci, 1, page(vec![job(1, "Lint", 0, 0, 10)])),
                (Stage::Ci, 2, page(vec![changed])),
            ],
            None,
            budget,
        ),
        "different data",
    );

    let mut backwards = job(1, "Lint", 0, 30, 10);
    backwards["steps"] = Value::Null;
    check(release(None, vec![backwards], None, budget), "out of order");

    check(build(None, &[], None, budget), "no CI jobs were supplied");
}

#[test]
fn identical_duplicates_and_skipped_jobs_are_counted_once_or_not_at_all() {
    let timing = build(
        None,
        &[
            (
                Stage::Ci,
                1,
                page(vec![job(1, "Lint", 0, 0, 10), skipped(3, "Optional")]),
            ),
            (Stage::Ci, 2, page(vec![job(1, "Lint", 0, 0, 10)])),
        ],
        None,
        None,
    );
    assert!(timing.verified, "{:?}", timing.problems);
    assert_eq!(timing.jobs.len(), 2);
    assert_eq!(timing.stages[0].jobs, 1);
    assert_eq!(timing.stages[0].skipped_jobs, 1);
    assert_eq!(timing.elapsed_ms, Some(10_000));
}

#[test]
fn reads_single_paginated_slurped_and_bare_responses() {
    let one = serde_json::json!({"total_count": 2, "jobs": [job(1, "A", 0, 0, 1)]});
    let two = serde_json::json!({"total_count": 2, "jobs": [job(2, "B", 0, 0, 1)]});
    let streamed = parse_jobs(&format!("{one}\n{two}")).unwrap();
    assert_eq!(streamed.jobs.len(), 2);
    assert_eq!(streamed.totals, BTreeSet::from([2]));
    let slurped = parse_jobs(&serde_json::json!([one, two]).to_string()).unwrap();
    assert_eq!(slurped.jobs.len(), 2);
    let bare = parse_jobs(&serde_json::json!([job(1, "A", 0, 0, 1)]).to_string()).unwrap();
    assert!(bare.totals.is_empty());
    assert!(parse_jobs("").is_err());
    assert!(parse_jobs(r#"{"workflow_runs": []}"#).is_err());
    assert!(parse_jobs("not json").is_err());
}

#[test]
fn overlapping_intervals_count_once_and_touching_jobs_do_not_overlap() {
    assert_eq!(union(vec![(0, 10), (5, 20), (30, 40)]), 30);
    assert_eq!(union(vec![(0, 10), (10, 20)]), 20);
    assert_eq!(union(Vec::new()), 0);
    assert_eq!(peak(&[(0, 10), (5, 20), (10, 30)]), 2);
    assert_eq!(peak(&[(0, 10), (10, 20)]), 1);
    assert!(normalize_sha("abc").is_err());
    assert!(normalize_sha("0123456z").is_err());
    assert_eq!(normalize_sha(" ABCDEF0 ").unwrap(), "abcdef0");
}

#[test]
fn readable_times_use_minutes_and_hours_for_long_releases() {
    assert_eq!(elapsed_time(1_234), "1.23s");
    assert_eq!(elapsed_time(59_999), "1m00.00s");
    assert_eq!(elapsed_time(8_980_350), "2h29m40.35s");
}
