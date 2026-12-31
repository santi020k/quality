//! Generate `quality-readiness.json` from GitHub Actions workflow definitions.
//!
//! Generation is deterministic and read-only: the caller passes the workflow text. A job is listed
//! only when its display name is certain from the file alone, so a generated policy never invents a
//! name that GitHub would not report. Expressions that GitHub evaluates while the workflow runs,
//! remote or computed reusable workflows and computed matrices are not guessed. Those jobs are left
//! out with a note, and the jobs that need them inherit their dependencies instead. A call to a
//! reusable workflow in the same `.github/workflows` directory is read through the caller's
//! resolver, one level deep. The result passes through the same parser as a hand-written policy.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use yaml_serde::{Mapping, Value as Yaml};

use super::{Policy, text};

/// GitHub rejects a matrix that expands to more jobs than this.
const MAX_COMBINATIONS: usize = 256;
const WORKFLOW_DIRECTORY: &str = ".github/workflows/";
const PULL_REQUEST: &str = "pull_request";
const WORKFLOW_CALL: &str = "workflow_call";
const NO_KNOWN_JOBS: &str =
    "no required job has a display name that is known before the workflow runs";

/// Reads a called workflow from its repository-relative path, which the generator has already
/// confined to a file directly in `.github/workflows`.
pub(crate) type Resolve<'a> = &'a dyn Fn(&str) -> Result<String>;

/// Why a generated policy differs from the workflow, or what it cannot know.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum NoteKind {
    /// The job's display name or result is only known while the workflow runs.
    JobOmitted,
    /// The job sets `continue-on-error`, so its failure does not fail the workflow.
    JobOptional,
    /// The job has an `if` condition and can be skipped.
    JobConditional,
    /// The mandatory incremental gate verifies this selection.
    JobGated,
    /// No single local command reproduces the job, so it is `hosted_only`.
    RerunMissing,
    /// The job needs an omitted job and inherits that job's dependencies.
    NeedsInherited,
    /// The workflow runs on several events and none of them is `pull_request`.
    EventUnpinned,
    /// The workflow does not run on `pull_request`, so `--pr` cannot read its results.
    NotPullRequest,
    /// The workflow runs only when some paths change.
    PathFiltered,
    /// Automatic discovery left the whole workflow out because none of its jobs is known.
    WorkflowOmitted,
}

impl NoteKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::WorkflowOmitted => "workflow-omitted",
            Self::JobOmitted => "job-omitted",
            Self::JobOptional => "job-optional",
            Self::JobConditional => "job-conditional",
            Self::JobGated => "job-gated",
            Self::RerunMissing => "rerun-missing",
            Self::NeedsInherited => "needs-inherited",
            Self::EventUnpinned => "event-unpinned",
            Self::NotPullRequest => "not-pull-request",
            Self::PathFiltered => "path-filtered",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct GenerationNote {
    pub(crate) kind: NoteKind,
    pub(crate) workflow: String,
    /// The job id in the workflow file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) job: Option<String>,
    pub(crate) message: String,
}

impl GenerationNote {
    /// One line for a terminal. Workflow text is untrusted, so control characters are removed.
    pub(crate) fn render(&self) -> String {
        let job = self
            .job
            .as_deref()
            .map(|job| format!(" {}", text::clean(job)))
            .unwrap_or_default();
        format!(
            "note[{}] {}{job}: {}",
            self.kind.as_str(),
            text::clean(&self.workflow),
            text::clean(&self.message)
        )
    }
}

/// A validated policy for one workflow and the notes that explain it.
#[derive(Clone, Debug)]
pub(crate) struct Generated {
    pub(crate) policy: Policy,
    pub(crate) notes: Vec<GenerationNote>,
}

impl Generated {
    /// The notes for a workflow that is valid but has no job whose display name is known, when
    /// `error` came from [`generate`] for that reason. Automatic discovery can then show the
    /// workflow as omitted. Every other error must stop generation.
    pub(crate) fn omitted(error: &anyhow::Error) -> Option<&[GenerationNote]> {
        error
            .downcast_ref::<NoKnownJobs>()
            .map(|omitted| omitted.notes.as_slice())
    }
}

/// A valid workflow without a single job that can be listed. The notes explain each job and end
/// with a `workflow-omitted` note.
#[derive(Debug)]
struct NoKnownJobs {
    notes: Vec<GenerationNote>,
}

impl std::fmt::Display for NoKnownJobs {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{NO_KNOWN_JOBS}; write the policy by hand")
    }
}

impl std::error::Error for NoKnownJobs {}

/// Converts a repository-relative path into the form a policy stores.
pub(crate) fn workflow_path(path: &Path) -> Result<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => parts.push(
                part.to_str()
                    .with_context(|| format!("workflow path {} is not UTF-8", path.display()))?,
            ),
            _ => bail!(
                "workflow path `{}` must be relative to the repository root",
                path.display()
            ),
        }
    }
    let joined = parts.join("/");
    check_workflow_path(&joined)?;
    Ok(joined)
}

fn check_workflow_path(path: &str) -> Result<()> {
    let file = path.strip_prefix(WORKFLOW_DIRECTORY).unwrap_or_default();
    ensure!(
        !file.is_empty()
            && !file.contains(['/', '\\'])
            && file != ".."
            && (file.ends_with(".yml") || file.ends_with(".yaml")),
        "`{path}` is not a workflow file directly in {WORKFLOW_DIRECTORY}"
    );
    Ok(())
}

/// Whether a workflow runs for pull requests, which is what `--pr` reads.
pub(crate) fn runs_on_pull_request(source: &str) -> Result<bool> {
    let workflow: Yaml = yaml_serde::from_str(source).context("the workflow is not valid YAML")?;
    Ok(triggers(untag(&workflow))?
        .iter()
        .any(|(event, _)| event == PULL_REQUEST))
}

/// The policy file contents: one object for one workflow, otherwise an array.
pub(crate) fn policy_document(generated: &[Generated]) -> Result<serde_json::Value> {
    let mut paths = BTreeSet::new();
    for item in generated {
        ensure!(
            paths.insert(item.policy.workflow.path.as_str()),
            "workflow {} is listed twice",
            item.policy.workflow.path
        );
    }
    match generated {
        [] => bail!("at least one workflow is required"),
        [single] => Ok(serde_json::to_value(&single.policy)?),
        _ => Ok(serde_json::to_value(
            generated
                .iter()
                .map(|item| &item.policy)
                .collect::<Vec<_>>(),
        )?),
    }
}

/// Generates the readiness policy for the workflow at `path`, whose contents are `source`.
///
/// `resolve` reads local reusable workflows. Without it, every reusable workflow job is omitted.
pub(crate) fn generate(
    path: &str,
    source: &str,
    resolve: Option<Resolve<'_>>,
) -> Result<Generated> {
    check_workflow_path(path)?;
    let workflow: Yaml = yaml_serde::from_str(source).context("the workflow is not valid YAML")?;
    let workflow = untag(&workflow);
    ensure!(
        workflow.as_mapping().is_some(),
        "the workflow must be a mapping"
    );
    let mut notes = Notes {
        workflow: path.to_owned(),
        items: Vec::new(),
    };
    let name = match get(workflow, "name") {
        // GitHub names a workflow without `name` after its path.
        None | Some(Yaml::Null) => path.to_owned(),
        Some(value) => scalar(value)
            .filter(|name| !name.trim().is_empty())
            .context("the workflow name must be text")?,
    };
    let event = event(workflow, &mut notes)?;
    let jobs = get(workflow, "jobs")
        .and_then(Yaml::as_mapping)
        .filter(|jobs| !jobs.is_empty())
        .context("the workflow has no jobs")?;
    let defaults_directory = has_default_directory(workflow);
    let mut plans = Vec::new();
    for (id, job) in jobs {
        let id = id
            .as_str()
            .filter(|id| is_identifier(id))
            .with_context(|| format!("job id `{}` is not valid", describe(id)))?;
        plans.push(plan_job(
            id,
            untag(job),
            defaults_directory,
            resolve,
            &mut notes,
        )?);
    }
    check_needs(&plans)?;
    omit_colliding_names(&mut plans);
    incremental_gate(jobs, &mut plans, &mut notes);
    let jobs = policy_jobs(&plans, &mut notes);
    if jobs.is_empty() {
        notes.push(
            NoteKind::WorkflowOmitted,
            None,
            format!("left out because {NO_KNOWN_JOBS}; write its policy by hand"),
        );
        return Err(anyhow::Error::new(NoKnownJobs { notes: notes.items }));
    }
    let mut identity = serde_json::json!({ "name": name, "path": path });
    if let Some(event) = event {
        identity["event"] = serde_json::Value::String(event);
    }
    let document = serde_json::json!({
        "schema_version": 1,
        "workflow": identity,
        "jobs": jobs,
    });
    let policy =
        Policy::parse(&document.to_string()).context("the generated policy is not valid")?;
    Ok(Generated {
        policy,
        notes: notes.items,
    })
}

struct Notes {
    workflow: String,
    items: Vec<GenerationNote>,
}

