//! Read-only adapters for the release readiness evaluator.
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::cli::{CiOutputFormat, ParityArgs, ReadinessArgs, ReadinessGenerateArgs};
use crate::config::Config;
use crate::readiness::*;

fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let data = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    serde_json::from_slice(&data).with_context(|| format!("invalid JSON in {}", path.display()))
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let output = crate::git::isolated_command(root).args(args).output()?;
    ensure!(
        output.status.success(),
        "cannot inspect the checkout with git {}",
        args[0]
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

// Never interpret a policy entry as an executable, shell fragment or environment variable.
fn version(root: &Path, tool: &str) -> Option<String> {
    let (program, arg) = match tool {
        "node" | "pnpm" | "npm" | "rustc" | "cargo" | "swift" | "git" | "java" | "go"
        | "python3" => (tool, if tool == "go" { "version" } else { "--version" }),
        "rust" => ("rustc", "--version"),
        "xcode" => ("xcodebuild", "-version"),
        "quality" => return Some(env!("CARGO_PKG_VERSION").to_owned()),

        _ => return None,
    };
    let result = Command::new(program)
        .current_dir(root)
        .arg(arg)
        .env("COREPACK_ENABLE_NETWORK", "0")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .output()
        .ok()?;
    if !result.status.success() {
        return None;
    }
    reported_version(&String::from_utf8(result.stdout).ok()?)
}

/// The version on the first line of a tool's output, keeping its prerelease so an exact
/// comparison can tell `rustc 1.93.0-nightly (…)` from `1.93.0`. Build metadata is dropped.
fn reported_version(output: &str) -> Option<String> {
    let pattern =
        regex::Regex::new(r"[0-9]+(?:\.[0-9]+)+(?:-[0-9A-Za-z]+(?:[.-][0-9A-Za-z]+)*)?").ok()?;
    Some(pattern.find(output.lines().next()?)?.as_str().to_owned())
}

fn query<T: DeserializeOwned>(root: &Path, endpoint: &str, filter: &str) -> Result<T> {
    let output = crate::gh::command(Path::new("gh"), root)
        .args(["api", endpoint, "--jq", filter])
        .env("GH_PROMPT_DISABLED", "1")
        .output()
        .context("install the GitHub CLI or supply --evidence")?;
    ensure!(
        output.status.success(),
        "could not read {endpoint} with gh. Check repository and Actions read access"
    );
    serde_json::from_slice(&output.stdout)
        .with_context(|| format!("unexpected GitHub response at {endpoint}"))
}

#[derive(Deserialize, PartialEq)]
struct Revision {
    head: String,
    base: String,
}

#[derive(Deserialize)]
struct Run {
    id: u64,
    workflow_id: u64,
    path: String,
    name: String,
    created_at: String,
    #[serde(default)]
    run_started_at: Option<String>,
    html_url: String,
    head_sha: String,
    pull_requests: Vec<Pull>,
}

/// The workflow definition behind a run. A run's `name` is its `run-name` when the workflow sets
/// one, so the workflow's own name comes from here.
#[derive(Deserialize)]
struct Workflow {
    name: String,
    path: String,
}

#[derive(Deserialize)]
struct Pull {
    number: u64,
    head: Sha,
    base: Sha,
}
#[derive(Deserialize)]
struct Sha {
    sha: String,
}

#[derive(Deserialize)]
struct HostedJob {
    name: String,
    head_sha: String,
    #[serde(default)]
    status: Option<String>,
    conclusion: Option<String>,
    #[serde(default)]
    started_at: Option<String>,
    #[serde(default)]
    completed_at: Option<String>,
    step: Option<String>,
    html_url: String,
}

/// A timestamp GitHub reported, kept only when it reads as RFC 3339 so timing never fails
/// collection.
fn timestamp(value: Option<&str>) -> Option<&str> {
    value.filter(|value| parse_timestamp(value).is_ok())
}

impl HostedJob {
    /// The normalized evidence record. A job without a conclusion keeps GitHub's `in_progress` or
    /// `queued`, and any other waiting state reads as `pending`. GitHub fills `started_at` for a
    /// job that is still queued, so it is kept only once the job runs or has finished.
    fn record(&self) -> serde_json::Value {
        let status = match (self.conclusion.as_deref(), self.status.as_deref()) {
            (Some(conclusion), _) => conclusion,
            (None, Some(status @ ("in_progress" | "queued"))) => status,
            _ => "pending",
        };
        let running = self.conclusion.is_some() || self.status.as_deref() == Some("in_progress");
        let started = timestamp(self.started_at.as_deref()).filter(|_| running);
        let completed =
            timestamp(self.completed_at.as_deref()).filter(|_| self.conclusion.is_some());
        let mut record = serde_json::json!({
            "name": self.name, "status": status, "failing_step": self.step, "url": self.html_url
        });
        if let Some(started) = started {
            record["started_at"] = started.into();
        }
        if let Some(completed) = completed {
            record["completed_at"] = completed.into();
        }
        record
    }
}

fn collect(root: &Path, number: u64, policies: &[Policy]) -> Result<(Revision, Vec<Evidence>)> {
    let workflows: Vec<&str> = policies.iter().map(|p| p.workflow.path.as_str()).collect();
    let config = Config::load_or_default(root)?;
    let repository = crate::release::github_repository(
        root,
        config
            .release
            .as_ref()
            .and_then(|settings| settings.repository.as_deref()),
    )?;
    let prefix = format!("repos/{repository}");
    let revision = || {
        query::<Revision>(
            root,
            &format!("{prefix}/pulls/{number}"),
            "{head:.head.sha,base:.base.sha}",
        )
    };
    let target = revision()?;
    ensure!(
        target.head.len() == 40 && target.head.bytes().all(|ch| ch.is_ascii_hexdigit()),
        "invalid PR revision"
    );
    let mut latest = BTreeMap::<String, Run>::new();
    for page in 1..=10 {
        let runs: Vec<Run> = query(
            root,
            &format!(
                "{prefix}/actions/runs?event=pull_request&head_sha={}&per_page=100&page={page}",
                target.head
            ),
            "[.workflow_runs[]|{id,workflow_id,path,head_sha,pull_requests,name,created_at,run_started_at,html_url}]",
        )?;
        let count = runs.len();
        for run in runs {
            let file = run.path.as_str();
            if !workflows.contains(&file)
                || run.head_sha != target.head
                || !run.pull_requests.iter().any(|pr| {
                    pr.number == number && pr.head.sha == target.head && pr.base.sha == target.base
                })
            {
                continue;
            }
            if latest.get(file).is_none_or(|old| old.id < run.id) {
                latest.insert(file.to_owned(), run);
            }
        }
        if count < 100 {
            break;
        }
        ensure!(page < 10, "too many workflow runs to verify this revision");
    }
    let mut evidence = Vec::new();
    for (workflow, run) in latest {
        let id = run.id;
        let expected = policies
            .iter()
            .find(|p| p.workflow.path == workflow)
            .map(|p| p.workflow.name.as_str());
        // A custom `run-name` replaces the run's name. Read the workflow's own name from the
        // workflow the run belongs to, and confirm that workflow is the file the policy names.
        let name = if expected == Some(run.name.as_str()) {
            run.name
        } else {
            let definition: Workflow = query(
                root,
                &format!("{prefix}/actions/workflows/{}", run.workflow_id),
                "{name,path}",
            )?;
            ensure!(
                definition.path == workflow,
                "workflow run {id} belongs to a different workflow file"
            );
            definition.name
        };
        let mut jobs = Vec::new();
        for page in 1..=10 {
            let batch: Vec<HostedJob> = query(
                root,
                &format!("{prefix}/actions/runs/{id}/jobs?filter=latest&per_page=100&page={page}"),
                r#"[.jobs[]|{name,head_sha,status,conclusion,started_at,completed_at,html_url,step:([.steps[]?|select(.conclusion=="failure")|.name][0])}]"#,
            )?;
            let count = batch.len();
            for job in batch {
                ensure!(
                    job.head_sha == target.head,
                    "job revision differs from PR head"
                );
                jobs.push(job.record());
            }
            if count < 100 {
                break;
            }
            ensure!(page < 10, "too many jobs to verify workflow run {id}");
        }
        let mut identity = serde_json::json!({
            "name":name,"path":workflow,"event":"pull_request","run_id":id.to_string(),"url":run.html_url
        });
        if let Some(started) = timestamp(run.run_started_at.as_deref()) {
            identity["started_at"] = started.into();
        }
        let normalized = serde_json::json!({
            "schema_version":1,"revision":target.head,"created_at":run.created_at,
            "workflow":identity, "jobs":jobs, "tools":{}, "environment":{}
        });
        evidence.push(Evidence::parse(&normalized.to_string())?);
    }
    ensure!(
        revision()? == target,
        "pull request changed during collection, retry the report"
    );
    Ok((target, evidence))
}

fn entries(path: &Path) -> Result<Vec<serde_json::Value>> {
    ensure!(
        fs::metadata(path)
            .with_context(|| format!("cannot open {}", path.display()))?
            .len()
            <= 8 * 1024 * 1024,
        "input exceeds 8 MiB"
    );
    match read(path)? {
        serde_json::Value::Array(rows) => Ok(rows),
        row => Ok(vec![row]),
    }
}

fn policies(root: &Path, options: &ParityArgs) -> Result<Vec<Policy>> {
    let path = root.join(&options.policy);
    let mut paths = std::collections::BTreeSet::new();
    let mut items = Vec::new();
    for row in entries(&path)? {
        let policy = Policy::parse(&row.to_string())
            .with_context(|| format!("invalid policy in {}", path.display()))?;
        ensure!(
            paths.insert(policy.workflow.path.clone()),
            "duplicate workflow {}",
            policy.workflow.path
        );
        items.push(policy);
    }
    ensure!(
        !items.is_empty(),
        "at least one workflow policy is required"
    );
    Ok(items)
}

fn offline(root: &Path, path: Option<&Path>) -> Result<Vec<Evidence>> {
    let Some(path) = path else {
        return Ok(Vec::new());
    };
    entries(&root.join(path))?
        .into_iter()
        .map(|row| Evidence::parse(&row.to_string()))
        .collect()
}

fn local(root: &Path, policies: &[Policy]) -> Result<LocalSnapshot> {
    let mut tools = BTreeMap::new();
    let mut environment = BTreeMap::new();
    for policy in policies {
        for tool in &policy.tools {
            if !tools.contains_key(&tool.name)
                && let Some(value) = version(root, &tool.name)
            {
                tools.insert(tool.name.clone(), value);
            }
        }
        for setting in &policy.environment {
            ensure!(
                matches!(
                    setting.name.as_str(),
                    "OS" | "ARCH"
                        | "TZ"
                        | "LANG"
                        | "LC_ALL"
                        | "NODE_ENV"
                        | "CI"
                        | "RUSTUP_TOOLCHAIN"
                        | "DEVELOPER_DIR"
                ),
                "unsupported environment setting {}",
                setting.name
            );
            let value = match setting.name.as_str() {
                "OS" => Some(std::env::consts::OS.to_owned()),
                "ARCH" => Some(std::env::consts::ARCH.to_owned()),
                name => std::env::var(name).ok(),
            };
            if let Some(value) = value {
                environment.insert(setting.name.clone(), value);
            }
        }
    }
    Ok(LocalSnapshot { tools, environment })
}

fn emit(policies: &[Policy], reports: Vec<Report>, format: CiOutputFormat) -> Result<bool> {
    let ok = reports.iter().all(|r| r.ok);
    match format {
        CiOutputFormat::Pretty => {
            for (policy, report) in policies.iter().zip(&reports) {
                println!(
                    "{}\n{}",
                    policy.workflow.path.escape_default(),
                    report.render_human()
                );
            }
            if reports.len() > 1 {
                println!(
                    "{} of {} workflows passed.",
                    reports.iter().filter(|r| r.ok).count(),
                    reports.len()
                );
            }
        }
        CiOutputFormat::Json => {
            let workflows: BTreeMap<_, _> = policies
                .iter()
                .zip(&reports)
                .map(|(p, r)| (&p.workflow.path, r))
                .collect();
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &serde_json::json!({"schema_version":1,"ok":ok,"workflows":workflows})
                )?
            );
        }
    }
    Ok(ok)
}

