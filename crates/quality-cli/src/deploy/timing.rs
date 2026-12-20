//! One event per phase, including a single duration for a shared build.
//! Never copy command arguments, URLs, output, or credential values into timings.
use std::collections::BTreeSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde_json::{Value, json};

use super::plan::DeployPlan;

fn emit(event: Value) {
    static WRITER: Mutex<()> = Mutex::new(());
    let _lock = WRITER.lock().unwrap_or_else(|err| err.into_inner());
    for variable in ["QUALITY_DEPLOY_TIMINGS", "GITHUB_STEP_SUMMARY"] {
        let Some(path) = std::env::var_os(variable).filter(|s| !s.is_empty()) else {
            continue;
        };
        let line = if variable == "GITHUB_STEP_SUMMARY" {
            format!("- Quality `{event}`\n")
        } else {
            format!("{event}\n")
        };
        if let Err(err) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut f| f.write_all(line.as_bytes()))
        {
            eprintln!("Could not write {variable}: {err}");
        }
    }
}

pub fn measure<T>(phase: &str, id: &str, run: impl FnOnce() -> Result<T>) -> Result<T> {
    let start = Instant::now();
    let result = run();
    emit(
        json!({"phase":phase,"target":id,"duration_ms":start.elapsed().as_millis(),"passed":result.is_ok()}),
    );
    result
}

pub fn skipped(phase: &str, id: &str, reason: &str) {
    emit(json!({"phase":phase,"target":id,"skip_reason":reason}));
}

pub fn plan(plan: &DeployPlan, elapsed: Duration) {
    let targets: Vec<_> = plan
        .targets
        .iter()
        .filter(|t| t.deploy)
        .map(|t| &t.id)
        .collect();
    emit(
        json!({"phase":"plan","duration_ms":elapsed.as_millis(),"target_count":targets.len(),"targets":targets}),
    );
    for t in plan.targets.iter().filter(|t| !t.deploy) {
        emit(json!({"phase":"deploy","target":t.id,"skip_reason":t.reason}));
    }
}

pub fn build(targets: &BTreeSet<String>, elapsed: Duration, passed: bool) {
    emit(
        json!({"phase":"build","targets":targets,"duration_ms":elapsed.as_millis(),"passed":passed}),
    );
}