impl Notes {
    fn push(&mut self, kind: NoteKind, job: Option<&str>, message: impl Into<String>) {
        self.items.push(GenerationNote {
            kind,
            workflow: self.workflow.clone(),
            job: job.map(str::to_owned),
            message: message.into(),
        });
    }
}

/// Each trigger with its settings.
fn triggers(workflow: &Yaml) -> Result<Vec<(String, &Yaml)>> {
    let mapping = workflow
        .as_mapping()
        .context("the workflow must be a mapping")?;
    // A YAML 1.1 reader turns an unquoted `on` into `true`.
    let trigger = mapping
        .get(Yaml::String("on".to_owned()))
        .or_else(|| mapping.get(Yaml::Bool(true)))
        .map(untag)
        .context("the workflow has no `on` trigger")?;
    const NONE: &Yaml = &Yaml::Null;
    let events: Vec<(String, &Yaml)> = match trigger {
        Yaml::String(event) => vec![(event.clone(), NONE)],
        Yaml::Sequence(events) => events
            .iter()
            .map(|event| untag(event).as_str().map(|event| (event.to_owned(), NONE)))
            .collect::<Option<_>>()
            .context("every workflow trigger must be an event name")?,
        Yaml::Mapping(events) => events
            .iter()
            .map(|(event, settings)| {
                event
                    .as_str()
                    .map(|event| (event.to_owned(), untag(settings)))
            })
            .collect::<Option<_>>()
            .context("every workflow trigger must be an event name")?,
        _ => bail!("the workflow `on` trigger must name events"),
    };
    ensure!(
        !events.is_empty(),
        "the workflow `on` trigger names no events"
    );
    Ok(events)
}

fn event(workflow: &Yaml, notes: &mut Notes) -> Result<Option<String>> {
    let events = triggers(workflow)?;
    if let Some((_, settings)) = events.iter().find(|(event, _)| event == PULL_REQUEST) {
        if get(settings, "paths").is_some() || get(settings, "paths-ignore").is_some() {
            notes.push(
                NoteKind::PathFiltered,
                None,
                "runs only when some paths change; keep it in the policy only if every release must run it",
            );
        }
        return Ok(Some(PULL_REQUEST.to_owned()));
    }
    let names: Vec<&str> = events.iter().map(|(event, _)| event.as_str()).collect();
    notes.push(
        NoteKind::NotPullRequest,
        None,
        format!(
            "runs on {}, not pull_request, so `--pr` cannot read its results",
            names.join(", ")
        ),
    );
    if let [only] = names.as_slice() {
        return Ok(Some((*only).to_owned()));
    }
    notes.push(
        NoteKind::EventUnpinned,
        None,
        "runs on several events, so evidence from any of them is accepted; set workflow.event to require one",
    );
    Ok(None)
}

/// A workflow job and the policy entries it produces.
struct JobPlan {
    id: String,
    needs: Vec<String>,
    /// The display names of required entries, or why they are unknown.
    entries: std::result::Result<Vec<String>, String>,
    rerun: Option<Vec<String>>,
}

impl JobPlan {
    fn required(&self) -> Option<&[String]> {
        self.entries
            .as_ref()
            .ok()
            .filter(|names| !names.is_empty())
            .map(Vec::as_slice)
    }
}

const CONDITIONAL: &str = "has an `if` condition; a skipped required job blocks readiness, so remove it if skipping is expected";

fn plan_job(
    id: &str,
    job: &Yaml,
    defaults_directory: bool,
    resolve: Option<Resolve<'_>>,
    notes: &mut Notes,
) -> Result<JobPlan> {
    ensure!(job.as_mapping().is_some(), "job `{id}` must be a mapping");
    let needs = match get(job, "needs") {
        None | Some(Yaml::Null) => Vec::new(),
        Some(Yaml::String(need)) => vec![need.clone()],
        Some(Yaml::Sequence(needs)) => needs
            .iter()
            .map(|need| untag(need).as_str().map(str::to_owned))
            .collect::<Option<_>>()
            .with_context(|| format!("job `{id}` has a `needs` entry that is not a job id"))?,
        Some(_) => bail!("job `{id}` has `needs` that is not a job id or a list of job ids"),
    };
    let entries = match get(job, "uses") {
        Some(uses) => reusable(id, job, uses, resolve, notes)?,
        None => display_names(id, job, notes),
    };
    if entries.as_ref().is_ok_and(|names| !names.is_empty())
        && get(job, "if").is_some_and(|condition| !is_literal_true(condition))
    {
        notes.push(NoteKind::JobConditional, Some(id), CONDITIONAL);
    }
    let rerun = if defaults_directory || has_default_directory(job) {
        None
    } else {
        rerun(job)
    };
    Ok(JobPlan {
        id: id.to_owned(),
        needs,
        entries,
        rerun,
    })
}

enum Optional {
    No,
    Yes,
    /// `continue-on-error: ${{ matrix.KEY }}`.
    Matrix(String),
}

fn optional(job: &Yaml) -> std::result::Result<Optional, String> {
    let unknown = || "its `continue-on-error` is only known while the workflow runs".to_owned();
    match get(job, "continue-on-error") {
        None | Some(Yaml::Null | Yaml::Bool(false)) => Ok(Optional::No),
        Some(Yaml::Bool(true)) => Ok(Optional::Yes),
        Some(Yaml::String(value)) => {
            let value = value.trim();
            let value = expression_body(value).unwrap_or(value);
            match value {
                "true" => Ok(Optional::Yes),
                "false" => Ok(Optional::No),
                other => matrix_reference(other)
                    .map(|key| Optional::Matrix(key.to_owned()))
                    .ok_or_else(unknown),
            }
        }
        Some(_) => Err(unknown()),
    }
}

/// The display names that GitHub reports for the job's required entries.
fn display_names(
    id: &str,
    job: &Yaml,
    notes: &mut Notes,
) -> std::result::Result<Vec<String>, String> {
    // Callers handle `uses`: a reusable workflow call has no steps of its own.
    let template = match get(job, "name") {
        None | Some(Yaml::Null) => None,
        Some(value) => Some(scalar(value).ok_or_else(|| "its name is not text".to_owned())?),
    };
    let optional = optional(job)?;
    let Some(combinations) = matrix(job)? else {
        return match optional {
            Optional::No => Ok(vec![render_name(id, template.as_deref(), None)?]),
            Optional::Yes => {
                notes.push(
                    NoteKind::JobOptional,
                    Some(id),
                    "sets continue-on-error, so it is not required",
                );
                Ok(Vec::new())
            }
            Optional::Matrix(key) => Err(format!(
                "its `continue-on-error` reads matrix.{key}, but it has no matrix"
            )),
        };
    };
    let mut names = Vec::new();
    let mut skipped = 0_usize;
    for combination in &combinations {
        let skip = match &optional {
            Optional::No => false,
            Optional::Yes => true,
            Optional::Matrix(key) => match lookup(combination, key) {
                None | Some(Yaml::Null | Yaml::Bool(false)) => false,
                Some(Yaml::Bool(true)) => true,
                Some(_) => {
                    return Err(format!(
                        "its `continue-on-error` reads matrix.{key}, which is not true or false"
                    ));
                }
            },
        };
        if skip {
            skipped += 1;
        } else {
            names.push(render_name(id, template.as_deref(), Some(combination))?);
        }
    }
    if skipped > 0 {
        notes.push(
            NoteKind::JobOptional,
            Some(id),
            format!(
                "{skipped} of {} matrix entries set continue-on-error, so they are not required",
                combinations.len()
            ),
        );
    }
    Ok(names)
}