fn sources(policies: &[Policy], evidence: Vec<Evidence>) -> Result<Vec<EvidenceSource>> {
    let mut by_path = BTreeMap::new();
    for run in evidence {
        let path = run.workflow.path.clone();
        ensure!(
            by_path.insert(path, run).is_none(),
            "multiple reports for the same workflow"
        );
    }
    Ok(policies
        .iter()
        .map(|p| {
            by_path
                .remove(&p.workflow.path)
                .map_or(EvidenceSource::Missing, |run| {
                    EvidenceSource::Loaded(Box::new(run))
                })
        })
        .collect())
}

fn check_identity(policies: &[Policy], sources: &mut [EvidenceSource]) {
    for (policy, source) in policies.iter().zip(sources) {
        if !source.loaded().is_some_and(|e| {
            e.workflow.name == policy.workflow.name
                && policy
                    .workflow
                    .event
                    .as_ref()
                    .is_none_or(|event| e.workflow.event.as_ref() == Some(event))
        }) {
            *source = EvidenceSource::Invalid("missing or mismatched workflow identity".into());
        }
    }
}

pub fn parity(root: &Path, options: ParityArgs, path: Option<&Path>) -> Result<bool> {
    let policies = policies(root, &options)?;
    let snapshot = local(root, &policies)?;
    let mut sources = sources(&policies, offline(root, path)?)?;
    if path.is_some() {
        check_identity(&policies, &mut sources);
    }
    let reports = policies
        .iter()
        .zip(&sources)
        .map(|(p, s)| ci_parity(p, &snapshot, s))
        .collect();
    emit(&policies, reports, options.format)
}

