//! Deterministic, committed-source impact plans. `impact run` executes a plan
//! through the shared worker pool; result records are bindings, not signed
//! attestations.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Output, Stdio};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::cache::{CacheSpec, TaskCache};
use crate::cli::{CiOutputFormat, ImpactCommand, ImpactComparison};
use crate::git::isolated_command;
use crate::runner::{ExecutionSettings, RunReport};
use crate::tools::Invocation;

mod audit;
pub(crate) mod validation;

/// The version of impact policies, plans, and results, which `impact verify` reads.
const SCHEMA_VERSION: u8 = 1;
/// The version of the `impact verify` report. Version 2 requires `ok`.
const VERIFICATION_SCHEMA_VERSION: u8 = 2;
const MAX_JSON_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct ImpactConfig {
    /// The JSON Schema that editors read. It does not affect the plan.
    #[serde(rename = "$schema", default, skip_serializing)]
    json_schema: Option<String>,
    schema_version: u8,
    #[serde(default)]
    global_inputs: Vec<String>,
    #[serde(default)]
    ignored_inputs: Vec<String>,
    #[serde(deserialize_with = "deserialize_nodes")]
    nodes: BTreeMap<String, ImpactNode>,
}

fn deserialize_nodes<'de, D>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, ImpactNode>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct Nodes;
    impl<'de> serde::de::Visitor<'de> for Nodes {
        type Value = BTreeMap<String, ImpactNode>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("an object containing unique impact node IDs")
        }

        fn visit_map<M>(self, mut map: M) -> std::result::Result<Self::Value, M::Error>
        where
            M: serde::de::MapAccess<'de>,
        {
            let mut nodes = BTreeMap::new();
            while let Some((id, node)) = map.next_entry::<String, ImpactNode>()? {
                if nodes.insert(id.clone(), node).is_some() {
                    return Err(serde::de::Error::custom(format!(
                        "duplicate impact node ID `{id}`"
                    )));
                }
            }
            Ok(nodes)
        }
    }
    deserializer.deserialize_map(Nodes)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct ImpactNode {
    #[serde(default)]
    inputs: Vec<String>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    always: bool,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    working_directory: Option<String>,
    /// Repository-relative files a successful run must leave behind. Omitted
    /// when empty so plans without outputs keep their existing identities.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    outputs: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct ImpactPlan {
    schema_version: u8,
    quality_version: String,
    plan_id: String,
    config_path: String,
    config: ImpactConfig,
    source: PlanSource,
    full_requested: bool,
    mode: PlanMode,
    changed_paths: Vec<String>,
    reasons: Vec<FullReason>,
    selected: Vec<PlannedNode>,
    skipped: Vec<SkippedNode>,
    batches: Vec<Vec<String>>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct PlanSource {
    requested_base: Option<String>,
    requested_head: String,
    comparison: ImpactComparison,
    base: Option<String>,
    head: Option<String>,
    merge_base: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum PlanMode {
    Affected,
    Full,
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum FullReason {
    ExplicitFull,
    HeadUnavailable,
    BaseUnavailable,
    MergeBaseUnavailable,
    ComparisonUnavailable,
    PolicyChanged,
    GlobalInput { path: String },
    UnclassifiedInput { path: String },
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum SelectionReason {
    Full,
    Always,
    Input { path: String },
    Dependent { node: String },
    Prerequisite { node: String },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct PlannedNode {
    id: String,
    command: String,
    args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    working_directory: Option<String>,
    depends_on: Vec<String>,
    reasons: Vec<SelectionReason>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct SkippedNode {
    id: String,
    reason: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ImpactResults {
    schema_version: u8,
    plan_id: String,
    head: String,
    results: Vec<NodeResult>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct NodeResult {
    id: String,
    status: ResultStatus,
    exit_code: Option<i32>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ResultStatus {
    Passed,
    Failed,
    Cancelled,
    Skipped,
}

#[derive(Debug, Serialize)]
struct VerificationReport {
    schema_version: u8,
    /// Whether the gate passed; the same value as `passed`, which stays for existing readers.
    ok: bool,
    plan_id: String,
    head: String,
    passed: bool,
    checked_nodes: usize,
    failures: Vec<VerificationFailure>,
}

#[derive(Debug, Serialize)]
struct VerificationFailure {
    id: String,
    reason: &'static str,
}

pub fn run(root: &Path, command: ImpactCommand) -> Result<bool> {
    match command {
        ImpactCommand::Plan {
            config,
            base,
            head,
            comparison,
            full,
            format,
            github_output,
        } => {
            let (config_path, config) = load_config(root, &config)?;
            let plan = create_plan(
                root,
                config_path,
                config,
                base.as_deref(),
                &head,
                comparison,
                full,
            )?;
            // A plan that cannot be written to GITHUB_OUTPUT prints nothing either.
            if github_output {
                write_github_output(&plan)?;
            }
            match format {
                CiOutputFormat::Json => println!("{}", serde_json::to_string_pretty(&plan)?),
                CiOutputFormat::Pretty => print_plan(&plan),
            }
        }
        ImpactCommand::Run {
            config,
            base,
            head,
            comparison,
            full,
            execution,
            cache,
            no_cache,
            plan: plan_path,
            results: results_path,
            format,
        } => {
            let (config_path, config) = load_config(root, &config)?;
            let plan = create_plan(
                root,
                config_path,
                config,
                base.as_deref(),
                &head,
                comparison,
                full,
            )?;
            let defaults = ExecutionSettings::default();
            let settings = ExecutionSettings {
                job_budget: execution.job_budget.map(std::num::NonZeroUsize::get),
                jobs: execution
                    .jobs
                    .map_or(defaults.jobs, std::num::NonZeroUsize::get),
                timeout_seconds: execution.timeout_seconds.map(std::num::NonZeroU64::get),
                max_output_bytes: execution.max_output_bytes.get(),
                require_checks: false,
                // Release evidence stays fresh unless the caller explicitly requested
                // commit-bound reuse. Ordinary retries reuse input-bound passes by default.
                cache: cache || (!no_cache && results_path.is_none()),
            };
            let artifacts: Vec<PathBuf> = [plan_path.as_ref(), results_path.as_ref()]
                .into_iter()
                .flatten()
                .map(|path| root.join(path))
                .collect();
            ensure_artifact_destinations(&artifacts)?;
            if results_path.is_some() {
                ensure_execution_source(root, &plan, &artifacts)?;
            }
            let bound = results_path.is_some();
            let (report, cache) = execute_plan(root, &plan, settings, bound, None)?;
            // Commands may edit source or switch HEAD. Never attach their
            // outcome to the planned commit unless that checkout still holds.
            // A refused run also keeps its passes out of the cache, so a later
            // run cannot reuse what this one could not attest.
            if bound {
                ensure_execution_source(root, &plan, &artifacts)?;
            }
            // A node may have redirected a parent directory since the preflight.
            ensure_artifact_destinations(&artifacts)?;
            if let Some(path) = plan_path {
                crate::atomic::write(&root.join(path), &serde_json::to_vec_pretty(&plan)?)?;
            }
            if let Some(path) = results_path {
                let results = plan_results(&plan, &report)?;
                crate::atomic::write(&root.join(path), &serde_json::to_vec_pretty(&results)?)?;
            }
            // A write failure must also discard the held commit-bound passes.
            if let Some(Err(error)) = cache.as_ref().map(TaskCache::publish) {
                eprintln!("Warning: could not record cached results: {error:#}");
            }
            match format {
                CiOutputFormat::Json => println!(
                    "{}",
                    crate::output::run_json(&report, crate::cli::Severity::Info)?
                ),
                CiOutputFormat::Pretty => {
                    println!(
                        "Impact run: {} ({} selected, {} skipped by the plan)",
                        plan.mode.label(),
                        plan.selected.len(),
                        plan.skipped.len()
                    );
                    crate::output::print_run(
                        &report,
                        crate::runner::Operation::Check,
                        crate::cli::OutputFormat::Pretty,
                        crate::cli::Severity::Info,
                        crate::cli::Severity::Info,
                        root,
                    )?;
                }
            }
            if report.failed() {
                return Ok(false);
            }
        }
        ImpactCommand::Verify {
            plan,
            results,
            format,
        } => {
            let plan_path = root.join(plan);
            let results_path = root.join(results);
            let plan: ImpactPlan = read_json(&plan_path)?;
            let results: ImpactResults = read_json(&results_path)?;
            ensure_clean_source(root, &[&plan_path, &results_path])?;
            let report = verify(root, &plan, &results)?;
            match format {
                CiOutputFormat::Json => println!("{}", serde_json::to_string_pretty(&report)?),
                CiOutputFormat::Pretty => {
                    println!(
                        "Impact gate {}: {} planned nodes at {}",
                        if report.passed { "passed" } else { "failed" },
                        report.checked_nodes,
                        report.head
                    );
                    for failure in &report.failures {
                        println!("  {}: {}", failure.id, failure.reason);
                    }
                }
            }
            if !report.passed {
                return Ok(false);
            }
        }
        ImpactCommand::Audit {
            config,
            last,
            timings,
            format,
        } => audit::run(root, &config, last, timings.as_deref(), format)?,
    }
    Ok(true)
}

/// Runs the plan's selected nodes through the shared worker pool. A node
/// starts after its dependencies pass. With the cache enabled, a node that
/// declares inputs reuses a clean pass while those inputs, every global input,
/// and the impact configuration are unchanged; `always` nodes and nodes
/// without inputs run every time. A node that declares `outputs` also runs
/// every time it is selected, because a cached pass cannot restore files it
/// produced for another revision, and a run that exits successfully without
/// leaving each output fails. With `defer_cache`, new passes wait in the
/// returned cache until the caller publishes them.
fn execute_plan(
    root: &Path,
    plan: &ImpactPlan,
    settings: ExecutionSettings,
    commit_bound: bool,
    sample_dir: Option<&Path>,
) -> Result<(RunReport, Option<TaskCache>)> {
    let started = std::time::Instant::now();
    let quality_config = crate::config::Config::load_or_default(root)?;
    let invocations = plan
        .selected
        .iter()
        .enumerate()
        .map(|(index, node)| {
            let declared = &plan.config.nodes[&node.id];
            // The cache stores only pass records, not files, so a node with
            // outputs must run to make sure they belong to this revision. A command
            // that selects its files from Git state can change without any input.
            let cacheable = !declared.always
                && !declared.inputs.is_empty()
                && declared.outputs.is_empty()
                && !crate::config::selects_files_from_git(&node.args);
            Invocation {
                id: node.id.clone(),
                name: node.id.clone(),
                command: PathBuf::from(&node.command),
                working_directory: node
                    .working_directory
                    .as_ref()
                    .map_or_else(|| root.to_path_buf(), |directory| root.join(directory)),
                args: node.args.clone(),
                env: sample_dir
                    .map(|dir| {
                        BTreeMap::from([(
                            "QUALITY_TEST_RESULTS".to_owned(),
                            dir.join(index.to_string()).to_string_lossy().into_owned(),
                        )])
                    })
                    .unwrap_or_default(),
                parser: crate::config::DiagnosticParser::Generic,
                required: true,
                install_hint: format!(
                    "Install or configure the `{}` command declared in {}.",
                    node.command, plan.config_path
                ),
                timeout_seconds: None,
                max_output_bytes: None,
                requires_files: Vec::new(),
                outputs: declared.outputs.clone(),
                depends_on: node.depends_on.clone(),
                cache: cacheable.then(|| CacheSpec {
                    inputs: declared
                        .inputs
                        .iter()
                        .chain(&plan.config.global_inputs)
                        .cloned()
                        .collect(),
                    config_files: vec![plan.config_path.clone()],
                }),
            }
        })
        .collect();
    let cache = (settings.cache && quality_config.cache.enabled).then(|| {
        let directory = crate::cache::resolve_directory(root, &quality_config.cache);
        if commit_bound {
            TaskCache::commit_bound(root, directory)
        } else {
            TaskCache::new(root, directory)
        }
    });
    let execution = crate::runner::run_invocations(
        root,
        invocations,
        crate::runner::FailurePolicy::strict(None),
        settings,
        cache.clone(),
    );
    let mut report = RunReport::new(execution.results, None, settings);
    report.skipped = execution.skipped;
    report.duration_ms = started.elapsed().as_millis();
    Ok((report, cache))
}

/// One record per selected node, in the shape `quality impact verify` reads.
fn plan_results(plan: &ImpactPlan, report: &RunReport) -> Result<ImpactResults> {
    let head = plan
        .source
        .head
        .clone()
        .context("results need a resolved head revision; the plan could not resolve one")?;
    let results = plan
        .selected
        .iter()
        .map(|node| {
            let passed = report.results.iter().any(|result| {
                result.tool == node.id && matches!(result.status, crate::runner::Status::Passed)
            });
            let ran = report.results.iter().any(|result| result.tool == node.id);
            NodeResult {
                id: node.id.clone(),
                status: if passed {
                    ResultStatus::Passed
                } else if ran {
                    ResultStatus::Failed
                } else {
                    ResultStatus::Skipped
                },
                exit_code: passed.then_some(0),
            }
        })
        .collect();
    Ok(ImpactResults {
        schema_version: SCHEMA_VERSION,
        plan_id: plan.plan_id.clone(),
        head,
        results,
    })
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    ensure!(
        fs::metadata(path)?.len() <= MAX_JSON_BYTES,
        "{} exceeds the 16 MiB JSON limit",
        path.display()
    );
    let bytes = fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("invalid JSON in {}", path.display()))
}

fn load_config(root: &Path, path: &Path) -> Result<(String, ImpactConfig)> {
    let root = root.canonicalize().context("project root does not exist")?;
    let path = root.join(path).canonicalize().with_context(|| {
        format!(
            "impact configuration {} does not exist; create it, or pass --config (see https://github.com/santi020k/quality/blob/main/docs/impact-pipelines.md)",
            path.display()
        )
    })?;
    let relative = path
        .strip_prefix(&root)
        .context("impact configuration must be inside the project root")?;
    let relative = relative
        .to_str()
        .context("impact configuration path must be UTF-8")?
        .replace(std::path::MAIN_SEPARATOR, "/");
    validate_path(&relative, false)?;
    let mut config: ImpactConfig = read_json(&path)?;
    config.normalize();
    config.validate()?;
    Ok((relative, config))
}

impl ImpactConfig {
    fn normalize(&mut self) {
        self.json_schema = None;
        sort_unique(&mut self.global_inputs);
        sort_unique(&mut self.ignored_inputs);
        for node in self.nodes.values_mut() {
            sort_unique(&mut node.inputs);
            sort_unique(&mut node.depends_on);
            sort_unique(&mut node.outputs);
        }
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == SCHEMA_VERSION,
            "unsupported impact configuration schema_version; expected 1"
        );
        ensure!(
            !self.nodes.is_empty(),
            "impact configuration must declare at least one node"
        );
        for input in self.global_inputs.iter().chain(&self.ignored_inputs) {
            validate_path(input, true)?;
        }
        let mut producers = BTreeMap::new();
        for (id, node) in &self.nodes {
            ensure!(
                !id.is_empty()
                    && id.bytes().all(|byte| byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'-' | b'_')),
                "invalid impact node ID `{id}`; use lowercase letters, digits, hyphens, or underscores"
            );
            ensure!(
                !node.command.trim().is_empty() && !node.command.chars().any(char::is_control),
                "impact node `{id}` must define a non-empty command without control characters"
            );
            ensure!(
                node.args.iter().all(|arg| !arg.contains('\0')),
                "impact node `{id}` has an argument containing NUL"
            );
            if let Some(directory) = &node.working_directory {
                validate_path(directory.trim_end_matches('/'), false)
                    .with_context(|| format!("invalid working_directory for impact node `{id}`"))?;
            }
            for input in &node.inputs {
                validate_path(input, true)?;
            }
            for output in &node.outputs {
                validate_path(output, false)
                    .with_context(|| format!("invalid output for impact node `{id}`"))?;
                if let Some(previous) = producers.insert(output, id) {
                    anyhow::bail!("duplicate output `{output}` from `{previous}` and `{id}`");
                }
            }
            for dependency in &node.depends_on {
                ensure!(
                    self.nodes.contains_key(dependency),
                    "impact node `{id}` depends on unknown node `{dependency}`"
                );
                ensure!(id != dependency, "impact node `{id}` depends on itself");
            }
        }
        batches(self, &self.nodes.keys().cloned().collect())?;
        Ok(())
    }
}

fn sort_unique(values: &mut Vec<String>) {
    values.sort();
    values.dedup();
}

fn validate_path(path: &str, directory_prefix: bool) -> Result<()> {
    let value = if directory_prefix {
        path.strip_suffix('/').unwrap_or(path)
    } else {
        path
    };
    ensure!(
        !value.is_empty()
            && !value.chars().any(char::is_control)
            && !value.contains(['\\', '*', '?', '[', ']', ':'])
            && value
                .split('/')
                .all(|part| !matches!(part, "" | "." | "..")),
        "invalid impact path `{path}`; use a relative exact file or a directory prefix ending in /, without globs or parent traversal"
    );
    Ok(())
}

fn matches_input(input: &str, path: &str) -> bool {
    if input.ends_with('/') {
        path.starts_with(input)
    } else {
        input == path
    }
}

/// A local forecast only. Unlike an impact plan it includes working-tree
/// edits and can never be supplied to the commit-bound verification commands.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct CheckImpact {
    pub full: bool,
    pub selected: Vec<String>,
}

pub(crate) fn check_impact(
    root: &Path,
    changes: Option<&crate::changes::ChangeSet>,
) -> Result<CheckImpact> {
    let (path, config) = load_config(root, Path::new("quality-impact.json"))?;
    // Unknown history or a path that cannot be represented selects everything.
    let paths = changes.and_then(|changes| {
        changes
            .selection_paths()
            .map(|item| {
                item.to_str()
                    .map(|item| item.replace(std::path::MAIN_SEPARATOR, "/"))
            })
            .collect::<Option<Vec<_>>>()
    });
    let (mode, _, selected) = match paths {
        Some(paths) => select_nodes(&config, &path, &paths, BTreeSet::new()),
        None => select_nodes(
            &config,
            &path,
            &[],
            BTreeSet::from([FullReason::ExplicitFull]),
        ),
    };
    Ok(CheckImpact {
        full: mode == PlanMode::Full,
        selected: selected.into_keys().collect(),
    })
}

fn create_plan(
    root: &Path,
    config_path: String,
    config: ImpactConfig,
    base: Option<&str>,
    head: &str,
    comparison: ImpactComparison,
    full: bool,
) -> Result<ImpactPlan> {
    config.validate()?;
    let (source, changed_paths, reasons) = discover(root, base, head, comparison, full);
    let (mode, reasons, selections) = select_nodes(&config, &config_path, &changed_paths, reasons);
    let selected_ids = selections.keys().cloned().collect();
    let batches = batches(&config, &selected_ids)?;
    let selected = selections
        .into_iter()
        .map(|(id, reasons)| {
            let node = &config.nodes[&id];
            PlannedNode {
                id: id.clone(),
                command: node.command.clone(),
                args: node.args.clone(),
                working_directory: node.working_directory.clone(),
                depends_on: node.depends_on.clone(),
                reasons: reasons.into_iter().collect(),
            }
        })
        .collect();
    let skipped = config
        .nodes
        .keys()
        .filter(|id| !selected_ids.contains(*id))
        .map(|id| SkippedNode {
            id: id.clone(),
            reason: "No changed input, affected dependency, or selected dependent".to_owned(),
        })
        .collect();
    let mut plan = ImpactPlan {
        schema_version: SCHEMA_VERSION,
        quality_version: env!("CARGO_PKG_VERSION").to_owned(),
        plan_id: String::new(),
        config_path,
        config,
        source,
        full_requested: full,
        mode,
        changed_paths,
        reasons: reasons.into_iter().collect(),
        selected,
        skipped,
        batches,
    };
    plan.plan_id = plan_identity(root, &plan)?;
    Ok(plan)
}

/// The selected nodes and their reasons.
type Selections = BTreeMap<String, BTreeSet<SelectionReason>>;

/// Classifies `changed_paths` under `config` and selects the nodes they affect, on top
/// of the full-run `reasons` already found. `impact plan` and `impact audit` share this,
/// so a replayed commit follows exactly the rules of a real plan.
fn select_nodes(
    config: &ImpactConfig,
    config_path: &str,
    changed_paths: &[String],
    mut reasons: BTreeSet<FullReason>,
) -> (PlanMode, BTreeSet<FullReason>, Selections) {
    let mut selections: Selections = BTreeMap::new();
    for (id, node) in &config.nodes {
        if node.always {
            selections
                .entry(id.clone())
                .or_default()
                .insert(SelectionReason::Always);
        }
    }
    for path in changed_paths {
        if path == config_path {
            reasons.insert(FullReason::PolicyChanged);
        }
        let global = config
            .global_inputs
            .iter()
            .any(|input| matches_input(input, path));
        if global {
            reasons.insert(FullReason::GlobalInput { path: path.clone() });
        }
        let mut classified = false;
        for (id, node) in &config.nodes {
            if node.inputs.iter().any(|input| matches_input(input, path)) {
                selections
                    .entry(id.clone())
                    .or_default()
                    .insert(SelectionReason::Input { path: path.clone() });
                classified = true;
            }
        }
        if !classified
            && !global
            && path != config_path
            && !config
                .ignored_inputs
                .iter()
                .any(|input| matches_input(input, path))
        {
            reasons.insert(FullReason::UnclassifiedInput { path: path.clone() });
        }
    }
    let mode = if reasons.is_empty() {
        PlanMode::Affected
    } else {
        PlanMode::Full
    };
    if mode == PlanMode::Full {
        for id in config.nodes.keys() {
            selections
                .entry(id.clone())
                .or_default()
                .insert(SelectionReason::Full);
        }
    } else {
        // First propagate actual impact downstream; prerequisite inclusion must
        // not invalidate otherwise unaffected siblings sharing the prerequisite.
        loop {
            let mut additions = Vec::new();
            for (id, node) in &config.nodes {
                for dependency in &node.depends_on {
                    if selections.contains_key(dependency) {
                        additions.push((
                            id.clone(),
                            SelectionReason::Dependent {
                                node: dependency.clone(),
                            },
                        ));
                    }
                }
            }
            let mut changed = false;
            for (id, reason) in additions {
                changed |= selections.entry(id).or_default().insert(reason);
            }
            if !changed {
                break;
            }
        }
        loop {
            let mut additions = Vec::new();
            for id in selections.keys() {
                for dependency in &config.nodes[id].depends_on {
                    additions.push((
                        dependency.clone(),
                        SelectionReason::Prerequisite { node: id.clone() },
                    ));
                }
            }
            let mut changed = false;
            for (id, reason) in additions {
                changed |= selections.entry(id).or_default().insert(reason);
            }
            if !changed {
                break;
            }
        }
    }
    (mode, reasons, selections)
}

fn batches(config: &ImpactConfig, selected: &BTreeSet<String>) -> Result<Vec<Vec<String>>> {
    let mut pending = selected.clone();
    let mut complete = BTreeSet::new();
    let mut result = Vec::new();
    while !pending.is_empty() {
        let ready: Vec<String> = pending
            .iter()
            .filter(|id| {
                config.nodes[*id]
                    .depends_on
                    .iter()
                    .all(|dependency| complete.contains(dependency))
            })
            .cloned()
            .collect();
        ensure!(
            !ready.is_empty(),
            "impact dependency graph contains a cycle or an omitted prerequisite"
        );
        for id in &ready {
            pending.remove(id);
            complete.insert(id.clone());
        }
        result.push(ready);
    }
    Ok(result)
}

fn discover(
    root: &Path,
    base: Option<&str>,
    head: &str,
    comparison: ImpactComparison,
    full: bool,
) -> (PlanSource, Vec<String>, BTreeSet<FullReason>) {
    let mut reasons = BTreeSet::new();
    if full {
        reasons.insert(FullReason::ExplicitFull);
    }
    let mut source = PlanSource {
        requested_base: base.map(str::to_owned),
        requested_head: head.to_owned(),
        comparison,
        base: None,
        head: None,
        merge_base: None,
    };
    source.head = resolve_revision(root, head).ok();
    if source.head.is_none() {
        reasons.insert(FullReason::HeadUnavailable);
    }
    if let Some(base) = base {
        source.base = resolve_revision(root, base).ok();
        if source.base.is_none() {
            reasons.insert(FullReason::BaseUnavailable);
        }
    } else if !full {
        reasons.insert(FullReason::BaseUnavailable);
    }
    let (Some(base), Some(head)) = (&source.base, &source.head) else {
        return (source, Vec::new(), reasons);
    };
    let ancestor = match comparison {
        ImpactComparison::Direct => base.clone(),
        ImpactComparison::MergeBase => match git_text(root, &["merge-base", base, head]) {
            Ok(ancestor) => {
                source.merge_base = Some(ancestor.clone());
                ancestor
            }
            Err(_) => {
                reasons.insert(FullReason::MergeBaseUnavailable);
                return (source, Vec::new(), reasons);
            }
        },
    };
    let paths = match changed_paths(root, &ancestor, head) {
        Ok(paths) => paths,
        Err(_) => {
            reasons.insert(FullReason::ComparisonUnavailable);
            Vec::new()
        }
    };
    (source, paths, reasons)
}

pub(crate) fn changed_paths(root: &Path, base: &str, head: &str) -> Result<Vec<String>> {
    changed_paths_with(isolated_command(root), base, head)
}

/// [`changed_paths`] through a prepared Git command, such as one that may not fetch.
fn changed_paths_with(
    mut git: std::process::Command,
    base: &str,
    head: &str,
) -> Result<Vec<String>> {
    let output = git
        .args([
            "diff",
            "--relative",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "-z",
            base,
            head,
            "--",
            ".",
        ])
        .output()
        .context("could not run Git")?;
    ensure!(output.status.success(), "Git comparison failed");
    let mut paths = BTreeSet::new();
    for path in output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
    {
        paths.insert(git_relative_path(path)?);
    }
    Ok(paths.into_iter().collect())
}

/// One NUL-separated path from Git output, relative to the project root.
fn git_relative_path(raw: &[u8]) -> Result<String> {
    let path = String::from_utf8(raw.to_vec()).context("Git returned a non-UTF-8 path")?;
    // Git paths may contain literal glob characters; only their relative
    // structure matters here, not the stricter configuration matcher syntax.
    ensure!(
        !path.starts_with('/') && path.split('/').all(|part| !matches!(part, "" | "." | "..")),
        "Git returned an invalid relative path"
    );
    Ok(path)
}

pub(crate) fn resolve_revision(root: &Path, revision: &str) -> Result<String> {
    crate::git::resolve_revision(isolated_command(root), revision)
}

fn git(root: &Path, args: &[&str]) -> Result<Output> {
    isolated_command(root)
        .args(args)
        .output()
        .context("could not run Git")
}

fn git_text(root: &Path, args: &[&str]) -> Result<String> {
    let output = git(root, args)?;
    ensure!(output.status.success(), "Git command failed");
    Ok(String::from_utf8(output.stdout)
        .context("Git returned non-UTF-8 output")?
        .trim()
        .to_owned())
}

fn plan_identity(root: &Path, plan: &ImpactPlan) -> Result<String> {
    let mut canonical = plan.clone();
    canonical.plan_id.clear();
    let bytes = serde_json::to_vec(&canonical)?;
    let mut child = isolated_command(root)
        .args(["hash-object", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Git is required to bind the impact plan identity")?;
    let mut stdin = child
        .stdin
        .take()
        .context("could not open Git hash input")?;
    stdin.write_all(&bytes)?;
    drop(stdin);
    let output = child.wait_with_output()?;
    ensure!(
        output.status.success(),
        "Git could not hash the impact plan"
    );
    let digest = String::from_utf8(output.stdout)?.trim().to_owned();
    ensure!(
        (digest.len() == 40 || digest.len() == 64)
            && digest.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Git returned an invalid plan digest"
    );
    Ok(format!("git-blob:{digest}"))
}

fn verify(root: &Path, plan: &ImpactPlan, results: &ImpactResults) -> Result<VerificationReport> {
    ensure!(
        plan.schema_version == SCHEMA_VERSION && results.schema_version == SCHEMA_VERSION,
        "unsupported impact plan or result schema_version; expected 1"
    );
    ensure!(
        plan.quality_version == env!("CARGO_PKG_VERSION"),
        "impact plan was produced by a different Quality version; regenerate it"
    );
    validate_path(&plan.config_path, false)?;
    plan.config.validate()?;
    ensure!(
        plan_identity(root, plan)? == plan.plan_id,
        "impact plan identity does not match its contents"
    );
    let head = plan
        .source
        .head
        .as_deref()
        .context("cannot verify a plan without a resolved source revision")?;
    ensure!(
        resolve_revision(root, "HEAD")? == head,
        "checkout HEAD does not match the impact plan revision"
    );
    let (config_path, config) = load_config(root, Path::new(&plan.config_path))?;
    ensure!(
        config == plan.config,
        "impact policy changed after planning; regenerate the plan"
    );
    // Verification requires the policy itself to belong to the claimed commit.
    let prefix = git_text(root, &["rev-parse", "--show-prefix"])?;
    let committed_policy = git(
        root,
        &["show", &format!("{head}:{prefix}{}", plan.config_path)],
    )?;
    ensure!(
        committed_policy.status.success(),
        "impact policy must be committed at the planned revision before verification"
    );
    let mut committed_config: ImpactConfig = serde_json::from_slice(&committed_policy.stdout)
        .context("committed impact policy is invalid")?;
    committed_config.normalize();
    ensure!(
        committed_config == config,
        "working impact policy differs from the planned source revision"
    );
    let base = plan
        .source
        .base
        .as_deref()
        .or(plan.source.requested_base.as_deref());
    let mut expected = create_plan(
        root,
        config_path,
        config,
        base,
        head,
        plan.source.comparison,
        plan.full_requested,
    )?;
    expected.source.requested_base = plan.source.requested_base.clone();
    expected.source.requested_head = plan.source.requested_head.clone();
    expected.plan_id = plan_identity(root, &expected)?;
    ensure!(
        &expected == plan,
        "impact plan selection, dependency batches, or Git comparison is inconsistent; regenerate it"
    );
    ensure!(
        results.plan_id == plan.plan_id,
        "results belong to a different impact plan"
    );
    ensure!(
        results.head == head,
        "results belong to a different source revision"
    );
    let selected: BTreeSet<_> = plan.selected.iter().map(|node| node.id.as_str()).collect();
    let mut records = BTreeMap::new();
    for result in &results.results {
        ensure!(
            selected.contains(result.id.as_str()),
            "result for unselected or unknown node `{}`",
            result.id
        );
        ensure!(
            records.insert(result.id.as_str(), result).is_none(),
            "duplicate result for impact node `{}`",
            result.id
        );
    }
    let mut failures = Vec::new();
    for id in &selected {
        let reason = match records.get(id) {
            None => Some("missing result"),
            Some(result) => match result.status {
                ResultStatus::Passed if result.exit_code == Some(0) => None,
                ResultStatus::Passed => Some("passed result requires exit_code 0"),
                ResultStatus::Failed => Some("node failed"),
                ResultStatus::Cancelled => Some("node was cancelled"),
                ResultStatus::Skipped => Some("selected node was skipped"),
            },
        };
        if let Some(reason) = reason {
            failures.push(VerificationFailure {
                id: (*id).to_owned(),
                reason,
            });
        }
    }
    Ok(VerificationReport {
        schema_version: VERIFICATION_SCHEMA_VERSION,
        ok: failures.is_empty(),
        plan_id: plan.plan_id.clone(),
        head: head.to_owned(),
        passed: failures.is_empty(),
        checked_nodes: selected.len(),
        failures,
    })
}

fn ensure_execution_source(root: &Path, plan: &ImpactPlan, artifacts: &[PathBuf]) -> Result<()> {
    let head = plan
        .source
        .head
        .as_deref()
        .context("commit-bound results require a resolved source revision")?;
    ensure!(
        resolve_revision(root, "HEAD")? == head,
        "checkout HEAD does not match the impact plan revision; --results requires executing the planned commit"
    );
    // A first run has not written its artifacts yet. Existing designated
    // artifacts remain allowed, while every other untracked source is rejected.
    let existing: Vec<&Path> = artifacts
        .iter()
        .filter(|path| path.exists())
        .map(PathBuf::as_path)
        .collect();
    ensure_clean_source(root, &existing)
}

/// Plan and results files are new or untracked artifacts. Writing one over a
/// tracked file would change the checkout being attested, and writing both to
/// one file would leave `impact verify` without the plan it reads.
fn ensure_artifact_destinations(artifacts: &[PathBuf]) -> Result<()> {
    let mut destinations = BTreeSet::new();
    for artifact in artifacts {
        let destination = resolved_destination(artifact)?;
        // Let Git find the worktree containing the output. A project can
        // live below the checkout root, or write into a different checkout.
        let directory = destination
            .ancestors()
            .skip(1)
            .find(|path| path.is_dir())
            .context("could not locate the impact artifact's parent directory")?;
        let relative = destination
            .strip_prefix(directory)?
            .to_str()
            .context("impact artifact path must be UTF-8")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        let (name, pathspec) = if ignores_case(directory)? {
            (
                relative.to_lowercase(),
                format!(":(literal,icase){relative}"),
            )
        } else {
            (relative.clone(), format!(":(literal){relative}"))
        };
        ensure!(
            destinations.insert(directory.join(name)),
            "--plan and --results name the same file; give each artifact its own path"
        );
        let tracked = git(directory, &["ls-files", "-z", "--", &pathspec])?;
        // A temporary directory outside Git is a valid destination. An
        // unreadable index inside a repository is not evidence of safety.
        if !tracked.status.success() {
            ensure!(
                !git(directory, &["rev-parse", "--git-dir"])?
                    .status
                    .success(),
                "could not check whether {} is tracked by Git",
                artifact.display()
            );
            continue;
        }
        ensure!(
            tracked.stdout.is_empty(),
            "{} is tracked by Git; write impact artifacts to new or untracked paths",
            artifact.display()
        );
    }
    Ok(())
}

/// Account for case aliases before either artifact exists, without creating
/// probe files. macOS can mount both kinds of volumes in a single checkout.
fn ignores_case(directory: &Path) -> Result<bool> {
    #[cfg(target_os = "macos")]
    {
        let path = std::ffi::CString::new(directory.as_os_str().as_encoded_bytes())?;
        // SAFETY: the NUL-terminated path stays alive throughout the read-only query.
        match unsafe { libc::pathconf(path.as_ptr(), libc::_PC_CASE_SENSITIVE) } {
            0 => return Ok(true),
            1 => return Ok(false),
            _ => {}
        }
    }
    // Git records its filesystem probe in the checkout. Outside Git, fall
    // back to the platform default.
    let setting = git(directory, &["config", "--bool", "--get", "core.ignoreCase"])?;
    Ok(if setting.status.success() {
        setting.stdout.starts_with(b"true")
    } else {
        cfg!(any(windows, target_os = "macos"))
    })
}

/// Resolve existing directory links in order, folding `..` even when its
/// preceding directory will only be created during the write. The atomic
/// rename replaces the final entry itself, including a symlink at that name.
fn resolved_destination(path: &Path) -> Result<PathBuf> {
    let name = path
        .file_name()
        .context("impact artifact needs a filename")?;
    let parent = path.parent().context("impact artifact needs a directory")?;
    let mut directory = PathBuf::new();
    for component in parent.components() {
        match component {
            Component::ParentDir => {
                directory.pop();
            }
            Component::Normal(segment) => {
                directory.push(segment);
                match directory.canonicalize() {
                    Ok(resolved) => directory = resolved,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(error).with_context(|| {
                            format!("could not resolve impact directory {}", directory.display())
                        });
                    }
                }
            }
            _ => directory.push(component),
        }
    }
    let destination = directory.join(name);
    // Preserve the on-disk spelling of regular files on case-insensitive
    // filesystems. Git's literal pathspec still distinguishes case.
    if destination
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_file())
    {
        return Ok(destination.canonicalize()?);
    }
    Ok(destination)
}

/// The first tracked path with an assume-unchanged or skip-worktree index flag.
/// `git status` and `git diff` trust those flags, so they can hide modified or
/// missing tracked files; an empty status is not proof of a clean checkout.
pub(crate) fn hidden_index_entry(root: &Path) -> Result<Option<String>> {
    let tracked_paths = git(
        root,
        &["ls-files", "--recurse-submodules", "-v", "-z", "--", "."],
    )?;
    ensure!(
        tracked_paths.status.success(),
        "could not inspect tracked source index flags"
    );
    Ok(tracked_paths
        .stdout
        .split(|byte| *byte == 0)
        .find(|entry| {
            entry
                .first()
                .is_some_and(|tag| tag.is_ascii_lowercase() || *tag == b'S')
        })
        .map(|entry| String::from_utf8_lossy(entry.get(2..).unwrap_or_default()).into_owned()))
}

fn ensure_clean_source(root: &Path, artifacts: &[&Path]) -> Result<()> {
    // Reject hidden edits without changing the caller's index.
    if let Some(path) = hidden_index_entry(root)? {
        bail!(
            "impact verification rejects assume-unchanged or skip-worktree index flags on {path:?}; clear those flags or use a fresh full checkout, then rerun verification"
        );
    }
    let tracked = git(
        root,
        &[
            "diff",
            "--quiet",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "HEAD",
            "--",
            ".",
        ],
    )?;
    ensure!(
        tracked.status.success(),
        "impact verification requires a clean committed checkout; tracked files differ from HEAD"
    );
    let canonical_root = root.canonicalize()?;
    let mut allowed = BTreeSet::new();
    for artifact in artifacts {
        let canonical = artifact
            .canonicalize()
            .context("impact artifact does not exist")?;
        if let Ok(relative) = canonical.strip_prefix(&canonical_root) {
            allowed.insert(
                relative
                    .to_str()
                    .context("impact artifact path must be UTF-8")?
                    .replace(std::path::MAIN_SEPARATOR, "/"),
            );
        }
    }
    let output = git(
        root,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            ".",
        ],
    )?;
    ensure!(
        output.status.success(),
        "could not inspect untracked source files"
    );
    for path in output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
    {
        let path =
            String::from_utf8(path.to_vec()).context("untracked source path must be UTF-8")?;
        ensure!(
            allowed.contains(&path),
            "impact verification requires a clean committed checkout; untracked file `{path}` is not a supplied plan or results artifact"
        );
    }
    Ok(())
}

impl PlanMode {
    fn label(self) -> &'static str {
        match self {
            Self::Affected => "affected",
            Self::Full => "full",
        }
    }
}

/// Why a full plan selects every node, one line per kind of reason. Changed paths of the
/// same kind share a line, so a large change stays a short list.
fn full_reason_lines(reasons: &[FullReason]) -> Vec<String> {
    let paths = |pick: fn(&FullReason) -> Option<&str>| -> Vec<&str> {
        reasons.iter().filter_map(pick).collect()
    };
    let global = paths(|reason| match reason {
        FullReason::GlobalInput { path } => Some(path),
        _ => None,
    });
    let unclassified = paths(|reason| match reason {
        FullReason::UnclassifiedInput { path } => Some(path),
        _ => None,
    });
    let mut lines: Vec<String> = reasons
        .iter()
        .filter_map(|reason| match reason {
            FullReason::ExplicitFull => Some("--full was requested".to_owned()),
            FullReason::HeadUnavailable => {
                Some("the head revision could not be resolved".to_owned())
            }
            FullReason::BaseUnavailable => {
                Some("the base revision could not be resolved".to_owned())
            }
            FullReason::MergeBaseUnavailable => {
                Some("the base and head revisions share no merge base".to_owned())
            }
            FullReason::ComparisonUnavailable => {
                Some("the base and head revisions could not be compared".to_owned())
            }
            FullReason::PolicyChanged => Some("the impact configuration changed".to_owned()),
            FullReason::GlobalInput { .. } | FullReason::UnclassifiedInput { .. } => None,
        })
        .collect();
    if !global.is_empty() {
        lines.push(format!(
            "{} changed: {}",
            crate::term::plural(global.len(), "global input"),
            crate::term::sample(&global, 3)
        ));
    }
    if !unclassified.is_empty() {
        lines.push(format!(
            "{} no node declares: {}",
            crate::term::plural(unclassified.len(), "changed path"),
            crate::term::sample(&unclassified, 3)
        ));
    }
    lines
}

/// Why a node was selected, in one line.
fn selection_summary(reasons: &[SelectionReason]) -> String {
    let inputs: Vec<&str> = reasons
        .iter()
        .filter_map(|reason| match reason {
            SelectionReason::Input { path } => Some(path.as_str()),
            _ => None,
        })
        .collect();
    let nodes = |pick: fn(&SelectionReason) -> Option<&str>| -> Vec<&str> {
        reasons.iter().filter_map(pick).collect()
    };
    let dependencies = nodes(|reason| match reason {
        SelectionReason::Dependent { node } => Some(node),
        _ => None,
    });
    let dependents = nodes(|reason| match reason {
        SelectionReason::Prerequisite { node } => Some(node),
        _ => None,
    });
    let mut parts = Vec::new();
    if reasons.contains(&SelectionReason::Full) {
        parts.push("full plan".to_owned());
    }
    if reasons.contains(&SelectionReason::Always) {
        parts.push("always runs".to_owned());
    }
    if !inputs.is_empty() {
        parts.push(format!(
            "{} ({})",
            crate::term::plural(inputs.len(), "changed input"),
            crate::term::sample(&inputs, 2)
        ));
    }
    if !dependencies.is_empty() {
        parts.push(format!("depends on {}", dependencies.join(", ")));
    }
    if !dependents.is_empty() {
        parts.push(format!("needed by {}", dependents.join(", ")));
    }
    parts.join("; ")
}

/// `any`, the selected `nodes` as JSON, and one true or false per node, so that a
/// workflow can run a job only when its node is selected.
fn write_github_output(plan: &ImpactPlan) -> Result<()> {
    use std::io::Write as _;
    let ids: Vec<&str> = plan.config.nodes.keys().map(String::as_str).collect();
    crate::runner::ensure_distinct_outputs(
        "impact node",
        &ids,
        &["any", "nodes"],
        "rename the node in quality-impact.json",
    )?;
    let path = std::env::var_os("GITHUB_OUTPUT")
        .filter(|path| !path.is_empty())
        .context("--github-output needs GITHUB_OUTPUT, which GitHub Actions sets")?;
    let selected: Vec<&str> = plan.selected.iter().map(|node| node.id.as_str()).collect();
    let mut text = format!(
        "any={}\nnodes={}\n",
        !selected.is_empty(),
        serde_json::to_string(&selected)?
    );
    for id in plan.config.nodes.keys() {
        text.push_str(&format!("{id}={}\n", selected.contains(&id.as_str())));
    }
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .context("could not write GITHUB_OUTPUT")
}

fn print_plan(plan: &ImpactPlan) {
    println!(
        "Impact plan: {} ({}, {} selected, {} skipped)",
        plan.mode.label(),
        crate::term::plural(plan.changed_paths.len(), "changed path"),
        plan.selected.len(),
        plan.skipped.len()
    );
    println!("Plan: {}", plan.plan_id);
    println!(
        "Source: {}",
        plan.source
            .head
            .as_deref()
            .unwrap_or("unavailable; verification will require a resolved revision")
    );
    println!("Only committed source changes are compared; commands are not executed.");
    let reasons = full_reason_lines(&plan.reasons);
    if !reasons.is_empty() {
        println!();
        println!("Every node is selected because:");
        for reason in reasons {
            println!("  - {reason}");
        }
    }
    if !plan.batches.is_empty() {
        println!();
        for (index, batch) in plan.batches.iter().enumerate() {
            println!("Batch {}: {}", index + 1, batch.join(", "));
        }
    }
    let width = plan
        .selected
        .iter()
        .map(|node| node.id.as_str())
        .chain(plan.skipped.iter().map(|node| node.id.as_str()))
        .map(crate::term::visible_width)
        .max()
        .unwrap_or(0);
    if !plan.selected.is_empty() {
        println!();
        println!("Selected:");
        for node in &plan.selected {
            println!(
                "  {}  {}",
                crate::term::pad(&node.id, width),
                crate::term::command_line(&node.command, &node.args)
            );
            println!(
                "  {}  {}",
                " ".repeat(width),
                selection_summary(&node.reasons)
            );
        }
    }
    if !plan.skipped.is_empty() {
        println!();
        println!("Skipped:");
        for node in &plan.skipped {
            println!("  {}  {}", crate::term::pad(&node.id, width), node.reason);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn plan_reasons_read_as_grouped_sentences() {
        let path = |path: &str| path.to_owned();
        let reasons = [
            FullReason::PolicyChanged,
            FullReason::GlobalInput {
                path: path("Cargo.lock"),
            },
            FullReason::GlobalInput {
                path: path("Cargo.toml"),
            },
            FullReason::GlobalInput {
                path: path("biome.json"),
            },
            FullReason::GlobalInput {
                path: path("turbo.json"),
            },
            FullReason::UnclassifiedInput {
                path: path("notes.md"),
            },
        ];
        assert_eq!(
            full_reason_lines(&reasons),
            [
                "the impact configuration changed",
                "4 global inputs changed: Cargo.lock, Cargo.toml, biome.json, and 1 more",
                "1 changed path no node declares: notes.md",
            ]
        );
        let selection = [
            SelectionReason::Always,
            SelectionReason::Input {
                path: path("src/a.rs"),
            },
            SelectionReason::Dependent {
                node: path("build"),
            },
            SelectionReason::Prerequisite {
                node: path("deploy"),
            },
        ];
        assert_eq!(
            selection_summary(&selection),
            "always runs; 1 changed input (src/a.rs); depends on build; needed by deploy"
        );
    }

    fn checked_git(root: &Path, args: &[&str]) -> String {
        let output = git(root, args).unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn write(root: &Path, path: &str, content: &str) {
        let target = root.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, content).unwrap();
    }

    fn fixture_config() -> ImpactConfig {
        serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "global_inputs": ["shared/", "lockfile"],
            "ignored_inputs": ["docs/"],
            "nodes": {
                "core": {"inputs":["core/"],"command":"cargo","args":["build"]},
                "web": {"inputs":["web/"],"depends_on":["core"],"command":"pnpm","args":["exec","turbo","run","build"]},
                "browser": {"depends_on":["web"],"command":"pnpm","args":["test:browser"]},
                "other": {"inputs":["other/"],"depends_on":["core"],"command":"cargo","args":["test"]},
                "native": {"inputs":["native/"],"command":"./gradlew","args":["test"]},
                "audit": {"always":true,"command":"pnpm","args":["audit"]}
            }
        })).unwrap()
    }

    fn repository() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        checked_git(temp.path(), &["init", "--quiet"]);
        checked_git(
            temp.path(),
            &["config", "user.email", "quality@example.test"],
        );
        checked_git(temp.path(), &["config", "user.name", "Quality Tests"]);
        write(
            temp.path(),
            "quality-impact.json",
            &serde_json::to_string_pretty(&fixture_config()).unwrap(),
        );
        for path in [
            "core/code.rs",
            "web/view.ts",
            "other/code.rs",
            "native/Main.kt",
            "docs/guide.md",
        ] {
            write(temp.path(), path, "initial\n");
        }
        commit(temp.path());
        temp
    }

    fn commit(root: &Path) {
        checked_git(root, &["add", "."]);
        checked_git(root, &["commit", "--quiet", "-m", "fixture"]);
    }

    fn plan(root: &Path, base: &str) -> ImpactPlan {
        let (path, config) = load_config(root, Path::new("quality-impact.json")).unwrap();
        create_plan(
            root,
            path,
            config,
            Some(base),
            "HEAD",
            ImpactComparison::MergeBase,
            false,
        )
        .unwrap()
    }

    fn ids(plan: &ImpactPlan) -> Vec<&str> {
        plan.selected.iter().map(|node| node.id.as_str()).collect()
    }

    fn passing_results(plan: &ImpactPlan) -> ImpactResults {
        ImpactResults {
            schema_version: 1,
            plan_id: plan.plan_id.clone(),
            head: plan.source.head.clone().unwrap(),
            results: plan
                .selected
                .iter()
                .map(|node| NodeResult {
                    id: node.id.clone(),
                    status: ResultStatus::Passed,
                    exit_code: Some(0),
                })
                .collect(),
        }
    }

    #[test]
    fn selects_dependents_and_prerequisites_without_unaffected_siblings() {
        let repo = repository();
        write(repo.path(), "web/view.ts", "changed\n");
        commit(repo.path());
        let plan = plan(repo.path(), "HEAD~1");
        assert_eq!(ids(&plan), ["audit", "browser", "core", "web"]);
        assert_eq!(plan.mode, PlanMode::Affected);
        assert_eq!(
            plan.batches,
            vec![vec!["audit", "core"], vec!["web"], vec!["browser"]]
        );
        assert_eq!(plan.schema_version, 1);
        let report = verify(repo.path(), &plan, &passing_results(&plan)).unwrap();
        assert!(report.passed);
        // Plans and results stay at version 1; the verification report requires `ok`.
        let report = serde_json::to_value(&report).unwrap();
        assert_eq!(report["schema_version"], 2);
        assert_eq!(report["ok"], true);
    }

    #[test]
    fn propagates_shared_package_change_transitively() {
        let repo = repository();
        write(repo.path(), "core/code.rs", "changed\n");
        commit(repo.path());
        let plan = plan(repo.path(), "HEAD~1");
        assert_eq!(ids(&plan), ["audit", "browser", "core", "other", "web"]);
        assert!(!ids(&plan).contains(&"native"));
    }

    #[test]
    fn no_change_and_ignored_docs_keep_live_checks() {
        let repo = repository();
        assert_eq!(ids(&plan(repo.path(), "HEAD")), ["audit"]);
        write(repo.path(), "docs/guide.md", "changed\n");
        commit(repo.path());
        assert_eq!(ids(&plan(repo.path(), "HEAD~1")), ["audit"]);
    }

    #[test]
    fn shared_unknown_and_policy_changes_select_full_graph() {
        for path in ["shared/config", "unknown file", "lockfile"] {
            let repo = repository();
            write(repo.path(), path, "changed\n");
            commit(repo.path());
            let plan = plan(repo.path(), "HEAD~1");
            assert_eq!(plan.mode, PlanMode::Full, "{path}");
            assert_eq!(plan.selected.len(), fixture_config().nodes.len());
        }
        let repo = repository();
        let mut config = fixture_config();
        config.ignored_inputs.push("notes/".to_owned());
        write(
            repo.path(),
            "quality-impact.json",
            &serde_json::to_string(&config).unwrap(),
        );
        commit(repo.path());
        assert!(
            plan(repo.path(), "HEAD~1")
                .reasons
                .contains(&FullReason::PolicyChanged)
        );
    }

    #[test]
    fn renames_and_deletions_include_old_scope_and_unicode_paths() {
        let repo = repository();
        checked_git(repo.path(), &["mv", "web/view.ts", "native/á view.ts"]);
        fs::remove_file(repo.path().join("other/code.rs")).unwrap();
        commit(repo.path());
        let plan = plan(repo.path(), "HEAD~1");
        assert_eq!(
            plan.changed_paths,
            ["native/á view.ts", "other/code.rs", "web/view.ts"]
        );
        assert_eq!(plan.mode, PlanMode::Affected);
        assert_eq!(plan.selected.len(), fixture_config().nodes.len());
    }

    #[test]
    fn plans_are_deterministic_and_ignore_local_source_edits() {
        let repo = repository();
        let first = plan(repo.path(), "HEAD");
        write(repo.path(), "web/view.ts", "uncommitted\n");
        write(repo.path(), "new-untracked", "untracked\n");
        checked_git(repo.path(), &["add", "web/view.ts"]);
        let second = plan(repo.path(), "HEAD");
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&second).unwrap()
        );
    }

    #[test]
    fn distinguishes_merge_base_and_direct_comparisons() {
        let repo = repository();
        let ancestor = resolve_revision(repo.path(), "HEAD").unwrap();
        write(repo.path(), "native/Main.kt", "base branch\n");
        commit(repo.path());
        let base = resolve_revision(repo.path(), "HEAD").unwrap();
        checked_git(repo.path(), &["checkout", "--quiet", "--detach", &ancestor]);
        write(repo.path(), "web/view.ts", "head branch\n");
        commit(repo.path());
        let merge = plan(repo.path(), &base);
        let (path, config) = load_config(repo.path(), Path::new("quality-impact.json")).unwrap();
        let direct = create_plan(
            repo.path(),
            path,
            config,
            Some(&base),
            "HEAD",
            ImpactComparison::Direct,
            false,
        )
        .unwrap();
        assert!(!ids(&merge).contains(&"native"));
        assert!(ids(&direct).contains(&"native"));
        assert!(
            verify(repo.path(), &direct, &passing_results(&direct))
                .unwrap()
                .passed
        );
    }

    #[test]
    fn missing_or_hostile_refs_fall_back_without_shell_interpretation() {
        let repo = repository();
        for base in [
            "missing-ref",
            "--help",
            "HEAD;touch injected",
            "$(touch injected)",
        ] {
            let plan = plan(repo.path(), base);
            assert_eq!(plan.mode, PlanMode::Full);
            assert!(plan.reasons.contains(&FullReason::BaseUnavailable));
            assert!(
                verify(repo.path(), &plan, &passing_results(&plan))
                    .unwrap()
                    .passed
            );
        }
        assert!(!repo.path().join("injected").exists());
    }

    #[test]
    fn full_plan_without_base_and_missing_head_are_explicit() {
        let repo = repository();
        let (path, config) = load_config(repo.path(), Path::new("quality-impact.json")).unwrap();
        let full = create_plan(
            repo.path(),
            path.clone(),
            config.clone(),
            None,
            "HEAD",
            ImpactComparison::MergeBase,
            true,
        )
        .unwrap();
        assert!(
            verify(repo.path(), &full, &passing_results(&full))
                .unwrap()
                .passed
        );
        let invalid = create_plan(
            repo.path(),
            path,
            config,
            None,
            "missing",
            ImpactComparison::MergeBase,
            true,
        )
        .unwrap();
        assert_eq!(invalid.mode, PlanMode::Full);
        let results = ImpactResults {
            schema_version: 1,
            plan_id: invalid.plan_id.clone(),
            head: String::new(),
            results: Vec::new(),
        };
        assert!(verify(repo.path(), &invalid, &results).is_err());
    }

    #[test]
    fn configuration_rejects_empty_unknown_cyclic_and_escaping_graphs() {
        assert!(serde_json::from_str::<ImpactConfig>(
            r#"{"schema_version":1,"nodes":{"check":{"command":"first"},"check":{"command":"second"}}}"#
        ).is_err());
        let mut empty = fixture_config();
        empty.nodes.clear();
        assert!(empty.validate().is_err());
        let mut missing = fixture_config();
        missing
            .nodes
            .get_mut("core")
            .unwrap()
            .depends_on
            .push("missing".to_owned());
        assert!(missing.validate().is_err());
        let mut cycle = fixture_config();
        cycle
            .nodes
            .get_mut("core")
            .unwrap()
            .depends_on
            .push("browser".to_owned());
        assert!(cycle.validate().is_err());
        let mut self_edge = fixture_config();
        self_edge
            .nodes
            .get_mut("core")
            .unwrap()
            .depends_on
            .push("core".to_owned());
        assert!(self_edge.validate().is_err());
        for path in [
            "../outside",
            "/absolute",
            "src/**",
            "./src",
            "src//",
            "C:/repo",
            "src\\file",
        ] {
            let mut config = fixture_config();
            config
                .nodes
                .get_mut("core")
                .unwrap()
                .inputs
                .push(path.to_owned());
            assert!(config.validate().is_err(), "{path}");
        }
        let mut cwd = fixture_config();
        cwd.nodes.get_mut("core").unwrap().working_directory = Some("../other".to_owned());
        assert!(cwd.validate().is_err());
        assert!(
            serde_json::from_str::<ImpactConfig>(
                r#"{"schema_version":1,"nodes":{},"unknown":true}"#
            )
            .is_err()
        );
    }

    #[test]
    fn impact_outputs_are_files_with_one_producer() {
        for path in [
            "",
            "dist/",
            "../escape.txt",
            "/absolute.txt",
            "dist/*.txt",
            "dist\\bundle.txt",
        ] {
            let mut config = fixture_config();
            config
                .nodes
                .get_mut("core")
                .unwrap()
                .outputs
                .push(path.to_owned());
            let error = config.validate().unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("invalid output for impact node `core`"),
                "{path:?}: {error}"
            );
        }

        let mut config = fixture_config();
        for id in ["core", "web"] {
            config
                .nodes
                .get_mut(id)
                .unwrap()
                .outputs
                .push("dist/bundle.txt".to_owned());
        }
        let error = config.validate().unwrap_err();
        assert!(
            error
                .to_string()
                .contains("duplicate output `dist/bundle.txt`")
        );
    }

    #[test]
    fn verifier_rejects_missing_failed_skipped_cancelled_and_invalid_success() {
        let repo = repository();
        let plan = plan(repo.path(), "HEAD");
        let mut missing = passing_results(&plan);
        missing.results.clear();
        assert!(!verify(repo.path(), &plan, &missing).unwrap().passed);
        for status in [
            ResultStatus::Failed,
            ResultStatus::Cancelled,
            ResultStatus::Skipped,
        ] {
            let mut results = passing_results(&plan);
            results.results[0].status = status;
            assert!(!verify(repo.path(), &plan, &results).unwrap().passed);
        }
        for exit_code in [None, Some(1), Some(-1)] {
            let mut results = passing_results(&plan);
            results.results[0].exit_code = exit_code;
            assert!(!verify(repo.path(), &plan, &results).unwrap().passed);
        }
    }

    #[test]
    fn verifier_rejects_duplicate_unknown_stale_and_malformed_records() {
        let repo = repository();
        let plan = plan(repo.path(), "HEAD");
        let mut duplicate = passing_results(&plan);
        duplicate.results.push(NodeResult {
            id: "audit".to_owned(),
            status: ResultStatus::Passed,
            exit_code: Some(0),
        });
        assert!(verify(repo.path(), &plan, &duplicate).is_err());
        let mut unknown = passing_results(&plan);
        unknown.results[0].id = "native".to_owned();
        assert!(verify(repo.path(), &plan, &unknown).is_err());
        let mut stale = passing_results(&plan);
        stale.head = "old".to_owned();
        assert!(verify(repo.path(), &plan, &stale).is_err());
        let mut stale = passing_results(&plan);
        stale.plan_id = "old".to_owned();
        assert!(verify(repo.path(), &plan, &stale).is_err());
        assert!(serde_json::from_str::<ImpactResults>(r#"{"schema_version":1,"plan_id":"id","head":"sha","results":[{"id":"audit","status":"pending","exit_code":0}]}"#).is_err());
    }

    #[test]
    fn verifier_recomputes_structure_even_after_digest_is_rewritten() {
        let repo = repository();
        write(repo.path(), "web/view.ts", "changed\n");
        commit(repo.path());
        let original = plan(repo.path(), "HEAD~1");
        for mutation in 0..4 {
            let mut altered = original.clone();
            match mutation {
                0 => altered.selected.clear(),
                1 => altered.batches.reverse(),
                2 => altered.changed_paths.clear(),
                _ => altered.selected[0].command = "changed-command".to_owned(),
            }
            altered.plan_id = plan_identity(repo.path(), &altered).unwrap();
            assert!(verify(repo.path(), &altered, &passing_results(&altered)).is_err());
        }
    }

    #[test]
    fn verifier_rejects_new_head_and_uncommitted_policy() {
        let repo = repository();
        let original = plan(repo.path(), "HEAD");
        write(repo.path(), "docs/guide.md", "changed\n");
        commit(repo.path());
        assert!(verify(repo.path(), &original, &passing_results(&original)).is_err());
        let mut config = fixture_config();
        config.ignored_inputs.push("new-notes/".to_owned());
        write(
            repo.path(),
            "quality-impact.json",
            &serde_json::to_string(&config).unwrap(),
        );
        let local = plan(repo.path(), "HEAD");
        assert!(verify(repo.path(), &local, &passing_results(&local)).is_err());
    }

    #[test]
    fn verification_requires_clean_sources_but_allows_exact_untracked_artifacts() {
        let repo = repository();
        ensure_clean_source(repo.path(), &[]).unwrap();
        let plan_path = repo.path().join("plan.json");
        let results_path = repo.path().join("results.json");
        write(repo.path(), "plan.json", "{}");
        write(repo.path(), "results.json", "{}");
        assert!(ensure_clean_source(repo.path(), &[]).is_err());
        ensure_clean_source(repo.path(), &[&plan_path, &results_path]).unwrap();
        write(repo.path(), "web/new.ts", "untracked source\n");
        assert!(ensure_clean_source(repo.path(), &[&plan_path, &results_path]).is_err());
        fs::remove_file(repo.path().join("web/new.ts")).unwrap();
        write(repo.path(), "web/view.ts", "modified tracked source\n");
        assert!(ensure_clean_source(repo.path(), &[&plan_path, &results_path]).is_err());
        // Naming a tracked source as an artifact never exempts its modification.
        assert!(ensure_clean_source(repo.path(), &[&repo.path().join("web/view.ts")]).is_err());
    }

    #[test]
    fn verification_rejects_hidden_tracked_edits_without_mutating_index_flags() {
        for flag in ["--assume-unchanged", "--skip-worktree"] {
            let repo = repository();
            checked_git(repo.path(), &["update-index", flag, "web/view.ts"]);
            let before = checked_git(repo.path(), &["ls-files", "-v", "web/view.ts"]);
            write(repo.path(), "web/view.ts", "hidden modified source\n");
            assert!(
                git(repo.path(), &["diff", "--quiet", "HEAD"])
                    .unwrap()
                    .status
                    .success()
            );
            let error = ensure_clean_source(repo.path(), &[]).unwrap_err();
            assert!(error.to_string().contains("index flags"), "{error}");
            assert_eq!(
                checked_git(repo.path(), &["ls-files", "-v", "web/view.ts"]),
                before
            );
        }
    }

    #[test]
    fn verification_detects_dirty_submodules_even_when_git_config_ignores_them() {
        let repo = repository();
        let dependency = repository();
        checked_git(
            repo.path(),
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "--quiet",
                dependency.path().to_str().unwrap(),
                "dependency",
            ],
        );
        commit(repo.path());
        checked_git(repo.path(), &["config", "diff.ignoreSubmodules", "all"]);
        ensure_clean_source(repo.path(), &[]).unwrap();
        write(
            repo.path(),
            "dependency/web/view.ts",
            "modified dependency source\n",
        );
        assert!(ensure_clean_source(repo.path(), &[]).is_err());
        checked_git(
            &repo.path().join("dependency"),
            &["update-index", "--assume-unchanged", "web/view.ts"],
        );
        let error = ensure_clean_source(repo.path(), &[]).unwrap_err();
        assert!(error.to_string().contains("index flags"), "{error}");
        checked_git(
            &repo.path().join("dependency"),
            &["update-index", "--no-assume-unchanged", "web/view.ts"],
        );
        checked_git(
            &repo.path().join("dependency"),
            &["checkout", "--", "web/view.ts"],
        );
        write(
            repo.path(),
            "dependency/new-source.ts",
            "untracked dependency source\n",
        );
        assert!(ensure_clean_source(repo.path(), &[]).is_err());
    }

    #[test]
    fn impact_cli_is_separate_from_existing_ci_plan() {
        assert!(
            crate::cli::Cli::try_parse_from([
                "quality", "impact", "plan", "--base", "main", "--format", "json"
            ])
            .is_ok()
        );
        assert!(crate::cli::Cli::try_parse_from(["quality", "impact", "plan", "--full"]).is_ok());
        assert!(crate::cli::Cli::try_parse_from(["quality", "impact", "plan"]).is_err());
        assert!(crate::cli::Cli::try_parse_from(["quality", "ci", "plan"]).is_ok());
    }
}