/// The display names of the jobs that a reusable workflow call reports, as `caller / called`.
///
/// Only a call to a workflow directly in `.github/workflows` of the same repository is read, and
/// only one level deep. Anything the files alone do not settle is an omission. A local path that
/// leaves that directory, or a called workflow that is unreadable or invalid, is an error.
fn reusable(
    id: &str,
    job: &Yaml,
    uses: &Yaml,
    resolve: Option<Resolve<'_>>,
    notes: &mut Notes,
) -> Result<std::result::Result<Vec<String>, String>> {
    let by_hand = format!("its jobs report as `{id} / <job>`; list them by hand");
    let Some(resolve) = resolve else {
        return Ok(Err(format!(
            "it calls a reusable workflow, which is not read here; {by_hand}"
        )));
    };
    let uses = uses
        .as_str()
        .with_context(|| format!("job `{id}` has `uses` that is not text"))?;
    let Some(target) = local_workflow(id, uses)? else {
        return Ok(Err(format!(
            "it calls `{uses}`, which is outside this repository or computed while the workflow runs; {by_hand}"
        )));
    };
    ensure!(
        target != notes.workflow,
        "job `{id}` calls its own workflow {target}"
    );
    if get(job, "strategy").is_some_and(|strategy| !matches!(strategy, Yaml::Null)) {
        return Ok(Err(format!(
            "it calls {target} with a strategy, whose display names are not resolved; {by_hand}"
        )));
    }
    if !matches!(optional(job), Ok(Optional::No)) {
        return Ok(Err(format!(
            "it calls {target} with `continue-on-error`, which a reusable workflow call does not support; {by_hand}"
        )));
    }
    let template = match get(job, "name") {
        None | Some(Yaml::Null) => None,
        Some(value) => match scalar(value) {
            Some(template) => Some(template),
            None => return Ok(Err(format!("its name is not text; {by_hand}"))),
        },
    };
    let caller = match render_name(id, template.as_deref(), None) {
        Ok(caller) => caller,
        Err(reason) => return Ok(Err(format!("{reason}; {by_hand}"))),
    };
    let called = |message: &str| format!("{target}, which job `{id}` calls, {message}");
    let source = resolve(&target).with_context(|| called("cannot be read"))?;
    let workflow: Yaml =
        yaml_serde::from_str(&source).with_context(|| called("is not valid YAML"))?;
    let workflow = untag(&workflow);
    ensure!(
        workflow.as_mapping().is_some(),
        "{}",
        called("must be a mapping")
    );
    ensure!(
        triggers(workflow)
            .with_context(|| called("has an invalid `on` trigger"))?
            .iter()
            .any(|(event, _)| event == WORKFLOW_CALL),
        "{}",
        called("does not run on workflow_call")
    );
    let jobs = get(workflow, "jobs")
        .and_then(Yaml::as_mapping)
        .filter(|jobs| !jobs.is_empty())
        .with_context(|| called("has no jobs"))?;
    let mut inner = Notes {
        workflow: notes.workflow.clone(),
        items: Vec::new(),
    };
    let mut names = Vec::new();
    for (called_id, called_job) in jobs {
        let called_id = called_id
            .as_str()
            .filter(|called_id| is_identifier(called_id))
            .with_context(|| {
                called(&format!(
                    "has job id `{}`, which is not valid",
                    describe(called_id)
                ))
            })?;
        let called_job = untag(called_job);
        ensure!(
            called_job.as_mapping().is_some(),
            "{}",
            called(&format!("has job `{called_id}`, which is not a mapping"))
        );
        if get(called_job, "uses").is_some() {
            return Ok(Err(format!(
                "job `{called_id}` in {target} calls another reusable workflow, which is not read; {by_hand}"
            )));
        }
        if get(called_job, "needs").is_some_and(|needs| !matches!(needs, Yaml::Null)) {
            return Ok(Err(format!(
                "job `{called_id}` in {target} needs another job, and the order inside a called workflow is not recorded; {by_hand}"
            )));
        }
        let called_names = match display_names(called_id, called_job, &mut inner) {
            Ok(called_names) => called_names,
            Err(reason) => {
                return Ok(Err(format!(
                    "job `{called_id}` in {target} is not resolved because {reason}; {by_hand}"
                )));
            }
        };
        if !called_names.is_empty()
            && get(called_job, "if").is_some_and(|condition| !is_literal_true(condition))
        {
            inner.push(NoteKind::JobConditional, Some(called_id), CONDITIONAL);
        }
        names.extend(called_names.iter().map(|name| format!("{caller} / {name}")));
    }
    for note in inner.items {
        notes.push(
            note.kind,
            Some(id),
            format!(
                "called job `{}` in {target}: {}",
                note.job.as_deref().unwrap_or_default(),
                note.message
            ),
        );
    }
    Ok(Ok(names))
}

/// The repository path of a reusable workflow that the file alone identifies, or `None` for a
/// remote or computed call. A local path must name a file directly in `.github/workflows`, with no
/// ref, so a malformed or escaping path is an error rather than an omission.
fn local_workflow(id: &str, uses: &str) -> Result<Option<String>> {
    let invalid = || {
        format!(
            "job `{id}` calls `{}`, which is not `./{WORKFLOW_DIRECTORY}<file>.yml` or `OWNER/REPO/PATH@REF`",
            text::clean(uses)
        )
    };
    if uses.contains("${{") {
        return Ok(None);
    }
    if let Some(relative) = uses.strip_prefix("./") {
        ensure!(
            !relative.contains('@')
                && !relative.chars().any(char::is_control)
                && check_workflow_path(relative).is_ok(),
            "{}",
            invalid()
        );
        return Ok(Some(relative.to_owned()));
    }
    let remote = !uses.starts_with(['.', '/', '\\'])
        && uses.contains('@')
        && !uses
            .chars()
            .any(|character| character.is_control() || character == '\\');
    ensure!(remote, "{}", invalid());
    Ok(None)
}

type Combination = Vec<(String, Yaml)>;

fn lookup<'a>(combination: &'a Combination, key: &str) -> Option<&'a Yaml> {
    combination
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
}

/// Expands `strategy.matrix` the way GitHub does: the product of every list in key order, then
/// `exclude`, then `include`.
fn matrix(job: &Yaml) -> std::result::Result<Option<Vec<Combination>>, String> {
    let dynamic = || "its matrix is computed while the workflow runs".to_owned();
    let strategy = match get(job, "strategy") {
        None | Some(Yaml::Null) => return Ok(None),
        Some(strategy) if strategy.as_mapping().is_some() => strategy,
        Some(_) => return Err(dynamic()),
    };
    let matrix = match get(strategy, "matrix") {
        None | Some(Yaml::Null) => return Ok(None),
        Some(matrix) => matrix,
    };
    let matrix = matrix.as_mapping().ok_or_else(dynamic)?;
    let mut axes: Vec<(String, Vec<Yaml>)> = Vec::new();
    let mut include = Vec::new();
    let mut exclude = Vec::new();
    for (key, values) in matrix {
        let key = key
            .as_str()
            .ok_or_else(|| "its matrix has a key that is not text".to_owned())?;
        let values = untag(values);
        if contains_expression(values) {
            return Err(format!(
                "its matrix `{key}` is computed while the workflow runs"
            ));
        }
        match key {
            "include" => include = matrix_entries(values, key)?,
            "exclude" => exclude = matrix_entries(values, key)?,
            _ => {
                let values = values
                    .as_sequence()
                    .filter(|values| !values.is_empty())
                    .ok_or_else(|| format!("its matrix `{key}` is not a list of values"))?;
                axes.push((key.to_owned(), values.iter().map(clean_value).collect()));
            }
        }
    }
    let too_many = || format!("its matrix expands to more than {MAX_COMBINATIONS} jobs");
    axes.iter()
        .try_fold(1_usize, |count, (_, values)| {
            count
                .checked_mul(values.len())
                .filter(|count| *count <= MAX_COMBINATIONS)
        })
        .ok_or_else(too_many)?;
    let is_axis = |key: &str| axes.iter().any(|(axis, _)| axis == key);
    let mut combinations: Vec<Combination> = if axes.is_empty() {
        Vec::new()
    } else {
        let mut product = vec![Vec::new()];
        for (key, values) in &axes {
            product = product
                .iter()
                .flat_map(|prefix: &Combination| {
                    values.iter().map(move |value| {
                        let mut combination = prefix.clone();
                        combination.push((key.clone(), value.clone()));
                        combination
                    })
                })
                .collect();
        }
        product
    };
    for entry in &exclude {
        if let Some((key, _)) = entry.iter().find(|(key, _)| !is_axis(key)) {
            return Err(format!(
                "its matrix excludes `{key}`, which is not a matrix key"
            ));
        }
        combinations.retain(|combination| {
            !entry
                .iter()
                .all(|(key, value)| lookup(combination, key) == Some(value))
        });
    }
    // `include` extends only the combinations from the lists, never one that `include` created.
    let original = combinations.len();
    for entry in &include {
        let mut extended = false;
        for combination in combinations.iter_mut().take(original) {
            let fits = entry
                .iter()
                .all(|(key, value)| !is_axis(key) || lookup(combination, key) == Some(value));
            if !fits {
                continue;
            }
            extended = true;
            for (key, value) in entry.iter().filter(|(key, _)| !is_axis(key)) {
                match combination.iter_mut().find(|(name, _)| name == key) {
                    Some((_, existing)) => *existing = value.clone(),
                    None => combination.push((key.clone(), value.clone())),
                }
            }
        }
        if !extended {
            combinations.push(entry.clone());
        }
    }
    if combinations.is_empty() {
        return Err("its matrix has no entries".to_owned());
    }
    if combinations.len() > MAX_COMBINATIONS {
        return Err(too_many());
    }
    Ok(Some(combinations))
}

fn matrix_entries(values: &Yaml, key: &str) -> std::result::Result<Vec<Combination>, String> {
    let invalid = || format!("its matrix `{key}` is not a list of mappings");
    values
        .as_sequence()
        .ok_or_else(invalid)?
        .iter()
        .map(|entry| {
            untag(entry)
                .as_mapping()
                .ok_or_else(invalid)?
                .iter()
                .map(|(name, value)| {
                    name.as_str()
                        .map(|name| (name.to_owned(), clean_value(value)))
                        .ok_or_else(invalid)
                })
                .collect::<std::result::Result<Combination, String>>()
        })
        .collect()
}

/// A display name: the template with matrix values substituted, or the id. When the template does
/// not use an expression, GitHub appends the matrix values in parentheses.
fn render_name(
    id: &str,
    template: Option<&str>,
    combination: Option<&Combination>,
) -> std::result::Result<String, String> {
    let (name, substituted) = match template {
        Some(template) => substitute(template, combination)?,
        None => (id.to_owned(), false),
    };
    let name = match combination {
        Some(combination) if !substituted => format!("{name} ({})", suffix(combination)?),
        _ => name,
    };
    if name.trim().is_empty() {
        return Err("its display name is empty".to_owned());
    }
    Ok(name)
}