const MAX_WORKFLOW_BYTES: u64 = 1024 * 1024;

fn workflow_text(root: &Path, path: &str) -> Result<String> {
    let file = root.join(path);
    let size = fs::metadata(&file)
        .with_context(|| format!("cannot open {path}"))?
        .len();
    ensure!(size <= MAX_WORKFLOW_BYTES, "{path} exceeds 1 MiB");
    fs::read_to_string(&file).with_context(|| format!("cannot read {path}"))
}

/// Every workflow file that runs on `pull_request`, sorted by path.
fn pull_request_workflows(root: &Path) -> Result<Vec<String>> {
    let directory = root.join(".github/workflows");
    let mut paths = Vec::new();
    for entry in fs::read_dir(&directory)
        .with_context(|| format!("cannot read {}; pass --workflow PATH", directory.display()))?
    {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !entry.file_type()?.is_file() || !(name.ends_with(".yml") || name.ends_with(".yaml")) {
            continue;
        }
        let path = format!(".github/workflows/{name}");
        if runs_on_pull_request(&workflow_text(root, &path)?)
            .with_context(|| format!("invalid workflow {path}"))?
        {
            paths.push(path);
        }
    }
    paths.sort();
    ensure!(
        !paths.is_empty(),
        "no workflow in .github/workflows runs on pull_request; pass --workflow PATH"
    );
    Ok(paths)
}