fn substitute(
    template: &str,
    combination: Option<&Combination>,
) -> std::result::Result<(String, bool), String> {
    let mut out = String::new();
    let mut rest = template;
    let mut substituted = false;
    while let Some(start) = rest.find("${{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 3..];
        let end = after
            .find("}}")
            .ok_or_else(|| "its name has an unterminated `${{` expression".to_owned())?;
        let expression = after[..end].trim();
        let value = matrix_reference(expression)
            .and_then(|key| lookup(combination?, key))
            .and_then(display_value)
            .ok_or_else(|| {
                format!("its name uses `${{{{ {expression} }}}}`, which is only known while the workflow runs")
            })?;
        out.push_str(&value);
        substituted = true;
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    Ok((out, substituted))
}

fn suffix(combination: &Combination) -> std::result::Result<String, String> {
    combination
        .iter()
        .map(|(key, value)| {
            display_value(value).ok_or_else(|| {
                format!("its matrix value for `{key}` is a list or mapping, whose display name is not certain")
            })
        })
        .collect::<std::result::Result<Vec<_>, _>>()
        .map(|values| values.join(", "))
}

/// A scalar as GitHub prints it. YAML reads `3.10` as the number 3.1, and so does GitHub.
fn display_value(value: &Yaml) -> Option<String> {
    match untag(value) {
        Yaml::String(text) => Some(text.clone()),
        Yaml::Bool(flag) => Some(flag.to_string()),
        Yaml::Number(number) => {
            if let Some(integer) = number.as_i64() {
                Some(integer.to_string())
            } else if let Some(integer) = number.as_u64() {
                Some(integer.to_string())
            } else {
                let float = number.as_f64().filter(|float| float.is_finite())?;
                if float % 1.0 == 0.0 && float.abs() < 1e15 {
                    Some(format!("{float:.0}"))
                } else {
                    Some(float.to_string())
                }
            }
        }
        _ => None,
    }
}

fn scalar(value: &Yaml) -> Option<String> {
    display_value(value)
}

/// `matrix.KEY` with nothing else.
fn matrix_reference(expression: &str) -> Option<&str> {
    expression
        .strip_prefix("matrix.")
        .filter(|key| is_identifier(key))
}

/// The inside of a value that is exactly one `${{ ... }}` expression.
fn expression_body(value: &str) -> Option<&str> {
    let body = value.strip_prefix("${{")?.strip_suffix("}}")?;
    (!body.contains("${{") && !body.contains("}}")).then_some(body.trim())
}

fn is_literal_true(condition: &Yaml) -> bool {
    match untag(condition) {
        Yaml::Bool(flag) => *flag,
        Yaml::String(text) => {
            let text = text.trim();
            expression_body(text).unwrap_or(text) == "true"
        }
        _ => false,
    }
}

fn contains_expression(value: &Yaml) -> bool {
    match untag(value) {
        Yaml::String(text) => text.contains("${{"),
        Yaml::Sequence(values) => values.iter().any(contains_expression),
        Yaml::Mapping(values) => values
            .iter()
            .any(|(key, value)| contains_expression(key) || contains_expression(value)),
        _ => false,
    }
}

/// The local command for a job whose only work is one plain command, after installing dependencies.
fn rerun(job: &Yaml) -> Option<Vec<String>> {
    let steps = get(job, "steps")?.as_sequence()?;
    let mut command = None;
    for step in steps {
        let step = untag(step);
        let Some(run) = get(step, "run") else {
            continue;
        };
        let words = untag(run).as_str().and_then(simple_argv);
        if words.as_deref().is_some_and(installs_dependencies) {
            continue;
        }
        let local = ["shell", "working-directory", "if"]
            .iter()
            .all(|key| get(step, key).is_none());
        match words {
            Some(words) if local && command.is_none() => command = Some(words),
            _ => return None,
        }
    }
    command
}

/// Splits a one-line command with no quoting, expansion, redirection or chaining.
fn simple_argv(command: &str) -> Option<Vec<String>> {
    let command = command.trim();
    let plain = !command.is_empty()
        && command.chars().all(|character| {
            character == ' '
                || character.is_ascii_alphanumeric()
                || "-_./:=@%+,".contains(character)
        });
    plain.then(|| {
        command
            .split(' ')
            .filter(|word| !word.is_empty())
            .map(str::to_owned)
            .collect()
    })
}

fn installs_dependencies(words: &[String]) -> bool {
    let program = words.first().map(String::as_str);
    let action = words.get(1).map(String::as_str);
    matches!(
        (program, action),
        (Some("npm"), Some("ci" | "install" | "i"))
            | (Some("pnpm" | "bun"), Some("install" | "i"))
            | (Some("yarn"), None | Some("install"))
            | (Some("corepack"), Some("enable"))
            | (Some("cargo"), Some("fetch"))
            | (Some("bundle"), Some("install"))
    )
}

fn has_default_directory(value: &Yaml) -> bool {
    get(value, "defaults")
        .and_then(|defaults| get(defaults, "run"))
        .and_then(|run| get(run, "working-directory"))
        .is_some()
}

fn check_needs(plans: &[JobPlan]) -> Result<()> {
    fn visit<'a>(
        id: &'a str,
        needs: &BTreeMap<&'a str, &'a [String]>,
        done: &mut BTreeMap<&'a str, bool>,
    ) -> Result<()> {
        match done.get(id) {
            Some(true) => return Ok(()),
            Some(false) => bail!("job `{id}` is part of a needs cycle"),
            None => {}
        }
        done.insert(id, false);
        for need in needs.get(id).copied().unwrap_or_default() {
            visit(need, needs, done)?;
        }
        done.insert(id, true);
        Ok(())
    }
    let ids: BTreeSet<&str> = plans.iter().map(|plan| plan.id.as_str()).collect();
    for plan in plans {
        for need in &plan.needs {
            ensure!(need != &plan.id, "job `{}` needs itself", plan.id);
            ensure!(
                ids.contains(need.as_str()),
                "job `{}` needs `{need}`, which is not a job in this workflow",
                plan.id
            );
        }
    }
    let needs: BTreeMap<&str, &[String]> = plans
        .iter()
        .map(|plan| (plan.id.as_str(), plan.needs.as_slice()))
        .collect();
    let mut done = BTreeMap::new();
    for plan in plans {
        visit(&plan.id, &needs, &mut done)?;
    }
    Ok(())
}

/// Evidence is matched by display name, so a name that two entries share cannot be attributed.
fn omit_colliding_names(plans: &mut [JobPlan]) {
    let mut owners: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, plan) in plans.iter().enumerate() {
        for name in plan.required().unwrap_or_default() {
            owners.entry(name.clone()).or_default().push(index);
        }
    }
    for (name, indexes) in owners.iter().filter(|(_, indexes)| indexes.len() > 1) {
        for &index in indexes {
            if plans[index].entries.is_err() {
                continue;
            }
            let others: BTreeSet<&str> = indexes
                .iter()
                .filter(|&&other| other != index)
                .map(|&other| plans[other].id.as_str())
                .collect();
            let reason = if others.is_empty() {
                format!(
                    "two of its matrix entries are named `{name}`, so their results cannot be told apart"
                )
            } else {
                format!(
                    "its display name `{name}` is also used by {}, so their results cannot be told apart",
                    quoted_list(others)
                )
            };
            plans[index].entries = Err(reason);
        }
    }
}

// Requiring a successful conclusion for a deliberately skipped incremental job
// would block every follow-up. Only use a gate when the workflow explicitly wires
// the same planner and gate, with no optional or conditional gate step.
fn incremental_gate(jobs: &Mapping, plans: &mut [JobPlan], notes: &mut Notes) {
    let Some(planner) = plans
        .iter()
        .find(|p| p.id == "plan" && p.required().is_some())
    else {
        return;
    };
    let definition = |id: &str| jobs.get(Yaml::String(id.to_owned())).map(untag);
    let Some(plan) = definition(&planner.id) else {
        return;
    };
    let Some(steps) = get(plan, "steps").and_then(Yaml::as_sequence) else {
        return;
    };
    let Some(action) = steps.iter().find_map(|step| {
        let action = get(step, "uses")?.as_str()?;
        let command = get(step, "with").and_then(|v| get(v, "command"));
        let pinned = action
            .strip_prefix("santi020k/quality/actions/incremental-ci@")
            .is_some_and(|sha| sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()));
        ((pinned || action == "./actions/incremental-ci")
            && command.is_none_or(|c| c.as_str() == Some("plan"))
            && get(step, "if").is_none()
            && get(step, "continue-on-error").is_none())
        .then_some(action)
    }) else {
        return;
    };
    let mut covered = BTreeMap::new();
    for gate in plans
        .iter()
        .filter(|p| p.required().is_some() && p.needs.iter().any(|n| n == "plan"))
    {
        let Some(job) = definition(&gate.id) else {
            continue;
        };
        if get(job, "if").and_then(Yaml::as_str) != Some("always()")
            || get(job, "continue-on-error").is_some()
        {
            continue;
        }
        let Some(steps) = get(job, "steps").and_then(Yaml::as_sequence) else {
            continue;
        };
        if steps.iter().any(|step| {
            let Some(args) = get(step, "with") else {
                return false;
            };
            get(step, "uses").and_then(Yaml::as_str) == Some(action)
                && get(step, "if").is_none()
                && get(step, "continue-on-error").is_none()
                && get(args, "command").and_then(Yaml::as_str) == Some("gate")
                && get(args, "needs").and_then(Yaml::as_str) == Some("${{ toJSON(needs) }}")
        }) {
            for need in &gate.needs {
                covered.insert(need.clone(), gate.id.clone());
            }
        }
    }
    for plan in plans {
        let Some(gate) = covered.get(&plan.id) else {
            continue;
        };
        let Some(job) = definition(&plan.id) else {
            continue;
        };
        let condition = format!("fromJSON(needs.plan.outputs.jobs).{}", plan.id);
        if plan.needs.iter().any(|id| id == "plan")
            && get(job, "if").and_then(Yaml::as_str) == Some(condition.as_str())
        {
            plan.entries = Ok(Vec::new());
            notes.items.retain(|note| {
                note.kind != NoteKind::JobConditional || note.job.as_ref() != Some(&plan.id)
            });
            notes.push(
                NoteKind::JobGated,
                Some(&plan.id),
                format!("verified by the required incremental gate `{gate}`"),
            );
        }
    }
}

fn policy_jobs(plans: &[JobPlan], notes: &mut Notes) -> Vec<serde_json::Value> {
    let by_id: BTreeMap<&str, &JobPlan> =
        plans.iter().map(|plan| (plan.id.as_str(), plan)).collect();
    let mut memo = BTreeMap::new();
    let mut jobs = Vec::new();
    for plan in plans {
        let id = Some(plan.id.as_str());
        if let Err(reason) = &plan.entries {
            notes.push(
                NoteKind::JobOmitted,
                id,
                format!("left out because {reason}"),
            );
        }
        let Some(names) = plan.required() else {
            continue;
        };
        let mut needs = Vec::new();
        for need in &plan.needs {
            let provided = provided(need, &by_id, &mut memo);
            if by_id
                .get(need.as_str())
                .and_then(|need| need.required())
                .is_none()
            {
                let inherited = if provided.is_empty() {
                    "so it has no required upstream job from it".to_owned()
                } else {
                    format!(
                        "so it needs {} instead",
                        quoted_list(provided.iter().map(String::as_str))
                    )
                };
                notes.push(
                    NoteKind::NeedsInherited,
                    id,
                    format!("needs `{need}`, which is not in the policy, {inherited}"),
                );
            }
            for name in provided {
                if !needs.contains(&name) {
                    needs.push(name);
                }
            }
        }
        if plan.rerun.is_none() {
            notes.push(
                NoteKind::RerunMissing,
                id,
                "has no single plain local command, so it is hosted_only; add a rerun command if it can run locally",
            );
        }
        for name in names {
            let mut job = serde_json::json!({ "name": name });
            if !needs.is_empty() {
                job["needs"] = serde_json::json!(needs);
            }
            match &plan.rerun {
                Some(argv) => job["rerun"] = serde_json::json!(argv),
                None => job["hosted_only"] = serde_json::Value::Bool(true),
            }
            jobs.push(job);
        }
    }
    jobs
}

/// The names a dependent job needs in place of job `id`: its own entries, or, when it is not in the
/// policy, the names its own dependencies provide.
fn provided<'a>(
    id: &'a str,
    by_id: &BTreeMap<&'a str, &'a JobPlan>,
    memo: &mut BTreeMap<&'a str, Vec<String>>,
) -> Vec<String> {
    if let Some(names) = memo.get(id) {
        return names.clone();
    }
    let mut names = Vec::new();
    if let Some(plan) = by_id.get(id).copied() {
        match plan.required() {
            Some(own) => names.extend(own.iter().cloned()),
            None => {
                for need in &plan.needs {
                    for name in provided(need, by_id, memo) {
                        if !names.contains(&name) {
                            names.push(name);
                        }
                    }
                }
            }
        }
    }
    memo.insert(id, names.clone());
    names
}