/// Reads a reusable workflow that a generated workflow calls. The generator has already confined
/// `path` to a file directly in `.github/workflows`; this also refuses symbolic links and any file
/// whose real location is not that directory inside the repository, so a call never reads outside
/// the checkout.
fn called_workflow(root: &Path, path: &str) -> Result<String> {
    ensure!(
        workflow_path(Path::new(path))? == path,
        "{} is not a workflow file directly in .github/workflows",
        path.escape_default()
    );
    let file = root.join(path);
    let metadata = fs::symlink_metadata(&file).with_context(|| format!("cannot open {path}"))?;
    ensure!(
        metadata.file_type().is_file(),
        "{path} is not a regular file"
    );
    let base = fs::canonicalize(root).with_context(|| format!("cannot open {}", root.display()))?;
    let directory = fs::canonicalize(root.join(".github/workflows"))
        .context("cannot open .github/workflows")?;
    let resolved = fs::canonicalize(&file).with_context(|| format!("cannot open {path}"))?;
    ensure!(
        directory.starts_with(&base) && resolved.parent() == Some(directory.as_path()),
        "{path} is outside the repository's .github/workflows"
    );
    workflow_text(root, path)
}

fn relative_workflow(root: &Path, path: &Path) -> Result<String> {
    if !path.is_absolute() {
        return workflow_path(path);
    }
    let base = fs::canonicalize(root).with_context(|| format!("cannot open {}", root.display()))?;
    let file = fs::canonicalize(path).with_context(|| format!("cannot open {}", path.display()))?;
    let relative = file
        .strip_prefix(&base)
        .with_context(|| format!("{} is outside the repository", path.display()))?;
    workflow_path(relative)
}

fn write_policy(root: &Path, path: &Path, text: &str, force: bool) -> Result<()> {
    use std::io::Write as _;
    // Reject links in the checkout, including a dangling destination. For an explicitly
    // chosen absolute path elsewhere, inspect the destination itself.
    for entry in path
        .ancestors()
        .take_while(|entry| *entry == path || entry.starts_with(root) && *entry != root)
    {
        ensure!(
            !entry.is_symlink(),
            "refusing to write {}: {} is a symbolic link",
            path.display(),
            entry.display()
        );
    }
    if force {
        ensure!(
            !path.try_exists()? || path.is_file(),
            "refusing to write {}: it is not a regular file",
            path.display()
        );
        return crate::atomic::write(path, text.as_bytes());
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                anyhow::anyhow!(
                    "{} already exists; pass --force to replace it",
                    path.display()
                )
            } else {
                anyhow::Error::new(error).context(format!("cannot write {}", path.display()))
            }
        })?;
    file.write_all(text.as_bytes())
        .with_context(|| format!("cannot write {}", path.display()))
}