fn quoted_list<'a>(items: impl IntoIterator<Item = &'a str>) -> String {
    items
        .into_iter()
        .map(|item| format!("`{item}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn is_identifier(text: &str) -> bool {
    let mut characters = text.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && characters.all(|character| character.is_ascii_alphanumeric() || "-_".contains(character))
}

fn describe(value: &Yaml) -> String {
    display_value(value).unwrap_or_else(|| "?".to_owned())
}

fn untag(value: &Yaml) -> &Yaml {
    match value {
        Yaml::Tagged(tagged) => untag(&tagged.value),
        other => other,
    }
}

fn clean_value(value: &Yaml) -> Yaml {
    untag(value).clone()
}

fn get<'a>(value: &'a Yaml, key: &str) -> Option<&'a Yaml> {
    let mapping: &Mapping = untag(value).as_mapping()?;
    mapping.get(Yaml::String(key.to_owned())).map(untag)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATH: &str = ".github/workflows/ci.yml";

    fn generated(source: &str) -> Generated {
        generate(PATH, source, None).expect("workflow generates a policy")
    }

    /// Generates with a resolver that serves `files` and fails for every other path.
    fn resolved(source: &str, files: &[(&str, &str)]) -> Result<Generated> {
        let resolve = |path: &str| -> Result<String> {
            files
                .iter()
                .find(|(name, _)| *name == path)
                .map(|(_, text)| (*text).to_owned())
                .with_context(|| format!("{path} does not exist"))
        };
        generate(PATH, source, Some(&resolve))
    }

    fn resolved_error(source: &str, files: &[(&str, &str)]) -> String {
        format!(
            "{:#}",
            resolved(source, files).expect_err("workflow is rejected")
        )
    }

    fn names(generated: &Generated) -> Vec<&str> {
        generated
            .policy
            .jobs
            .iter()
            .map(|job| job.name.as_str())
            .collect()
    }

    fn needs<'a>(generated: &'a Generated, name: &str) -> Vec<&'a str> {
        generated
            .policy
            .job(name)
            .unwrap_or_else(|| panic!("job {name} is listed"))
            .needs
            .iter()
            .map(String::as_str)
            .collect()
    }

    fn kinds(generated: &Generated) -> Vec<(NoteKind, Option<&str>)> {
        generated
            .notes
            .iter()
            .map(|note| (note.kind, note.job.as_deref()))
            .collect()
    }

    fn omitted<'a>(generated: &'a Generated, job: &str) -> &'a str {
        generated
            .notes
            .iter()
            .find(|note| note.kind == NoteKind::JobOmitted && note.job.as_deref() == Some(job))
            .map(|note| note.message.as_str())
            .unwrap_or_else(|| panic!("job {job} is omitted"))
    }

    #[test]
    fn plain_jobs_keep_names_needs_and_local_commands() {
        let result = generated(
            r#"
name: CI
on:
  pull_request:
  push:
    branches: [main]
jobs:
  rust:
    name: Rust
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v6
      - run: cargo test --locked
  site:
    runs-on: ubuntu-latest
    needs: rust
    steps:
      - run: pnpm install --frozen-lockfile
      - run: pnpm test:site
  release:
    name: Release gate
    needs: [rust, site]
    runs-on: ubuntu-latest
    steps:
      - run: |
          echo one
          echo two
"#,
        );
        let policy = &result.policy;
        assert_eq!(policy.workflow.name, "CI");
        assert_eq!(policy.workflow.path, PATH);
        assert_eq!(policy.workflow.event.as_deref(), Some("pull_request"));
        assert_eq!(names(&result), ["Rust", "site", "Release gate"]);
        assert_eq!(
            policy.job("Rust").and_then(|job| job.rerun_argv()),
            Some(vec!["cargo".into(), "test".into(), "--locked".into()])
        );
        assert_eq!(
            policy.job("site").and_then(|job| job.rerun_argv()),
            Some(vec!["pnpm".into(), "test:site".into()])
        );
        assert_eq!(needs(&result, "site"), ["Rust"]);
        assert_eq!(needs(&result, "Release gate"), ["Rust", "site"]);
        assert!(
            policy
                .job("Release gate")
                .is_some_and(|job| job.hosted_only)
        );
        assert_eq!(kinds(&result), [(NoteKind::RerunMissing, Some("release"))]);
    }

    #[test]
    fn unnamed_workflows_are_named_after_their_path() {
        let result = generated("on: [push]\njobs:\n  test:\n    steps:\n      - run: make test\n");
        assert_eq!(result.policy.workflow.name, PATH);
        assert_eq!(result.policy.workflow.event.as_deref(), Some("push"));
        assert_eq!(
            kinds(&result),
            [(NoteKind::NotPullRequest, None)],
            "a single other event is pinned"
        );
    }

    #[test]
    fn matrix_jobs_get_the_names_github_displays() {
        let result = generated(
            r#"
on: pull_request
jobs:
  test:
    strategy:
      matrix:
        os: [ubuntu-latest, windows-latest]
        python: [3.10, "3.12", 1.0]
        exclude:
          - os: windows-latest
            python: "3.12"
    steps: [{ run: python -m unittest }]
"#,
        );
        assert_eq!(
            names(&result),
            [
                "test (ubuntu-latest, 3.1)",
                "test (ubuntu-latest, 3.12)",
                "test (ubuntu-latest, 1)",
                "test (windows-latest, 3.1)",
                "test (windows-latest, 1)",
            ]
        );
    }

    #[test]
    fn matrix_include_extends_matching_entries_and_adds_new_ones() {
        let result = generated(
            r#"
on: pull_request
jobs:
  build:
    name: Build
    strategy:
      matrix:
        os: [linux, macos]
        node: [20, 22]
        include:
          - node: 22
            npm: 10
          - experimental: true
          - os: windows
            node: 22
    steps: [{ run: npm test }]
"#,
        );
        assert_eq!(
            names(&result),
            [
                "Build (linux, 20, true)",
                "Build (linux, 22, 10, true)",
                "Build (macos, 20, true)",
                "Build (macos, 22, 10, true)",
                "Build (windows, 22)",
            ]
        );
    }

    #[test]
    fn include_only_matrices_produce_one_entry_per_item() {
        let result = generated(
            r#"
on: pull_request
jobs:
  lint:
    strategy:
      matrix:
        include:
          - tool: eslint
          - tool: stylelint
            fix: false
    steps: [{ run: pnpm lint }]
"#,
        );
        assert_eq!(names(&result), ["lint (eslint)", "lint (stylelint, false)"]);
    }

    #[test]
    fn matrix_expressions_in_names_replace_the_suffix() {
        let result = generated(
            r#"
on: pull_request
jobs:
  test:
    name: "Test on ${{ matrix.os }} / ${{matrix.node-version}}"
    strategy:
      matrix:
        os: [linux]
        node-version: [22.x]
    steps: [{ run: npm test }]
  gate:
    needs: test
    steps: [{ run: "true" }]
"#,
        );
        assert_eq!(names(&result), ["Test on linux / 22.x", "gate"]);
        assert_eq!(needs(&result, "gate"), ["Test on linux / 22.x"]);
    }

    #[test]
    fn needs_expand_to_every_matrix_entry() {
        let result = generated(
            r#"
on: pull_request
jobs:
  prepare:
    steps: [{ run: make prepare }]
  test:
    needs: prepare
    strategy:
      matrix:
        shard: [1, 2]
    steps: [{ run: make test }]
  gate:
    needs: [test]
    steps: [{ run: make gate }]
"#,
        );
        assert_eq!(needs(&result, "test (1)"), ["prepare"]);
        assert_eq!(needs(&result, "test (2)"), ["prepare"]);
        assert_eq!(needs(&result, "gate"), ["test (1)", "test (2)"]);
    }

    #[test]
    fn dynamic_jobs_are_omitted_and_dependents_inherit_their_needs() {
        let result = generated(
            r#"
on: pull_request
jobs:
  setup:
    steps: [{ run: make setup }]
  computed:
    needs: setup
    strategy:
      matrix: ${{ fromJSON(needs.setup.outputs.matrix) }}
    steps: [{ run: make test }]
  axis:
    strategy:
      matrix:
        os: ${{ fromJSON(vars.OSES) }}
    steps: [{ run: make test }]
  whole:
    strategy: ${{ fromJSON(vars.STRATEGY) }}
    steps: [{ run: make test }]
  titled:
    name: Deploy ${{ github.ref_name }}
    steps: [{ run: make deploy }]
  shared:
    uses: ./.github/workflows/shared.yml
  gate:
    needs: [computed, shared]
    steps: [{ run: make gate }]
"#,
        );
        assert_eq!(names(&result), ["setup", "gate"]);
        assert!(omitted(&result, "computed").contains("computed while the workflow runs"));
        assert!(omitted(&result, "axis").contains("matrix `os`"));
        assert!(omitted(&result, "whole").contains("computed while the workflow runs"));
        assert!(omitted(&result, "titled").contains("github.ref_name"));
        assert!(omitted(&result, "shared").contains("reusable workflow"));
        assert_eq!(needs(&result, "gate"), ["setup"]);
        let inherited: Vec<_> = result
            .notes
            .iter()
            .filter(|note| note.kind == NoteKind::NeedsInherited)
            .map(|note| note.message.as_str())
            .collect();
        assert_eq!(inherited.len(), 2);
        assert!(inherited[0].contains("so it needs `setup` instead"));
        assert!(inherited[1].contains("no required upstream job"));
    }

    #[test]
    fn unsupported_matrices_are_never_guessed() {
        let cases = [
            ("matrix:\n        os: []", "not a list of values"),
            ("matrix:\n        os: linux", "not a list of values"),
            (
                "matrix:\n        os: [linux]\n        exclude: [{ arch: arm }]",
                "excludes `arch`",
            ),
            (
                "matrix:\n        os: [linux]\n        exclude: [{ os: linux }]",
                "no entries",
            ),
            ("matrix:\n        cfg: [{ os: linux }]", "list or mapping"),
            ("matrix:\n        include: [linux]", "list of mappings"),
            (
                "matrix:\n        a: [1, 2, 3, 4, 5, 6, 7, 8, 9]\n        b: [1, 2, 3, 4, 5, 6, 7, 8, 9]\n        c: [1, 2, 3, 4]",
                "more than 256",
            ),
        ];
        for (matrix, reason) in cases {
            let source = format!(
                "on: pull_request\njobs:\n  keep:\n    steps: [{{ run: make }}]\n  odd:\n    strategy:\n      {matrix}\n    steps: [{{ run: make }}]\n"
            );
            let result = generated(&source);
            assert_eq!(names(&result), ["keep"], "{matrix}");
            assert!(
                omitted(&result, "odd").contains(reason),
                "{matrix}: {:?}",
                result.notes
            );
        }
    }

    #[test]
    fn optional_jobs_and_entries_are_not_required() {
        let result = generated(
            r#"
on: pull_request
jobs:
  stable:
    steps: [{ run: make }]
  nightly:
    continue-on-error: true
    needs: stable
    steps: [{ run: make nightly }]
  test:
    continue-on-error: ${{ matrix.experimental }}
    strategy:
      matrix:
        rust: [stable]
        include:
          - rust: nightly
            experimental: true
    steps: [{ run: cargo test }]
  after:
    needs: nightly
    steps: [{ run: make after }]
"#,
        );
        assert_eq!(names(&result), ["stable", "test (stable)", "after"]);
        assert_eq!(needs(&result, "after"), ["stable"]);
        let optional: Vec<_> = result
            .notes
            .iter()
            .filter(|note| note.kind == NoteKind::JobOptional)
            .map(|note| (note.job.as_deref(), note.message.as_str()))
            .collect();
        assert_eq!(optional.len(), 2);
        assert_eq!(optional[1].0, Some("test"));
        assert!(optional[1].1.starts_with("1 of 2"));

        // `continue-on-error` leaves a job out; it never becomes `required: false`. Opting out of
        // a gate is a decision for the policy's author, so generation and merging keep every
        // listed job required.
        assert!(result.policy.jobs.iter().all(|job| job.required));
        let other = generate(
            ".github/workflows/e2e.yml",
            "on: pull_request\njobs:\n  e2e:\n    steps: [{ run: make e2e }]\n",
            None,
        )
        .expect("workflow generates a policy");
        for document in [
            policy_document(std::slice::from_ref(&result)).expect("one workflow"),
            policy_document(&[result.clone(), other]).expect("two workflows"),
        ] {
            let text = document.to_string();
            assert!(!text.contains("\"required\""), "{text}");
        }
    }

    #[test]
    fn computed_continue_on_error_is_not_guessed() {
        let result = generated(
            "on: pull_request\njobs:\n  a:\n    steps: [{ run: make }]\n  b:\n    continue-on-error: ${{ github.event_name == 'push' }}\n    steps: [{ run: make }]\n",
        );
        assert_eq!(names(&result), ["a"]);
        assert!(omitted(&result, "b").contains("continue-on-error"));
    }

    #[test]
    fn conditional_jobs_stay_required_with_a_note() {
        let result = generated(
            "on: pull_request\njobs:\n  a:\n    if: github.event_name == 'pull_request'\n    steps: [{ run: make }]\n  b:\n    if: ${{ true }}\n    steps: [{ run: make }]\n",
        );
        assert_eq!(names(&result), ["a", "b"]);
        assert_eq!(kinds(&result), [(NoteKind::JobConditional, Some("a"))]);
    }

    #[test]
    fn shared_display_names_are_omitted() {
        let result = generated(
            r#"
on: pull_request
jobs:
  one:
    name: Test
    steps: [{ run: make }]
  two:
    name: Test
    steps: [{ run: make }]
  three:
    strategy:
      matrix:
        include: [{ os: linux }, { os: linux }]
    steps: [{ run: make }]
  four:
    steps: [{ run: make }]
"#,
        );
        assert_eq!(names(&result), ["four"]);
        assert!(omitted(&result, "one").contains("also used by `two`"));
        assert!(omitted(&result, "two").contains("also used by `one`"));
        assert!(omitted(&result, "three").contains("two of its matrix entries"));
    }

    #[test]
    fn rerun_commands_are_only_plain_single_commands() {
        let rerun_of = |steps: &str| {
            let result = generated(&format!(
                "on: pull_request\njobs:\n  job:\n    steps: {steps}\n"
            ));
            result.policy.jobs[0].rerun_argv()
        };
        assert_eq!(
            rerun_of("[{ run: npm ci }, { run: npm  run  lint }]"),
            Some(vec!["npm".into(), "run".into(), "lint".into()])
        );
        for steps in [
            "[{ uses: actions/checkout@v6 }]",
            "[{ run: make a }, { run: make b }]",
            "[{ run: 'make $TARGET' }]",
            "[{ run: 'make ${{ matrix.target }}' }]",
            "[{ run: 'make && make test' }]",
            "[{ run: 'echo \"a b\"' }]",
            "[{ run: make, shell: bash }]",
            "[{ run: make, working-directory: app }]",
            "[{ run: make, if: always() }]",
            "[{ run: [make] }]",
        ] {
            assert_eq!(rerun_of(steps), None, "{steps}");
        }
        let directory = generated(
            "on: pull_request\ndefaults:\n  run:\n    working-directory: app\njobs:\n  job:\n    steps: [{ run: make }]\n",
        );
        assert!(directory.policy.jobs[0].hosted_only);
    }

    #[test]
    fn events_are_pinned_only_when_unambiguous() {
        let several =
            generated("on: [push, workflow_dispatch]\njobs:\n  a:\n    steps: [{ run: make }]\n");
        assert_eq!(several.policy.workflow.event, None);
        assert_eq!(
            kinds(&several),
            [
                (NoteKind::NotPullRequest, None),
                (NoteKind::EventUnpinned, None)
            ]
        );
        let filtered = generated(
            "on:\n  pull_request:\n    paths: [src/**]\njobs:\n  a:\n    steps: [{ run: make }]\n",
        );
        assert_eq!(
            filtered.policy.workflow.event.as_deref(),
            Some("pull_request")
        );
        assert_eq!(kinds(&filtered), [(NoteKind::PathFiltered, None)]);
        assert!(runs_on_pull_request("on: [push, pull_request]\njobs: {}\n").expect("valid"));
        assert!(!runs_on_pull_request("on: pull_request_target\njobs: {}\n").expect("valid"));
        assert!(runs_on_pull_request("jobs: {}\n").is_err());
    }

    #[test]
    fn invalid_workflows_are_errors() {
        let error = |source: &str| {
            format!(
                "{:#}",
                generate(PATH, source, None).expect_err("workflow is rejected")
            )
        };
        assert!(error("on: [push\n").contains("not valid YAML"));
        assert!(error("- one\n").contains("mapping"));
        assert!(error("on: push\n").contains("no jobs"));
        assert!(error("on: push\njobs: {}\n").contains("no jobs"));
        assert!(error("jobs:\n  a: {}\n").contains("no `on`"));
        assert!(error("on: push\njobs:\n  1a: {}\n").contains("job id"));
        assert!(error("on: push\njobs:\n  a: {needs: b}\n").contains("not a job in this workflow"));
        assert!(error("on: push\njobs:\n  a: {needs: a}\n").contains("needs itself"));
        assert!(error("on: push\njobs:\n  a: {needs: b}\n  b: {needs: [a]}\n").contains("cycle"));
        assert!(error("on: push\njobs:\n  a: {needs: {x: 1}}\n").contains("needs"));
        assert!(
            error("on: push\njobs:\n  a:\n    uses: ./.github/workflows/x.yml\n")
                .contains("write the policy by hand")
        );
        assert!(
            format!(
                "{:#}",
                generate("ci.yml", "on: push\njobs:\n  a: {}\n", None).expect_err("path")
            )
            .contains("workflow file")
        );
    }

    #[test]
    fn generated_policies_pass_the_policy_parser_and_combine() {
        let ci = generated(
            "name: CI\non: pull_request\njobs:\n  a:\n    steps: [{ run: make }]\n  b:\n    needs: a\n    steps: [{ uses: x/y@v1 }]\n",
        );
        let single = policy_document(std::slice::from_ref(&ci)).expect("one workflow");
        assert!(single.is_object());
        assert_eq!(
            Policy::parse(&single.to_string()).expect("round trip"),
            ci.policy
        );
        let other = generate(
            ".github/workflows/lint.yaml",
            "on: pull_request\njobs:\n  lint:\n    steps: [{ run: make lint }]\n",
            None,
        )
        .expect("second workflow");
        let both = policy_document(&[ci.clone(), other]).expect("two workflows");
        assert_eq!(both.as_array().map(Vec::len), Some(2));
        for row in both.as_array().into_iter().flatten() {
            Policy::parse(&row.to_string()).expect("each entry parses");
        }
        assert!(policy_document(&[ci.clone(), ci]).is_err());
        assert!(policy_document(&[]).is_err());
    }

    #[test]
    fn workflow_paths_are_normalized_and_confined() {
        assert_eq!(
            workflow_path(Path::new("./.github/workflows/ci.yml")).expect("relative"),
            PATH
        );
        for invalid in [
            "ci.yml",
            ".github/workflows/nested/ci.yml",
            ".github/workflows/ci.json",
            ".github/workflows/../ci.yml",
            "/repo/.github/workflows/ci.yml",
        ] {
            assert!(workflow_path(Path::new(invalid)).is_err(), "{invalid}");
        }
    }

    const CALLED: &str = ".github/workflows/reusable-review.yml";
    const CALLED_REVIEW: &str = r#"