/// Prints, or writes, a policy generated from workflow definitions. It never runs a workflow
/// command and never reads the network.
///
/// Automatic discovery skips a valid workflow that has no job whose display name is known, and
/// reports it as omitted. That preview is never written: `--write` then fails, so a policy file is
/// complete for the workflows it was asked to cover. A workflow named with `--workflow`, and every
/// invalid workflow, stops generation instead.
pub fn generate(root: &Path, args: ReadinessGenerateArgs) -> Result<bool> {
    let discovered = args.workflow.is_empty();
    let paths = if discovered {
        pull_request_workflows(root)?
    } else {
        args.workflow
            .iter()
            .map(|path| relative_workflow(root, path))
            .collect::<Result<Vec<_>>>()?
    };
    let resolve = |path: &str| called_workflow(root, path);
    let mut generated: Vec<Generated> = Vec::new();
    let mut omitted: Vec<String> = Vec::new();
    let mut omission_notes: Vec<GenerationNote> = Vec::new();
    for path in &paths {
        match generate_policy(path, &workflow_text(root, path)?, Some(&resolve)) {
            Ok(item) => generated.push(item),
            Err(error) => {
                let notes = Generated::omitted(&error)
                    .filter(|_| discovered)
                    .map(<[GenerationNote]>::to_vec);
                let Some(notes) = notes else {
                    return Err(
                        error.context(format!("cannot generate a readiness policy from {path}"))
                    );
                };
                omitted.push(path.clone());
                omission_notes.extend(notes);
            }
        }
    }
    let omitted_list = || {
        omitted
            .iter()
            .map(|path| path.escape_default().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    ensure!(
        !generated.is_empty(),
        "no job in the discovered workflows ({}) has a display name that is known before the workflow runs; write the policy by hand",
        omitted_list()
    );
    ensure!(
        !args.write || omitted.is_empty(),
        "not writing {}: discovery left out {}, so the policy would be incomplete. Run without --write to preview it, then pass --workflow for each workflow to include",
        args.options.policy.display(),
        omitted_list()
    );
    let document = policy_document(&generated)?;
    let text = format!("{}\n", serde_json::to_string_pretty(&document)?);
    let written = if args.write {
        write_policy(root, &root.join(&args.options.policy), &text, args.force)?;
        Some(args.options.policy.display().to_string())
    } else {
        None
    };
    let notes: Vec<&GenerationNote> = generated
        .iter()
        .flat_map(|item| &item.notes)
        .chain(&omission_notes)
        .collect();
    match args.options.format {
        CiOutputFormat::Pretty => {
            match &written {
                Some(path) => println!("Wrote {}", path.escape_default()),
                None => print!("{text}"),
            }
            for note in &notes {
                eprintln!("{}", note.render());
            }
            if !omitted.is_empty() {
                eprintln!(
                    "Omitted {} of {} discovered workflows from this preview: {}. Their policies must be written by hand.",
                    omitted.len(),
                    paths.len(),
                    omitted_list()
                );
            }
        }
        CiOutputFormat::Json => println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "schema_version": 1,
                "ok": true,
                "written": written,
                "policy": document,
                "omitted": omitted,
                "notes": notes,
            }))?
        ),
    }
    Ok(true)
}

pub fn report(root: &Path, args: ReadinessArgs, doctor: bool) -> Result<bool> {
    let policies = policies(root, &args.options)?;
    let (revision, evidence) = if let Some(number) = args.pr {
        let (target, evidence) = collect(root, number.get(), &policies)?;
        (target.head, evidence)
    } else {
        (
            git(root, &["rev-parse", "--verify", "HEAD"])?,
            offline(root, args.evidence.as_deref())?,
        )
    };
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs()
        .try_into()?;
    let mut sources = sources(&policies, evidence)?;
    if !doctor && args.evidence.is_some() {
        check_identity(&policies, &mut sources);
    }
    let snapshot = if doctor && args.pr.is_none() && args.evidence.is_none() {
        Some(local(root, &policies)?)
    } else {
        None
    };
    let mut reports = Vec::new();
    for (policy, source) in policies.iter().zip(&sources) {
        let input = DoctorInput {
            revision: &revision,
            now_unix,
            evidence: source,
            local: snapshot.as_ref(),
            jobs_only: args.pr.is_some(),
        };
        if !doctor && let EvidenceSource::Loaded(evidence) = source {
            reports.push(ci_diagnose(policy, evidence));
            continue;
        }
        let mut report = release_doctor(policy, &input);
        if !doctor {
            report.command = ReportCommand::CiDiagnose;
        }
        reports.push(report);
    }
    emit(&policies, reports, args.options.format)
}

#[cfg(test)]
mod tests {
    use super::reported_version as probed;
    use super::{Evidence, HostedJob};

    fn hosted(json: &str) -> serde_json::Value {
        serde_json::from_str::<HostedJob>(json)
            .expect("fixture job is valid")
            .record()
    }

    #[test]
    fn hosted_jobs_keep_status_and_timestamps_that_apply() {
        let done = hosted(
            r#"{"name":"Rust","head_sha":"x","status":"completed","conclusion":"failure",
                "started_at":"2026-12-27T10:00:05Z","completed_at":"2026-12-27T10:04:05Z",
                "step":"Test","html_url":"https://example.test/1"}"#,
        );
        assert_eq!(done["status"], "failure");
        assert_eq!(done["started_at"], "2026-12-27T10:00:05Z");
        assert_eq!(done["completed_at"], "2026-12-27T10:04:05Z");

        let running = hosted(
            r#"{"name":"Site","head_sha":"x","status":"in_progress","conclusion":null,
                "started_at":"2026-12-27T10:01:00Z","completed_at":null,"step":null,
                "html_url":"https://example.test/2"}"#,
        );
        assert_eq!(running["status"], "in_progress");
        assert_eq!(running["started_at"], "2026-12-27T10:01:00Z");
        assert!(running.get("completed_at").is_none());

        // GitHub reports a creation time as `started_at` for a queued job; it has not started.
        let queued = hosted(
            r#"{"name":"Fuzz","head_sha":"x","status":"queued","conclusion":null,
                "started_at":"2026-12-27T10:00:00Z","step":null,"html_url":"https://example.test/3"}"#,
        );
        assert_eq!(queued["status"], "queued");
        assert!(queued.get("started_at").is_none());

        // Unknown waiting states, missing status and unreadable timestamps stay collectable.
        let waiting = hosted(
            r#"{"name":"Deploy","head_sha":"x","status":"waiting","conclusion":null,
                "step":null,"html_url":"https://example.test/4"}"#,
        );
        assert_eq!(waiting["status"], "pending");
        let legacy = hosted(
            r#"{"name":"Old","head_sha":"x","conclusion":"success","started_at":"soon",
                "step":null,"html_url":"https://example.test/5"}"#,
        );
        assert_eq!(legacy["status"], "success");
        assert!(legacy.get("started_at").is_none());

        let normalized = serde_json::json!({
            "schema_version": 1,
            "revision": "0123456789abcdef0123456789abcdef01234567",
            "created_at": "2026-12-27T10:00:00Z",
            "workflow": { "name": "CI", "path": ".github/workflows/ci.yml",
                          "started_at": "2026-12-27T10:00:00Z" },
            "jobs": [done, running, queued, waiting, legacy],
        });
        assert!(Evidence::parse(&normalized.to_string()).is_ok());
    }

    #[test]
    fn a_probed_version_keeps_its_prerelease() {
        assert_eq!(
            probed("rustc 1.93.0-nightly (abc123 2026-01-01)").as_deref(),
            Some("1.93.0-nightly")
        );
        assert_eq!(
            probed("quality 6.0.0-rc.1+build.5").as_deref(),
            Some("6.0.0-rc.1")
        );
        assert_eq!(probed("v22.1.0\n").as_deref(), Some("22.1.0"));
        assert_eq!(
            probed("rustc 1.92.0 (abc 2026-01-01)").as_deref(),
            Some("1.92.0")
        );
        assert_eq!(
            probed("git version 2.50.1 (Apple Git-155)").as_deref(),
            Some("2.50.1")
        );
        assert_eq!(
            probed("go version go1.22.0 darwin/arm64").as_deref(),
            Some("1.22.0")
        );
        assert_eq!(probed("tool 1.2.3-").as_deref(), Some("1.2.3"));
        assert_eq!(probed("no version here"), None);
    }
}