name: Reusable review
on:
  workflow_call:
    inputs:
      level: { type: string, default: moderate }
jobs:
  review:
    name: Review dependency changes
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v6
      - uses: actions/dependency-review-action@v5
        with:
          fail-on-severity: ${{ inputs.level }}
"#;

    #[test]
    fn local_reusable_workflows_report_caller_and_called_names() {
        // The shape of this repository's dependency-review.yml.
        let only = resolved(
            r#"
name: Dependency Review
on:
  pull_request:
    branches: [main]
    paths: ["Cargo.lock"]
permissions: {}
jobs:
  review:
    permissions:
      contents: read
    uses: ./.github/workflows/reusable-review.yml
"#,
            &[(CALLED, CALLED_REVIEW)],
        )
        .expect("the local reusable workflow resolves");
        assert_eq!(names(&only), ["review / Review dependency changes"]);
        assert!(only.policy.jobs[0].hosted_only);
        assert_eq!(
            kinds(&only),
            [
                (NoteKind::PathFiltered, None),
                (NoteKind::RerunMissing, Some("review"))
            ]
        );

        let named = resolved(
            r#"
on: pull_request
jobs:
  build:
    steps: [{ run: make }]
  audit:
    name: Audit
    needs: build
    if: github.event_name == 'pull_request'
    uses: ./.github/workflows/reusable-review.yml
    with: { level: high }
    secrets: inherit
  gate:
    needs: audit
    steps: [{ run: make gate }]
"#,
            &[(CALLED, CALLED_REVIEW)],
        )
        .expect("a named caller resolves");
        assert_eq!(
            names(&named),
            ["build", "Audit / Review dependency changes", "gate"]
        );
        assert_eq!(
            needs(&named, "Audit / Review dependency changes"),
            ["build"]
        );
        assert_eq!(needs(&named, "gate"), ["Audit / Review dependency changes"]);
        assert!(kinds(&named).contains(&(NoteKind::JobConditional, Some("audit"))));
    }

    #[test]
    fn called_jobs_keep_matrix_optional_and_conditional_rules() {
        let called = r#"
on: workflow_call
jobs:
  test:
    strategy:
      matrix:
        os: [linux, macos]
    steps: [{ run: make test }]
  nightly:
    continue-on-error: true
    steps: [{ run: make nightly }]
  docs:
    if: github.event_name == 'pull_request'
    steps: [{ run: make docs }]
"#;
        let result = resolved(
            "on: pull_request\njobs:\n  call:\n    uses: ./.github/workflows/reusable-review.yml\n",
            &[(CALLED, called)],
        )
        .expect("the called jobs resolve");
        assert_eq!(
            names(&result),
            ["call / test (linux)", "call / test (macos)", "call / docs"]
        );
        let called_notes: Vec<_> = result
            .notes
            .iter()
            .filter(|note| note.kind != NoteKind::RerunMissing)
            .map(|note| (note.kind, note.job.as_deref(), note.message.as_str()))
            .collect();
        assert_eq!(called_notes.len(), 2, "{called_notes:?}");
        assert_eq!(called_notes[0].0, NoteKind::JobOptional);
        assert_eq!(called_notes[0].1, Some("call"));
        assert!(
            called_notes[0]
                .2
                .starts_with(&format!("called job `nightly` in {CALLED}:"))
        );
        assert_eq!(called_notes[1].0, NoteKind::JobConditional);
        assert!(called_notes[1].2.starts_with("called job `docs`"));
    }

    #[test]
    fn reusable_calls_that_are_not_static_are_omitted() {
        let unresolved = generated(
            "on: pull_request\njobs:\n  keep:\n    steps: [{ run: make }]\n  shared:\n    uses: ./.github/workflows/reusable-review.yml\n",
        );
        assert_eq!(names(&unresolved), ["keep"]);
        assert!(omitted(&unresolved, "shared").contains("reusable workflow"));

        let nested =
            "on: workflow_call\njobs:\n  inner:\n    uses: ./.github/workflows/other.yml\n";
        let ordered = "on: workflow_call\njobs:\n  a:\n    steps: [{ run: make }]\n  b:\n    needs: a\n    steps: [{ run: make }]\n";
        let computed = "on: workflow_call\njobs:\n  a:\n    name: Check ${{ inputs.target }}\n    steps: [{ run: make }]\n";
        for (call, called, reason) in [
            (
                "uses: owner/repo/.github/workflows/x.yml@v1",
                CALLED_REVIEW,
                "outside this repository",
            ),
            (
                "uses: ${{ vars.WORKFLOW }}",
                CALLED_REVIEW,
                "computed while the workflow runs",
            ),
            (
                "uses: ./.github/workflows/reusable-review.yml\n    strategy:\n      matrix:\n        os: [a]",
                CALLED_REVIEW,
                "with a strategy",
            ),
            (
                "uses: ./.github/workflows/reusable-review.yml\n    continue-on-error: true",
                CALLED_REVIEW,
                "continue-on-error",
            ),
            (
                "uses: ./.github/workflows/reusable-review.yml\n    name: Review ${{ github.sha }}",
                CALLED_REVIEW,
                "github.sha",
            ),
            (
                "uses: ./.github/workflows/reusable-review.yml",
                nested,
                "another reusable workflow",
            ),
            (
                "uses: ./.github/workflows/reusable-review.yml",
                ordered,
                "needs another job",
            ),
            (
                "uses: ./.github/workflows/reusable-review.yml",
                computed,
                "inputs.target",
            ),
        ] {
            let source = format!(
                "on: pull_request\njobs:\n  keep:\n    steps: [{{ run: make }}]\n  call:\n    {call}\n  gate:\n    needs: call\n    steps: [{{ run: make gate }}]\n"
            );
            let result = resolved(&source, &[(CALLED, called)]).expect(call);
            assert_eq!(names(&result), ["keep", "gate"], "{call}");
            let message = omitted(&result, "call");
            assert!(message.contains(reason), "{call}: {message}");
            assert!(message.contains("`call / <job>`"), "{call}: {message}");
            assert!(kinds(&result).contains(&(NoteKind::NeedsInherited, Some("gate"))));
        }
    }

    #[test]
    fn unsafe_or_invalid_reusable_calls_fail_closed() {
        let requested = std::cell::RefCell::new(Vec::new());
        let resolve = |path: &str| -> Result<String> {
            requested.borrow_mut().push(path.to_owned());
            bail!("unexpected read of {path}")
        };
        for uses in [
            "./.github/workflows/../secret.yml",
            "./.github/workflows/nested/x.yml",
            "./.github/workflows/./x.yml",
            "./.github/workflows/x.yml@main",
            "./.github/workflows/x.json",
            "./.github/workflows/\\x.yml",
            "./ci.yml",
            "../.github/workflows/x.yml",
            "/etc/workflows/x.yml",
            ".github/workflows/x.yml",
            "owner/repo/.github/workflows/x.yml",
        ] {
            let source = format!(
                "on: pull_request\njobs:\n  keep:\n    steps: [{{ run: make }}]\n  call:\n    uses: '{uses}'\n"
            );
            let error = format!(
                "{:#}",
                generate(PATH, &source, Some(&resolve)).expect_err(uses)
            );
            assert!(error.contains("job `call` calls"), "{uses}: {error}");
        }
        assert!(requested.borrow().is_empty(), "{:?}", requested.borrow());

        let call = "on: pull_request\njobs:\n  keep:\n    steps: [{ run: make }]\n  call:\n    uses: ./.github/workflows/reusable-review.yml\n";
        assert!(resolved_error(call, &[]).contains("cannot be read"));
        assert!(
            resolved_error(call, &[(CALLED, "on: [workflow_call\n")]).contains("not valid YAML")
        );
        assert!(resolved_error(call, &[(CALLED, "- one\n")]).contains("must be a mapping"));
        assert!(
            resolved_error(call, &[(CALLED, "on: pull_request\njobs:\n  a: {}\n")])
                .contains("does not run on workflow_call")
        );
        assert!(resolved_error(call, &[(CALLED, "jobs:\n  a: {}\n")]).contains("invalid `on`"));
        assert!(resolved_error(call, &[(CALLED, "on: workflow_call\n")]).contains("has no jobs"));
        assert!(
            resolved_error(call, &[(CALLED, "on: workflow_call\njobs:\n  1a: {}\n")])
                .contains("job id `1a`")
        );
        assert!(
            resolved_error(call, &[(CALLED, "on: workflow_call\njobs:\n  a: [x]\n")])
                .contains("not a mapping")
        );
        assert!(
            resolved_error(
                "on: pull_request\njobs:\n  call:\n    uses: ./.github/workflows/ci.yml\n",
                &[(PATH, "on: workflow_call\njobs:\n  a: {}\n")]
            )
            .contains("calls its own workflow")
        );
        assert!(
            resolved_error("on: pull_request\njobs:\n  call:\n    uses: [x]\n", &[])
                .contains("not text")
        );
    }

    #[test]
    fn workflows_without_known_jobs_are_marked_for_omission() {
        let source = "on: pull_request\njobs:\n  a:\n    name: Deploy ${{ github.ref_name }}\n    steps: [{ run: make }]\n  b:\n    continue-on-error: true\n    steps: [{ run: make }]\n";
        let error = generate(PATH, source, None).expect_err("nothing to list");
        assert!(format!("{error:#}").contains("write the policy by hand"));
        let notes = Generated::omitted(&error).expect("the workflow is omitted");
        let kinds: Vec<_> = notes
            .iter()
            .map(|note| (note.kind, note.job.as_deref()))
            .collect();
        assert_eq!(
            kinds,
            [
                (NoteKind::JobOptional, Some("b")),
                (NoteKind::JobOmitted, Some("a")),
                (NoteKind::WorkflowOmitted, None),
            ]
        );
        let last = notes.last().expect("a workflow note");
        assert_eq!(last.workflow, PATH);
        assert!(
            last.render()
                .starts_with("note[workflow-omitted] .github/workflows/ci.yml: left out because")
        );
        assert_eq!(
            serde_json::to_value(last).expect("serializes")["kind"],
            "workflow-omitted"
        );

        for invalid in [
            "on: [push\n",
            "on: push\njobs: {}\n",
            "on: push\njobs:\n  a: {needs: a}\n",
        ] {
            let error = generate(PATH, invalid, None).expect_err(invalid);
            assert!(Generated::omitted(&error).is_none(), "{invalid}");
        }
        let unreadable = resolved(
            "on: pull_request\njobs:\n  call:\n    uses: ./.github/workflows/reusable-review.yml\n",
            &[],
        )
        .expect_err("missing called workflow");
        assert!(Generated::omitted(&unreadable).is_none());
    }

    #[test]
    fn notes_render_without_control_characters() {
        let result = generated(
            "on: pull_request\njobs:\n  a:\n    name: \"Build\\e[31m ${{ github.sha }}\"\n    steps: [{ run: make }]\n  b:\n    steps: [{ run: make }]\n",
        );
        let rendered: Vec<_> = result.notes.iter().map(GenerationNote::render).collect();
        assert!(
            rendered[0]
                .starts_with("note[job-omitted] .github/workflows/ci.yml a: left out because")
        );
        assert!(rendered.iter().all(|line| !line.contains('\u{1b}')));
        let json = serde_json::to_value(&result.notes[0]).expect("notes serialize");
        assert_eq!(json["kind"], "job-omitted");
        assert_eq!(json["job"], "a");
    }
}

#[cfg(test)]
mod incremental_tests {
    use super::*;

    #[test]
    fn only_the_required_gate_can_cover_selected_checks() {
        let source = r#"
on: pull_request
jobs:
  plan:
    steps:
      - uses: ./actions/incremental-ci
  test:
    needs: plan
    if: fromJSON(needs.plan.outputs.jobs).test
    steps: [{run: cargo test}]
  gate:
    needs: [plan, test]
    if: always()
    steps:
      - uses: ./actions/incremental-ci
        with:
          command: gate
          needs: ${{ toJSON(needs) }}
"#;
        let required = |text: &str| {
            generate(".github/workflows/ci.yml", text, None)
                .unwrap()
                .policy
                .jobs
                .into_iter()
                .map(|job| job.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(required(source), ["plan", "gate"]);
        for changed in [
            source.replace("always()", "success()"),
            source.replace("command: gate", "command: plan"),
            source.replace("toJSON(needs)", "toJSON(github)"),
            source.replace(
                "      - uses:",
                "      - continue-on-error: true\n        uses:",
            ),
        ] {
            assert_eq!(required(&changed), ["plan", "test", "gate"]);
        }
    }
}
