use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::Serialize;

use crate::cache::{CacheEntry, TaskCache};
use crate::capture::{OutputReader, Retain};
use crate::changes::ChangeSet;
use crate::cli::{AdapterSelection, Severity};
use crate::config::{Config, DiagnosticParser};
use crate::diagnostics::{Diagnostic, StreamCapture, ToolOutput, join_streams, parse_output};
use crate::process::AnalyzerProcess;
use crate::project::Project;
use crate::tools::{self, Invocation};

mod resources;
pub(crate) mod validation;

use resources::Allocation;
use validation::Validation;

/// The first bytes of one stream.
#[derive(Clone, Default)]
struct CapturedOutput {
    bytes: Vec<u8>,
    truncated: bool,
}

impl Retain for CapturedOutput {
    fn push(&mut self, bytes: &[u8], limit: usize) {
        let keep = bytes.len().min(limit.saturating_sub(self.bytes.len()));
        self.bytes.extend_from_slice(&bytes[..keep]);
        self.truncated |= keep < bytes.len();
    }

    fn mark_unfinished(&mut self) {
        self.truncated = true;
    }
}

type Reader = OutputReader<CapturedOutput>;
type OutputReaders = (Option<Reader>, Option<Reader>);

/// The version of reports whose contract did not change in Quality 5.
pub const REPORT_SCHEMA_VERSION: u8 = 1;
/// The version of reports whose contract Quality 5 changed to require `ok`: `check`, `format`,
/// `fix`, `doctor`, `repositories`, and `stack check`.
pub const OK_REPORT_SCHEMA_VERSION: u8 = 2;

/// The result ID of the built-in deployment policy. It is not an adapter, so
/// `--only` cannot select it; [`DEPLOY_AUDIT_COMMAND`] reruns it.
pub const DEPLOY_AUDIT_TOOL: &str = "deploy-audit";
/// The command that reruns the deployment policy.
pub const DEPLOY_AUDIT_COMMAND: &str = "quality deploy audit";

#[derive(Clone, Copy, Debug)]
pub enum Operation {
    Check,
    CheckFormat,
    Format,
    Fix,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Passed,
    Failed,
    Missing,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    Code,
    Environment,
    Toolchain,
}

#[derive(Clone, Debug, Serialize)]
pub struct ToolResult {
    pub tool: String,
    pub name: String,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_kind: Option<FailureKind>,
    pub duration_ms: u128,
    pub command: String,
    pub diagnostics: Vec<Diagnostic>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub output: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub output_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guidance: Option<String>,
    /// The pass was reused from the result cache instead of running the command.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cached: bool,
    #[serde(skip)]
    pub baseline_safe: bool,
    /// The tool already applied its own baseline and failure threshold.
    #[serde(skip)]
    pub owns_baseline: bool,
    #[serde(skip)]
    pub executed: bool,
}

/// A task that never started because a task it depends on did not pass.
#[derive(Clone, Debug, Serialize)]
pub struct SkippedTask {
    pub tool: String,
    pub name: String,
    pub reason: String,
}

#[derive(Clone, Copy, Debug)]
pub struct ExecutionSettings {
    pub jobs: usize,
    pub job_budget: Option<usize>,
    pub timeout_seconds: Option<u64>,
    pub max_output_bytes: usize,
    pub require_checks: bool,
    /// Reuse and record task results, and enable adapter caches.
    pub cache: bool,
}

impl Default for ExecutionSettings {
    fn default() -> Self {
        Self {
            job_budget: None,
            jobs: thread::available_parallelism().map_or(1, usize::from),
            timeout_seconds: None,
            max_output_bytes: 1024 * 1024,
            require_checks: false,
            cache: true,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct RunReport {
    pub schema_version: u8,
    pub results: Vec<ToolResult>,
    pub summary: RunSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validation: Option<Validation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<RunScope>,
    #[serde(default)]
    pub suppressed: usize,
    /// Tasks that did not start because a dependency did not pass.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedTask>,
    /// Tasks left out of a changed-file run because none of their declared
    /// inputs changed. Unlike `skipped`, these do not fail the run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unchanged: Vec<SkippedTask>,
    /// Wall-clock time of the whole run; per-result durations overlap when parallel.
    #[serde(default)]
    pub duration_ms: u128,
    #[serde(skip)]
    pub execution: RunExecution,
}

/// How a run executed, kept out of every serialized report.
#[derive(Clone, Debug, Default)]
pub struct RunExecution {
    pub settings: ExecutionSettings,
    // A focused rerun selects all invocations of an adapter together.
    prerequisites: BTreeMap<String, BTreeSet<String>>,
}

impl RunExecution {
    pub fn rerun_adapters<'a>(&'a self, adapter: &'a str) -> Vec<&'a str> {
        let mut pending = vec![adapter];
        let mut adapters = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if adapters.insert(id)
                && let Some(required) = self.prerequisites.get(id)
            {
                pending.extend(required.iter().map(String::as_str));
            }
        }
        adapters.into_iter().collect()
    }
}

/// The adapter ID that `--only` and `--exclude` select for an invocation.
pub(crate) fn adapter_id(invocation: &str) -> &str {
    invocation.split('@').next().unwrap_or(invocation)
}

// Only include edges the runner actually scheduled. An explicitly
// excluded prerequisite stays excluded in the suggested command.
fn prerequisite_graph(invocations: &[Invocation]) -> BTreeMap<String, BTreeSet<String>> {
    let present: BTreeSet<&str> = invocations.iter().map(|item| item.id.as_str()).collect();
    let mut graph = BTreeMap::<String, BTreeSet<String>>::new();
    for item in invocations {
        for dependency in &item.depends_on {
            if present.contains(dependency.as_str()) {
                graph
                    .entry(adapter_id(&item.id).to_owned())
                    .or_default()
                    .insert(adapter_id(dependency).to_owned());
            }
        }
    }
    graph
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct RunSummary {
    pub tools: usize,
    pub passed: usize,
    pub failed: usize,
    pub missing: usize,
    pub diagnostics: usize,
    pub errors: usize,
    pub warnings: usize,
    pub info: usize,
    pub files: Vec<String>,
    pub rules: BTreeMap<String, usize>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RunScope {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(skip)]
    pub rerun_base: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub only: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
}

impl RunReport {
    pub fn new(
        results: Vec<ToolResult>,
        scope: Option<RunScope>,
        execution: ExecutionSettings,
    ) -> Self {
        let mut report = Self {
            schema_version: OK_REPORT_SCHEMA_VERSION,
            results,
            summary: RunSummary::default(),
            validation: None,
            scope,
            suppressed: 0,
            skipped: Vec::new(),
            unchanged: Vec::new(),
            duration_ms: 0,
            execution: RunExecution {
                settings: execution,
                prerequisites: BTreeMap::new(),
            },
        };
        report.refresh_summary();
        report
    }

    pub fn refresh_summary(&mut self) {
        let mut files = BTreeSet::new();
        let mut rules = BTreeMap::new();
        let diagnostics = self
            .results
            .iter()
            .flat_map(|result| &result.diagnostics)
            .collect::<Vec<_>>();
        for diagnostic in &diagnostics {
            if let Some(path) = &diagnostic.path {
                files.insert(path.clone());
            }
            if let Some(rule) = &diagnostic.rule {
                *rules.entry(rule.clone()).or_insert(0) += 1;
            }
        }
        self.summary = RunSummary {
            tools: self.results.len(),
            passed: self
                .results
                .iter()
                .filter(|result| matches!(result.status, Status::Passed))
                .count(),
            failed: self
                .results
                .iter()
                .filter(|result| matches!(result.status, Status::Failed))
                .count(),
            missing: self
                .results
                .iter()
                .filter(|result| matches!(result.status, Status::Missing))
                .count(),
            diagnostics: diagnostics.len(),
            errors: diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.severity.eq_ignore_ascii_case("error"))
                .count(),
            warnings: diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.severity.eq_ignore_ascii_case("warning"))
                .count(),
            info: diagnostics
                .iter()
                .filter(|diagnostic| {
                    !diagnostic.severity.eq_ignore_ascii_case("error")
                        && !diagnostic.severity.eq_ignore_ascii_case("warning")
                })
                .count(),
            files: files.into_iter().collect(),
            rules,
        };
    }

    pub fn enforce_strict(&mut self) {
        for result in &mut self.results {
            enforce_strict_result(result);
        }
        self.refresh_summary();
        eprintln!(
            "Strict check: {} errors, {} warnings, {} hints or info, {} missing, {} skipped, {} unchanged, {} baselined",
            self.summary.errors,
            self.summary.warnings,
            self.summary.info,
            self.summary.missing,
            self.skipped.len(),
            self.unchanged.len(),
            self.suppressed
        );
    }

    pub fn failed(&self) -> bool {
        !self.skipped.is_empty()
            || self.results.iter().any(|result| {
                matches!(result.status, Status::Failed)
                    || (matches!(result.status, Status::Missing) && result.guidance.is_some())
            })
    }

    /// A run with skipped tasks never passes: a gate that did not run cannot vouch for anything.
    pub fn failed_at(&self, level: Severity) -> bool {
        !self.skipped.is_empty()
            || self
                .results
                .iter()
                .any(|result| Self::result_failed_at(result, level))
    }

    /// A run of the built-in deployment policy that found problems: one failed
    /// `deploy-audit` result with one general error per finding. The policy always
    /// executes, its findings are about the repository, and no baseline hides them.
    pub fn deployment_failure(findings: Vec<String>, settings: ExecutionSettings) -> Self {
        let diagnostics = findings
            .into_iter()
            .map(|message| Diagnostic {
                tool: DEPLOY_AUDIT_TOOL.to_owned(),
                path: None,
                line: None,
                column: None,
                severity: "error".to_owned(),
                message,
                rule: Some("deployment-policy".to_owned()),
            })
            .collect();
        let result = ToolResult {
            tool: DEPLOY_AUDIT_TOOL.to_owned(),
            name: "Deployment policy".to_owned(),
            status: Status::Failed,
            failure_kind: Some(FailureKind::Code),
            duration_ms: 0,
            command: DEPLOY_AUDIT_COMMAND.to_owned(),
            diagnostics,
            output: String::new(),
            output_truncated: false,
            guidance: None,
            cached: false,
            baseline_safe: false,
            owns_baseline: false,
            executed: true,
        };
        Self::new(vec![result], None, settings)
    }

    pub fn cached(&self) -> usize {
        self.results.iter().filter(|result| result.cached).count()
    }

    pub fn result_failed_at(result: &ToolResult, level: Severity) -> bool {
        (matches!(result.status, Status::Missing) && result.guidance.is_some())
            || (matches!(result.status, Status::Failed)
                && (result.owns_baseline
                    || !result.baseline_safe
                    || result.diagnostics.is_empty()
                    || result
                        .diagnostics
                        .iter()
                        .any(|diagnostic| level.includes(&diagnostic.severity))))
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct DoctorEntry {
    pub tool: String,
    pub name: String,
    pub detected: bool,
    pub enabled: bool,
    pub check_enabled: bool,
    pub format_or_fix_available: bool,
    pub available: bool,
    pub required: bool,
    pub command: String,
    pub working_directory: String,
    pub guidance: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DoctorReport {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub environment: Vec<String>,
    pub schema_version: u8,
    pub root: String,
    pub config: String,
    pub tools: Vec<DoctorEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<crate::presets::PresetDoctorStatus>,
    /// Pawl manages the JavaScript engines here, so Quality leaves them to it.
    #[serde(skip)]
    pub pawl: bool,
    /// Hooks that quality.yml configures but Git would not run. They do not block
    /// the report: CI never installs hooks.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inactive_hooks: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub config_improvements: Vec<String>,
    /// Deployment policy findings. Unlike hooks, they block the report.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deployment_findings: Vec<String>,
}

impl DoctorReport {
    /// What to say about hooks that quality.yml configures and Git would not run.
    pub fn hooks_notice(&self) -> Option<String> {
        if self.inactive_hooks.is_empty() {
            return None;
        }
        Some(format!(
            "Git hooks are not installed: {}. Run `quality hooks install`.",
            self.inactive_hooks.join(", ")
        ))
    }

    /// A tool that Quality leaves to Pawl, which runs it with its own baseline.
    pub fn left_to_pawl(&self, entry: &DoctorEntry) -> bool {
        self.pawl
            && !entry.enabled
            && matches!(
                entry.tool.as_str(),
                "biome" | "oxlint" | "eslint" | "prettier"
            )
    }
}

impl DoctorReport {
    pub fn has_errors(&self) -> bool {
        self.missing_required() > 0 || !self.deployment_findings.is_empty()
    }

    /// Enabled, required tools that are unavailable.
    pub fn missing_required(&self) -> usize {
        self.tools
            .iter()
            .filter(|entry| entry.check_enabled && entry.required && !entry.available)
            .count()
    }
}

pub fn doctor(project: &Project, config: &Config) -> DoctorReport {
    let mut entries: Vec<_> = tools::catalog()
        .into_iter()
        .flat_map(|tool| {
            let tool_config = config.tool(tool.id);
            let detected = tool.detect(project);
            let enabled = tool_config.enabled.unwrap_or(detected);
            let check_enabled = enabled && tool_config.check != Some(false);
            let format_or_fix_available = enabled && tool.supports_format_or_fix();
            let required = tool_config
                .required
                .unwrap_or_else(|| tool.default_required(project));
            let invocations = tool.invocations(project, &tool_config, Operation::Check, None);
            if invocations.is_empty() {
                return vec![DoctorEntry {
                    tool: tool.id.to_owned(),
                    name: tool.name.to_owned(),
                    detected,
                    enabled,
                    check_enabled,
                    format_or_fix_available,
                    available: !check_enabled,
                    required,
                    command: tool.executable.to_owned(),
                    working_directory: project.root.display().to_string(),
                    guidance: None,
                }];
            }
            invocations
                .into_iter()
                .map(|invocation| {
                    let command_ready = command_available(
                            &invocation.working_directory,
                            Some(&invocation.command),
                        );
                    let runtime_ready = invocation.id.split('@').next() != Some("android-lint")
                        || java_runtime_available(&invocation.working_directory);
                    let available = !check_enabled || (command_ready && runtime_ready);
                    DoctorEntry {
                        tool: invocation.id,
                        name: invocation.name,
                        detected,
                        enabled,
                        check_enabled,
                        format_or_fix_available,
                        available,
                        required,
                        command: invocation.command.display().to_string(),
                        working_directory: invocation.working_directory.display().to_string(),
                        guidance: (check_enabled && !available).then(|| {
                            if command_ready && !runtime_ready {
                                "Install a Java runtime supported by the Android project and ensure `java -version` succeeds.".to_owned()
                            } else {
                                tool.install_hint.to_owned()
                            }
                        }),
                    }
                })
                .collect()
        })
        .collect();
    entries.extend(config.tasks.iter().map(|(id, tool_config)| {
        let detected = tools::task_detects(project, tool_config);
        let enabled = tool_config.enabled && detected;
        let required = tool_config.required;
        let invocation = tools::task_invocation(id, tool_config, project, Operation::Check, None);
        let command = invocation
            .as_ref()
            .map(|value| value.command.display().to_string())
            .unwrap_or_else(|| tool_config.command.display().to_string());
        let available = !enabled
            || command_available(
                invocation
                    .as_ref()
                    .map(|value| value.working_directory.as_path())
                    .unwrap_or(&project.root),
                invocation.as_ref().map(|value| &value.command),
            );
        DoctorEntry {
            tool: id.clone(),
            name: tool_config.name.clone().unwrap_or_else(|| id.clone()),
            detected,
            enabled,
            check_enabled: enabled,
            format_or_fix_available: enabled && tool_config.supports_format_or_fix(),
            available,
            required,
            command,
            working_directory: invocation
                .as_ref()
                .map(|value| value.working_directory.display().to_string())
                .unwrap_or_else(|| project.root.display().to_string()),
            guidance: (enabled && !available).then(|| {
                tool_config.install_hint.clone().unwrap_or_else(|| {
                    format!("Install or configure the `{id}` command declared in quality.yml.")
                })
            }),
        }
    }));
    DoctorReport {
        schema_version: OK_REPORT_SCHEMA_VERSION,
        root: project.root.display().to_string(),
        config: if project.root.join("quality.yml").exists() {
            "quality.yml".to_owned()
        } else {
            "automatic defaults (run `quality init` to make them explicit)".to_owned()
        },
        environment: crate::environment::inspect(project, config),
        config_improvements: crate::ecosystem_presets::doctor_hints(config)
            .into_iter()
            .chain(crate::workflow::recommendations(project, config))
            .chain(crate::repositories::workflow_improvements(
                &project.root,
                config,
            ))
            .collect(),
        tools: entries,
        preset: crate::presets::doctor_status(project),
        pawl: crate::tools::detects_pawl(project),
        // CI runs the gates itself and never installs hooks.
        inactive_hooks: if std::env::var_os("CI").is_some_and(|value| value == "true") {
            Vec::new()
        } else {
            crate::hooks::inactive(&project.root, config).unwrap_or_default()
        },
        deployment_findings: Vec::new(),
    }
}

fn enforce_strict_result(result: &mut ToolResult) {
    enforce_complete_result(result);
    enforce_fail_level(result, Severity::Info);
}

/// `--strict` also fails a missing analyzer and a pass whose output was cut short.
/// Neither can be settled by a baseline, so this applies before or after one.
fn enforce_complete_result(result: &mut ToolResult) {
    if matches!(result.status, Status::Missing) {
        result
            .guidance
            .get_or_insert_with(|| "Install this analyzer for a strict check.".to_owned());
    } else if matches!(result.status, Status::Passed) && result.output_truncated {
        result.status = Status::Failed;
        result.failure_kind = Some(FailureKind::Toolchain);
        result.baseline_safe = false;
    }
}

/// Fails a pass that reported diagnostics at or above `level`, whatever its exit
/// status. The findings stay baseline-safe, so a baseline can still suppress them.
/// Returns whether the result was promoted.
fn enforce_fail_level(result: &mut ToolResult, level: Severity) -> bool {
    let promote = matches!(result.status, Status::Passed)
        && result
            .diagnostics
            .iter()
            .any(|diagnostic| level.includes(&diagnostic.severity));
    if promote {
        result.status = Status::Failed;
        result.failure_kind = Some(FailureKind::Code);
    }
    promote
}

/// How a failure affects the rest of a run.
#[derive(Clone, Copy)]
pub struct FailurePolicy<'a> {
    /// Stop starting tasks after a failure at this level (`--fail-fast`).
    pub stop_at: Option<Severity>,
    /// Fail a task, and hold back its dependents, when it reports diagnostics at
    /// or above this level, even after a successful exit. `None` keeps the exit
    /// status as the only verdict, as fixes and formatting need.
    pub fail_level: Option<Severity>,
    /// Fail missing analyzers and truncated passes before scheduling dependents (`--strict`).
    pub strict_results: bool,
    /// Failures that still count as passed for the tasks that depend on them.
    pub settles: &'a dyn Fn(&ToolResult) -> bool,
}

impl FailurePolicy<'static> {
    /// Only a pass lets dependents run.
    pub fn strict(stop_at: Option<Severity>) -> Self {
        Self {
            stop_at,
            fail_level: None,
            strict_results: false,
            settles: &passes_only,
        }
    }
}

fn passes_only(_: &ToolResult) -> bool {
    false
}

pub fn execute(
    project: &Project,
    config: &Config,
    operation: Operation,
    failures: FailurePolicy<'_>,
    changes: Option<&ChangeSet>,
    selection: &AdapterSelection,
    settings: ExecutionSettings,
) -> Result<RunReport> {
    if settings.require_checks
        && collect_invocations(project, config, operation, None, selection, None).is_empty()
    {
        anyhow::bail!(
            "no configured adapters can run this operation; configure a check or remove `--require-checks`"
        );
    }
    let started = Instant::now();
    let cache_directory = (settings.cache && config.cache.enabled)
        .then(|| crate::cache::resolve_directory(&project.root, &config.cache));
    let mut invocations = collect_invocations(
        project,
        config,
        operation,
        changes,
        selection,
        cache_directory.as_deref(),
    );
    if changes.is_some() {
        let complete = collect_invocations(
            project,
            config,
            operation,
            None,
            selection,
            cache_directory.as_deref(),
        );
        include_related(&mut invocations, complete);
    }
    let scope = (changes.is_some() || !selection.is_empty()).then(|| RunScope {
        mode: changes.map(|_| "changed"),
        base: changes.map(|changes| changes.base.clone()),
        rerun_base: changes.map(|changes| changes.resolved_base.clone()),
        files: changes.map(|changes| changes.files.len()),
        only: selection.only.clone(),
        exclude: selection.exclude.clone(),
    });
    let unchanged: Vec<SkippedTask> = if changes.is_some() && matches!(operation, Operation::Check)
    {
        config
            .tasks
            .iter()
            .filter(|(id, task)| {
                !task.inputs.is_empty()
                    && tools::task_active(project, task)
                    && selection.includes(id)
                    && !invocations.iter().any(|invocation| &invocation.id == *id)
            })
            .map(|(id, task)| SkippedTask {
                tool: id.clone(),
                name: task.name.clone().unwrap_or_else(|| id.clone()),
                reason: "none of its declared inputs changed".to_owned(),
            })
            .collect()
    } else {
        Vec::new()
    };
    // Adapter caches are written during fixes too, so the directory must ignore
    // itself before any tool creates files in it.
    if let Some(directory) = &cache_directory
        && invocations.iter().any(uses_cache_directory)
        && let Err(error) = crate::cache::prepare_directory(directory)
    {
        crate::progress::note(&format!(
            "Warning: could not prepare the quality cache: {error:#}"
        ));
    }
    let cache = cache_directory
        .filter(|_| matches!(operation, Operation::Check))
        .map(|directory| TaskCache::new(&project.root, directory));
    let prerequisites = prerequisite_graph(&invocations);
    crate::perf::phase("prepare_tasks", started.elapsed());
    let execution = run_invocations(&project.root, invocations, failures, settings, cache);
    let mut report = RunReport::new(execution.results, scope, settings);
    report.execution.prerequisites = prerequisites;
    report.skipped = execution.skipped;
    report.unchanged = unchanged;
    report.duration_ms = started.elapsed().as_millis();
    Ok(report)
}

fn uses_cache_directory(invocation: &Invocation) -> bool {
    invocation.cache.is_some() || invocation.args.iter().any(|arg| arg == "--cache-location")
}

/// Completes a changed-file selection the same way for runs and previews:
/// dependents first, then the prerequisites of everything selected.
fn include_related(selected: &mut Vec<Invocation>, complete: Vec<Invocation>) {
    include_dependents(selected, &complete);
    include_prerequisites(selected, complete);
}

/// A changed-file run also runs every task downstream of a selected one. A
/// dependent's result is built on its dependency's, as its cache key is, so a
/// rebuilt `build` runs the `e2e` that needs it even when no e2e input changed.
fn include_dependents(selected: &mut Vec<Invocation>, complete: &[Invocation]) {
    loop {
        let present: BTreeSet<&str> = selected.iter().map(|item| item.id.as_str()).collect();
        let additions: Vec<Invocation> = complete
            .iter()
            .filter(|invocation| {
                !present.contains(invocation.id.as_str())
                    && invocation
                        .depends_on
                        .iter()
                        .any(|dependency| present.contains(dependency.as_str()))
            })
            .cloned()
            .collect();
        if additions.is_empty() {
            break;
        }
        selected.extend(additions);
    }
}

/// A changed-file run keeps the tasks that selected tasks depend on, so a
/// build still precedes the test that needs it.
fn include_prerequisites(selected: &mut Vec<Invocation>, complete: Vec<Invocation>) {
    loop {
        let present: BTreeSet<String> = selected.iter().map(|item| item.id.clone()).collect();
        let wanted: BTreeSet<String> = selected
            .iter()
            .flat_map(|invocation| invocation.depends_on.iter().cloned())
            .filter(|id| !present.contains(id))
            .collect();
        let additions: Vec<_> = complete
            .iter()
            .filter(|invocation| wanted.contains(&invocation.id))
            .cloned()
            .collect();
        if additions.is_empty() {
            break;
        }
        selected.extend(additions);
    }
}

pub(crate) struct Execution {
    pub results: Vec<ToolResult>,
    pub skipped: Vec<SkippedTask>,
}

/// Runs invocations through the worker pool in dependency order. A task
/// starts only after every dependency in this run passed, or failed in a way
/// `failures.settles` accepts, such as findings a baseline applied after the
/// run will suppress; otherwise it is skipped. Cached passes are reused
/// without starting a process.
pub(crate) fn run_invocations(
    root: &std::path::Path,
    invocations: Vec<Invocation>,
    failures: FailurePolicy<'_>,
    settings: ExecutionSettings,
    cache: Option<TaskCache>,
) -> Execution {
    let mut settings = settings;
    // Worker limits reach each process when it starts, not the declared environment,
    // so a budget or the load of the machine never changes a cache key.
    let allocation = resources::allocate(
        resources::Environment::current(),
        settings.jobs,
        settings.job_budget,
        invocations.len(),
    );
    settings.jobs = allocation.jobs;
    let allocation = Arc::new(allocation);
    let FailurePolicy {
        stop_at,
        fail_level,
        strict_results,
        settles,
    } = failures;
    let present: BTreeSet<String> = invocations.iter().map(|item| item.id.clone()).collect();
    crate::perf::plan(&invocations, &present);
    let mut hits = cache
        .as_ref()
        .map(|cache| plan_cache(root, cache, &invocations))
        .unwrap_or_default();
    let execution_start = Instant::now();
    let cache = cache.map(Arc::new);
    crate::progress::plan(
        invocations
            .iter()
            .map(|invocation| (invocation.id.as_str(), invocation.name.as_str())),
    );
    let mut waiting = invocations;
    let mut passed = BTreeSet::new();
    let mut passed_keys = BTreeMap::new();
    let mut blocked = BTreeSet::new();
    let mut results = Vec::new();
    let mut skipped = Vec::new();

    let worker_limit = waiting.len().min(settings.jobs.max(1));
    let mut workers = 0;
    let (job_sender, job_receiver) = mpsc::channel::<(Invocation, Option<Vec<String>>)>();
    let job_receiver = Arc::new(Mutex::new(job_receiver));
    let (result_sender, result_receiver) = mpsc::channel();
    for _ in 0..worker_limit {
        let job_receiver = Arc::clone(&job_receiver);
        let result_sender = result_sender.clone();
        let root = root.to_path_buf();
        let cache = cache.clone();
        let allocation = Arc::clone(&allocation);
        let worker = thread::Builder::new().spawn(move || {
            loop {
                let job = job_receiver.lock().ok().and_then(|jobs| jobs.recv().ok());
                let Some((invocation, dependency_keys)) = job else {
                    break;
                };
                let result = match (cache.as_deref(), dependency_keys) {
                    (Some(cache), Some(keys)) => {
                        run_for_cache(&root, invocation, settings, &allocation, cache, &keys)
                    }
                    _ => (run_one(&root, invocation, settings, &allocation), None),
                };
                if result_sender.send(result).is_err() {
                    break;
                }
            }
        });
        match worker {
            Ok(_) => workers += 1,
            Err(error) => {
                crate::progress::note(&format!(
                    "Warning: could not start an analyzer worker: {error}"
                ));
                break;
            }
        }
    }
    drop(job_receiver);
    drop(result_sender);

    let mut running = 0_usize;
    let mut stopped = false;
    loop {
        // Settle everything that no longer needs a process, then start what is ready.
        let mut progressed = true;
        while progressed && !stopped {
            progressed = false;
            let mut index = 0;
            while index < waiting.len() {
                let dependencies: Vec<&String> = waiting[index]
                    .depends_on
                    .iter()
                    .filter(|dependency| present.contains(*dependency))
                    .collect();
                let blocker = dependencies
                    .iter()
                    .find(|id| blocked.contains(**id))
                    .map(|id| (*id).clone());
                if let Some(dependency) = blocker {
                    let invocation = waiting.remove(index);
                    blocked.insert(invocation.id.clone());
                    crate::progress::skipped(&invocation.id);
                    skipped.push(SkippedTask {
                        reason: format!("dependency `{dependency}` did not pass"),
                        tool: invocation.id,
                        name: invocation.name,
                    });
                    progressed = true;
                } else if !dependencies.iter().all(|id| passed.contains(*id)) {
                    index += 1;
                } else if let Some((key, entry)) = hits.remove(&waiting[index].id) {
                    let invocation = waiting.remove(index);
                    passed.insert(invocation.id.clone());
                    passed_keys.insert(invocation.id.clone(), key);
                    crate::perf::finish(&invocation.id);
                    crate::progress::finished(&invocation.id, true, 0, true);
                    results.push(cached_result(invocation, &entry));
                    progressed = true;
                } else {
                    // A ready task may spend several scheduling passes waiting for a worker.
                    crate::perf::ready(&waiting[index].id);
                    if running >= workers {
                        index += 1;
                        continue;
                    }
                    let invocation = waiting.remove(index);
                    let dependency_keys = invocation.cache.as_ref().and_then(|_| {
                        invocation
                            .depends_on
                            .iter()
                            .map(|id| passed_keys.get(id).cloned())
                            .collect()
                    });
                    crate::perf::start(&invocation.id);
                    crate::progress::started(&invocation.id);
                    match job_sender.send((invocation, dependency_keys)) {
                        Ok(()) => running += 1,
                        Err(error) => {
                            let (invocation, _) = error.0;
                            crate::progress::skipped(&invocation.id);
                            blocked.insert(invocation.id.clone());
                            skipped.push(SkippedTask {
                                tool: invocation.id,
                                name: invocation.name,
                                reason: "no analyzer worker available".to_owned(),
                            });
                        }
                    }
                    progressed = true;
                }
            }
        }
        if running == 0 {
            break;
        }
        let Ok((mut result, key)) = result_receiver.recv() else {
            break;
        };
        running -= 1;
        crate::perf::finish(&result.tool);
        let settled = settle(&mut result, fail_level, strict_results, settles);
        if matches!(result.status, Status::Missing) {
            crate::progress::skipped(&result.tool);
        } else {
            crate::progress::finished(
                &result.tool,
                matches!(result.status, Status::Passed),
                result.duration_ms,
                false,
            );
        }
        if matches!(result.status, Status::Passed) {
            passed.insert(result.tool.clone());
            if let Some(key) = key {
                passed_keys.insert(result.tool.clone(), key);
            }
        } else if matches!(result.status, Status::Missing) && result.guidance.is_none() {
            // An optional tool that is not installed is left out, like a
            // dependency outside this run: its dependents still run, but
            // without its key their results are not cached.
            passed.insert(result.tool.clone());
        } else if settled {
            // Without a key, its dependents' results are not cached.
            passed.insert(result.tool.clone());
        } else {
            blocked.insert(result.tool.clone());
        }
        let failed =
            !settled && stop_at.is_some_and(|level| RunReport::result_failed_at(&result, level));
        results.push(result);
        if failed {
            stopped = true;
        }
    }
    drop(job_sender);
    let reason = if stopped {
        "fail-fast stopped scheduling after a failure"
    } else if workers == 0 {
        "no analyzer worker available"
    } else {
        "its dependencies never completed"
    };
    skipped.extend(waiting.into_iter().map(|invocation| SkippedTask {
        reason: reason.to_owned(),
        tool: invocation.id,
        name: invocation.name,
    }));
    results.sort_by(|left, right| left.tool.cmp(&right.tool));
    skipped.sort_by(|left, right| left.tool.cmp(&right.tool));
    crate::perf::phase("workers", execution_start.elapsed());
    Execution { results, skipped }
}

/// Applies the failure policy to a finished result and returns whether its
/// failure is settled: it still lets dependents run because the baseline,
/// applied after the run, passes it.
///
/// A pass promoted only for its diagnostics fails for nothing else, so it
/// settles when the baseline covers every diagnostic at or above the fail
/// level. Those that stay below it do not fail the run after the baseline.
fn settle(
    result: &mut ToolResult,
    fail_level: Option<Severity>,
    strict_results: bool,
    settles: &dyn Fn(&ToolResult) -> bool,
) -> bool {
    if strict_results {
        enforce_complete_result(result);
    }
    let promoted = match fail_level {
        Some(level) if enforce_fail_level(result, level) => Some(level),
        _ => None,
    };
    if !matches!(result.status, Status::Failed) {
        return false;
    }
    match promoted {
        Some(level) => {
            let mut failing = result.clone();
            failing
                .diagnostics
                .retain(|diagnostic| level.includes(&diagnostic.severity));
            settles(&failing)
        }
        None => settles(result),
    }
}

/// Decides, before anything runs, which invocations are served from cache.
/// A key includes the keys of the invocation's dependencies, so a task is
/// cacheable only when everything it depends on is. Reuse requires a hit for
/// every linked task: a dependent can need freshly generated artifacts, and a
/// prerequisite that runs can change the inputs a dependent will actually see.
fn plan_cache(
    root: &std::path::Path,
    cache: &TaskCache,
    invocations: &[Invocation],
) -> BTreeMap<String, (String, CacheEntry)> {
    let keys = cache.planning_keys(invocations);
    let lookup = Instant::now();
    let mut hits: BTreeMap<String, (String, CacheEntry)> = keys
        .into_iter()
        .filter_map(|(id, key)| {
            let key = match key {
                Ok(key) => key,
                Err(error) => {
                    crate::progress::note(&format!(
                        "Note: `{id}` is not cached this run: {error:#}"
                    ));
                    return None;
                }
            };
            let entry = cache.lookup(&key, &id)?;
            Some((id, (key, entry)))
        })
        .collect();
    for invocation in invocations {
        if invocation
            .requires_files
            .iter()
            .chain(&invocation.outputs)
            .any(|file| !root.join(file).is_file())
        {
            hits.remove(&invocation.id);
        }
    }
    loop {
        let mut demoted = BTreeSet::new();
        for invocation in invocations {
            for dependency in &invocation.depends_on {
                match (
                    hits.contains_key(&invocation.id),
                    hits.contains_key(dependency),
                ) {
                    (true, false) => {
                        demoted.insert(&invocation.id);
                    }
                    (false, true) => {
                        demoted.insert(dependency);
                    }
                    _ => {}
                }
            }
        }
        if demoted.is_empty() {
            break;
        }
        for id in demoted {
            hits.remove(id);
        }
    }
    crate::perf::phase("cache_lookup", lookup.elapsed());
    hits
}

/// Records only clean passes whose declared inputs stayed stable during execution.
fn run_for_cache(
    root: &std::path::Path,
    invocation: Invocation,
    settings: ExecutionSettings,
    allocation: &Allocation,
    cache: &TaskCache,
    dependency_keys: &[String],
) -> (ToolResult, Option<String>) {
    let key = cache.key(&invocation, dependency_keys).ok();
    let result = run_one(root, invocation.clone(), settings, allocation);
    if !matches!(result.status, Status::Passed)
        || !result.diagnostics.is_empty()
        || result.output_truncated
    {
        return (result, None);
    }
    let Some(key) = key.filter(|before| {
        cache
            .key(&invocation, dependency_keys)
            .is_ok_and(|after| after == *before)
    }) else {
        return (result, None);
    };
    if let Err(error) = cache.store(&key, &result.tool, &result.command, result.duration_ms) {
        crate::progress::note(&format!(
            "Warning: could not record the cached result for `{}`: {error:#}",
            result.tool
        ));
    }
    (result, Some(key))
}

fn cached_result(invocation: Invocation, entry: &CacheEntry) -> ToolResult {
    ToolResult {
        command: format_command(&invocation),
        tool: invocation.id,
        name: invocation.name,
        status: Status::Passed,
        failure_kind: None,
        duration_ms: 0,
        diagnostics: Vec::new(),
        output: format!(
            "[quality: reused a cached pass that originally took {} ms]\n",
            entry.duration_ms
        ),
        output_truncated: false,
        guidance: None,
        cached: true,
        owns_baseline: invocation.parser == DiagnosticParser::PawlJson,
        baseline_safe: true,
        // Nothing ran: the pass is replayed from the cache.
        executed: false,
    }
}

/// The checks that a run would start, and every check it could start without a
/// change filter or selection.
struct CheckSelection {
    candidates: Vec<Invocation>,
    selected: Vec<Invocation>,
}

fn select_checks(
    project: &Project,
    config: &Config,
    changes: Option<&ChangeSet>,
    selection: &AdapterSelection,
    require_checks: bool,
    cache_directory: Option<&std::path::Path>,
) -> Result<CheckSelection> {
    let candidates = collect_invocations(
        project,
        config,
        Operation::Check,
        None,
        &AdapterSelection::default(),
        cache_directory,
    );
    if require_checks
        && !candidates.iter().any(|invocation| {
            selection.includes(invocation.id.split('@').next().unwrap_or(&invocation.id))
        })
    {
        anyhow::bail!(
            "no configured adapters can run this operation; configure a check or remove `--require-checks`"
        );
    }
    let mut selected = collect_invocations(
        project,
        config,
        Operation::Check,
        changes,
        selection,
        cache_directory,
    );
    if changes.is_some() {
        let complete = collect_invocations(
            project,
            config,
            Operation::Check,
            None,
            selection,
            cache_directory,
        );
        include_related(&mut selected, complete);
    }
    Ok(CheckSelection {
        candidates,
        selected,
    })
}

/// A planned check in `quality check --dry-run --format json`.
#[derive(Serialize)]
struct PlannedCheck<'a> {
    id: &'a str,
    name: &'a str,
    command: String,
    args: &'a [String],
    working_directory: String,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    depends_on: &'a [String],
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    requires_files: &'a [String],
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    outputs: &'a [String],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    missing_files: Vec<&'a String>,
    required: bool,
}

/// What `quality check --dry-run --format json` prints.
#[derive(Serialize)]
struct CheckPlanReport<'a> {
    ok: bool,
    schema_version: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    base: Option<&'a str>,
    /// Selected check IDs, in run order.
    selected: Vec<&'a str>,
    /// Checks that could run but this selection or change set leaves out.
    skipped: Vec<&'a str>,
    checks: Vec<PlannedCheck<'a>>,
}

/// Prints the plan as JSON, or writes `any`, `checks`, and one true or false per check
/// to GITHUB_OUTPUT, so a workflow can prepare only what the selected checks need.
pub fn write_check_plan(
    project: &Project,
    config: &Config,
    changes: Option<&ChangeSet>,
    selection: &AdapterSelection,
    require_checks: bool,
    use_cache: bool,
    github_output: bool,
) -> Result<()> {
    let cache_directory = (use_cache && config.cache.enabled)
        .then(|| crate::cache::resolve_directory(&project.root, &config.cache));
    let CheckSelection {
        candidates,
        selected,
    } = select_checks(
        project,
        config,
        changes,
        selection,
        require_checks,
        cache_directory.as_deref(),
    )?;
    let relative = |path: &std::path::Path| {
        let relative = path.strip_prefix(&project.root).unwrap_or(path);
        if relative.as_os_str().is_empty() {
            ".".to_owned()
        } else {
            relative.display().to_string()
        }
    };
    let report = CheckPlanReport {
        ok: true,
        schema_version: REPORT_SCHEMA_VERSION,
        base: changes.map(|changes| changes.base.as_str()),
        selected: selected.iter().map(|check| check.id.as_str()).collect(),
        skipped: candidates
            .iter()
            .filter(|candidate| !selected.iter().any(|check| check.id == candidate.id))
            .map(|candidate| candidate.id.as_str())
            .collect(),
        checks: selected
            .iter()
            .map(|check| PlannedCheck {
                id: &check.id,
                name: &check.name,
                command: check.command.display().to_string(),
                args: &check.args,
                working_directory: relative(&check.working_directory),
                depends_on: &check.depends_on,
                requires_files: &check.requires_files,
                outputs: &check.outputs,
                missing_files: check
                    .requires_files
                    .iter()
                    .filter(|f| !project.root.join(f).is_file())
                    .collect(),
                required: check.required,
            })
            .collect(),
    };
    if !github_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    let mut ids: Vec<&str> = report
        .selected
        .iter()
        .chain(&report.skipped)
        .copied()
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ensure_distinct_outputs("check", &ids, &["any", "checks"], "rename the task or tool")?;
    let path = std::env::var_os("GITHUB_OUTPUT")
        .filter(|path| !path.is_empty())
        .context("--github-output needs GITHUB_OUTPUT, which GitHub Actions sets")?;
    let mut text = format!(
        "any={}\nchecks={}\n",
        !report.selected.is_empty(),
        serde_json::to_string(&report.selected)?
    );
    for id in ids {
        text.push_str(&format!("{id}={}\n", report.selected.contains(&id)));
    }
    use std::io::Write as _;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .context("could not write GITHUB_OUTPUT")
}

/// Fails when an ID would write the same GitHub output as a summary key, such as
/// `any`. GitHub reads output names without regard to case, and the later line wins,
/// so the summary would silently take the ID's value.
pub(crate) fn ensure_distinct_outputs(
    kind: &str,
    ids: &[&str],
    reserved: &[&str],
    remedy: &str,
) -> Result<()> {
    if let Some((id, name)) = ids.iter().find_map(|id| {
        reserved
            .iter()
            .find(|name| id.eq_ignore_ascii_case(name))
            .map(|name| (id, name))
    }) {
        anyhow::bail!(
            "the {kind} ID `{id}` would overwrite the `{name}` output of --github-output; {remedy}"
        );
    }
    Ok(())
}

/// Build a read-only preview through the same invocation builder used by execution.
pub fn print_check_plan(
    project: &Project,
    config: &Config,
    changes: Option<&ChangeSet>,
    selection: &AdapterSelection,
    require_checks: bool,
    explain: bool,
    use_cache: bool,
) -> Result<()> {
    let cache_directory = (use_cache && config.cache.enabled)
        .then(|| crate::cache::resolve_directory(&project.root, &config.cache));
    let cache_directory = cache_directory.as_deref();
    let CheckSelection {
        candidates,
        selected,
    } = select_checks(
        project,
        config,
        changes,
        selection,
        require_checks,
        cache_directory,
    )?;
    println!("Check plan (preview only; analyzers are not executed)");
    if let Some(changes) = changes {
        println!("Base: {}", changes.base);
        if explain {
            println!("Changed inputs (including deletions):");
            if changes.files.is_empty() {
                println!("  (none)");
            }
            for path in &changes.files {
                println!(
                    "  {}{}",
                    path.display(),
                    if changes.is_deleted(path) {
                        " (deleted)"
                    } else {
                        ""
                    }
                );
            }
        }
    }
    for candidate in &candidates {
        let adapter = candidate.id.split('@').next().unwrap_or(&candidate.id);
        let planned = selected
            .iter()
            .find(|invocation| invocation.id == candidate.id);
        if let Some(invocation) = planned {
            println!("\nRUN {}", invocation.id);
            println!(
                "  Command: {}",
                crate::term::command_line(&invocation.command.to_string_lossy(), &invocation.args)
            );
            let directory = invocation
                .working_directory
                .strip_prefix(&project.root)
                .map_or_else(
                    |_| invocation.working_directory.display().to_string(),
                    |relative| {
                        if relative.as_os_str().is_empty() {
                            ".".to_owned()
                        } else {
                            relative.display().to_string()
                        }
                    },
                );
            println!("  Directory: {directory}");
            if !invocation.env.is_empty() {
                let environment: Vec<String> = invocation
                    .env
                    .iter()
                    .map(|(name, value)| crate::term::command_line(&format!("{name}={value}"), &[]))
                    .collect();
                println!("  Environment: {}", environment.join(" "));
            }
            for file in &invocation.requires_files {
                let state = if project.root.join(file).is_file() {
                    "present"
                } else {
                    "missing before build"
                };
                println!("  Requires: {file} ({state})");
            }
            for file in &invocation.outputs {
                println!("  Produces: {file}");
            }
            if !invocation.depends_on.is_empty() {
                println!("  After: {}", invocation.depends_on.join(", "));
            }
            if explain {
                println!(
                    "  Cache: {}",
                    match (&invocation.cache, cache_directory) {
                        (Some(_), Some(_)) =>
                            "reuses a pass while its declared inputs are unchanged",
                        (Some(_), None) => "disabled for this run",
                        (None, _)
                            if config
                                .tasks
                                .get(&invocation.id)
                                .is_some_and(|task| task.cache == Some(false)) =>
                            "never cached (`cache: false`)",
                        (None, _)
                            if config.tasks.get(&invocation.id).is_some_and(|task| {
                                !task.inputs.is_empty()
                                    && crate::config::selects_files_from_git(&task.args)
                            }) =>
                            "never cached (`--changed`, `--since` or `--staged` selects files from Git state)",
                        (None, _) => "never cached (no declared inputs)",
                    }
                );
            }
            if explain {
                let reason = if changes.is_none() {
                    "Enabled check; full configured scope."
                } else if invocation.args != candidate.args || invocation.env != candidate.env {
                    "Changed-file scope; arguments or environment restrict the input."
                } else if config.tasks.get(&invocation.id).is_some_and(|task| {
                    task.file_mode.is_none()
                        && task.extensions.is_empty()
                        && task.config_files.is_empty()
                        && task.inputs.is_empty()
                }) {
                    "Runs on every change: the task declares no `inputs`, `extensions`, or `config_files` to match changed paths against."
                } else {
                    "Applicable changed inputs; full configured scope (project analyzer, configuration change, or command override)."
                };
                println!("  Reason: {reason}");
            }
        } else if explain {
            let reason = if selection.exclude.iter().any(|id| id == adapter) {
                "Excluded by --exclude."
            } else if !selection.includes(adapter) {
                "Not selected by --only."
            } else if changes.is_some_and(|changes| changes.has_deletions()) {
                "No applicable changed inputs; deleted source files are not passed to file-scoped tools."
            } else {
                "No applicable changed inputs."
            };
            println!("\nSKIP {}\n  Reason: {reason}", candidate.id);
        }
    }
    if explain {
        for tool in tools::catalog() {
            // A task with this ID replaces the disabled adapter.
            if config.tasks.contains_key(tool.id) {
                continue;
            }
            let policy = config.tool(tool.id);
            let reason = if policy.enabled == Some(false) {
                Some("Disabled in configuration.")
            } else if policy.enabled.is_none() && !tool.detect(project) {
                Some("No repository intent detected.")
            } else if policy.check == Some(false) {
                Some("Check disabled; formatting or fixing may remain available.")
            } else {
                None
            };
            if let Some(reason) = reason {
                println!("\nSKIP {}\n  Reason: {reason}", tool.id);
            }
        }
        for (id, policy) in &config.tasks {
            if !policy.enabled || !tools::task_detects(project, policy) {
                println!(
                    "\nSKIP {id}\n  Reason: {}",
                    if policy.enabled {
                        "No configured source extensions detected."
                    } else {
                        "Disabled in configuration."
                    }
                );
            }
        }
    }
    println!(
        "\n{} planned. A preview does not verify tool availability or check results.",
        crate::term::plural(selected.len(), "check command")
    );
    Ok(())
}

fn collect_invocations(
    project: &Project,
    config: &Config,
    operation: Operation,
    changes: Option<&ChangeSet>,
    selection: &AdapterSelection,
    cache_directory: Option<&std::path::Path>,
) -> Vec<Invocation> {
    // A local policy edit can change any analyzer or task, including its input filters.
    let preset_path = config
        .inherited
        .as_ref()
        .and_then(|preset| preset.source.as_ref());
    let changes = changes.filter(|set| {
        !preset_path.is_some_and(|path| {
            set.selection_paths().any(|changed| {
                changed == path
                    || (path.starts_with("node_modules")
                        && crate::cache::is_pinned_file(changed, std::path::Path::new("")))
            })
        })
    });
    let mut invocations: Vec<_> = tools::catalog()
        .into_iter()
        .flat_map(|tool| {
            let policy = config.tool(tool.id);
            let mut invocations = tool.invocations(project, &policy, operation, changes);
            if let Some(directory) = cache_directory {
                for invocation in &mut invocations {
                    tools::enable_adapter_cache(tool.id, &policy, operation, directory, invocation);
                }
            }
            invocations
        })
        .collect();
    invocations.extend(config.tasks.iter().filter_map(|(id, task_config)| {
        tools::task_invocation(id, task_config, project, operation, changes)
    }));
    let cached_path = config
        .inherited
        .as_ref()
        .and_then(|preset| preset.cached.as_ref());
    if let Some(path) = cached_path {
        for spec in invocations
            .iter_mut()
            .filter_map(|invocation| invocation.cache.as_mut())
        {
            if path.starts_with("node_modules") {
                // Git ignores installed dependencies. Hash this exact file instead,
                // at its verified path, because pnpm links the package directory.
                spec.config_files
                    .push(path.to_string_lossy().replace('\\', "/"));
            } else {
                spec.inputs.push(path.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    invocations.retain(|invocation| {
        let adapter = invocation.id.split('@').next().unwrap_or(&invocation.id);
        selection.includes(adapter)
    });
    invocations
}

/// The variable that sets pawl's output format when no `--format` is given.
const PAWL_FORMAT: &str = "PAWL_FORMAT";

/// An opaque wrapper can call Quality again even when the importer sees no
/// direct reference to it. Pass the current ancestry only to the child, keeping
/// it out of cache keys and allowing independent tasks and nested projects.
fn spawn_analyzer(
    mut command: Command,
    root: &std::path::Path,
    invocation: &Invocation,
) -> io::Result<AnalyzerProcess> {
    const ACTIVE: &str = "QUALITY_ACTIVE_INVOCATIONS";
    // This identifier only lives for the process tree. Keep command arguments
    // and paths out of the environment, including those that are not UTF-8.
    let mut hasher = DefaultHasher::new();
    (
        root,
        &invocation.id,
        &invocation.working_directory,
        &invocation.command,
        &invocation.args,
    )
        .hash(&mut hasher);
    let key = format!("{:016x}", hasher.finish());
    let mut ancestors = std::env::var(ACTIVE).unwrap_or_default();
    if ancestors.split(',').any(|ancestor| ancestor == key) {
        return Err(io::Error::other(format!(
            "recursive Quality invocation blocked for `{}`. Remove the call back to this check from its command.",
            invocation.id
        )));
    }
    if !ancestors.is_empty() {
        ancestors.push(',');
    }
    ancestors.push_str(&key);
    command.env(ACTIVE, ancestors);
    AnalyzerProcess::spawn(command)
}

fn run_one(
    root: &std::path::Path,
    invocation: Invocation,
    settings: ExecutionSettings,
    allocation: &Allocation,
) -> ToolResult {
    run_one_with_readers(root, invocation, settings, allocation, start_output_readers)
}

fn run_one_with_readers(
    root: &std::path::Path,
    invocation: Invocation,
    settings: ExecutionSettings,
    allocation: &Allocation,
    start_readers: impl FnOnce(&mut AnalyzerProcess, usize) -> io::Result<OutputReaders>,
) -> ToolResult {
    let started = Instant::now();
    let command_display = format_command(&invocation);
    let timeout = settings.timeout_seconds.or(invocation.timeout_seconds);
    // A task's own limit raises the run's limit and never lowers it, so neither
    // cuts short the output that the other leaves room for.
    let limit = invocation
        .max_output_bytes
        .map_or(settings.max_output_bytes, |limit| {
            limit.max(settings.max_output_bytes)
        });
    if let Some(file) = invocation
        .requires_files
        .iter()
        .find(|f| !root.join(f).is_file())
    {
        let error = io::Error::other(format!(
            "Missing required file `{file}`. Run its build or declare a producer with `outputs` and include it in this check."
        ));
        let mut result = execution_error(invocation, command_display, started, error);
        result.executed = false;
        return result;
    }
    let mut command = Command::new(&invocation.command);
    // Pawl, run by a task or an adapter, prints one `file:line:col: severity: message [rule]`
    // line per finding, which the generic parser reads as a diagnostic. A value the user or
    // the invocation sets wins.
    if std::env::var_os(PAWL_FORMAT).is_none() {
        command.env(PAWL_FORMAT, "editor");
    }
    // A task's own `env` comes last, so it can turn color back on, for example
    // where Turbo hashes `NO_COLOR` into its cache keys.
    command
        .args(&invocation.args)
        .env("NO_COLOR", "1")
        .envs(&invocation.env)
        .current_dir(&invocation.working_directory)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Held until the process is reaped, so other checks and other Quality runs see
    // these workers as busy. A stricter task or caller limit is kept.
    let lease = allocation.lease();
    command.envs(allocation.limits(&lease, &invocation.env));
    let child = spawn_analyzer(command, root, &invocation);

    match child {
        Ok(mut child) => {
            let (stdout, stderr) = match start_readers(&mut child, limit) {
                Ok(readers) => readers,
                Err(error) => {
                    // An unread pipe can block the child. Stop it before waiting.
                    let (_, cleanup_error) = terminate_analyzer(&mut child);
                    let mut result = execution_error(
                        invocation,
                        command_display,
                        started,
                        io::Error::other(format!(
                            "could not start an analyzer output reader: {error}"
                        )),
                    );
                    result.guidance = cleanup_error.map(analyzer_cleanup_guidance);
                    return result;
                }
            };
            let mut cleanup_error = None;
            let (status, timed_out) = match timeout {
                Some(seconds) => match child.wait_timeout(Duration::from_secs(seconds)) {
                    Ok(Some(status)) => (Ok(status), false),
                    Ok(None) => {
                        let (status, error) = terminate_analyzer(&mut child);
                        cleanup_error = error;
                        (status, true)
                    }
                    Err(error) => (Err(error), false),
                },
                None => (child.wait(), false),
            };
            let stdout = stdout.map(Reader::collect).unwrap_or_default();
            let stderr = stderr.map(Reader::collect).unwrap_or_default();
            let (combined, output_truncated) = combine_limited_output(&stdout, &stderr, limit);
            if timed_out {
                let seconds = timeout.unwrap_or_default();
                return ToolResult {
                    tool: invocation.id.clone(),
                    name: invocation.name,
                    status: Status::Failed,
                    failure_kind: Some(FailureKind::Environment),
                    duration_ms: started.elapsed().as_millis(),
                    command: command_display,
                    diagnostics: vec![Diagnostic {
                        tool: invocation.id,
                        path: None,
                        line: None,
                        column: None,
                        severity: "error".to_owned(),
                        message: format!("tool exceeded its {seconds}-second timeout"),
                        rule: Some("tool-timeout".to_owned()),
                    }],
                    output: display_output(combined, output_truncated, limit),
                    output_truncated,
                    guidance: cleanup_error.map(analyzer_cleanup_guidance),
                    cached: false,
                    owns_baseline: invocation.parser == DiagnosticParser::PawlJson,
                    baseline_safe: false,
                    executed: true,
                };
            }
            let status = match status {
                Ok(status) => status,
                Err(error) => return execution_error(invocation, command_display, started, error),
            };
            if status.success()
                && let Some(file) = invocation.outputs.iter().find(|f| !root.join(f).is_file())
            {
                let error =
                    io::Error::other(format!("Build did not produce declared output `{file}`"));
                return execution_error(invocation, command_display, started, error);
            }
            let stdout_text = String::from_utf8_lossy(&stdout.bytes);
            let stderr_text = String::from_utf8_lossy(&stderr.bytes);
            let parsed = parse_output(
                invocation.parser,
                &invocation.id,
                root,
                &invocation.working_directory,
                &ToolOutput {
                    stdout: &stdout_text,
                    stdout_capture: stream_capture(&stdout, limit),
                    stderr: &stderr_text,
                    combined: &combined,
                },
                status.code(),
            );
            let (result_status, failure_kind) = if !status.success() {
                let kind = if parsed.fully_parsed {
                    FailureKind::Code
                } else if invocation.parser == DiagnosticParser::PawlJson {
                    FailureKind::Toolchain
                } else if parsed.unreadable {
                    // Unreadable structured output is not evidence of its contents.
                    classify_failure(&stderr_text)
                } else {
                    classify_failure(&combined)
                };
                (Status::Failed, Some(kind))
            } else if parsed.unreadable {
                // A successful exit cannot vouch for findings that could not be read.
                (Status::Failed, Some(FailureKind::Toolchain))
            } else {
                (Status::Passed, None)
            };
            // A truncated or unfinished capture never proves the output is complete,
            // even when the retained prefix happens to parse cleanly on its own.
            let baseline_safe = parsed.fully_parsed && !parsed.unreadable && !output_truncated;
            ToolResult {
                tool: invocation.id,
                name: invocation.name,
                status: result_status,
                failure_kind,
                duration_ms: started.elapsed().as_millis(),
                command: command_display,
                diagnostics: parsed.diagnostics,
                output: display_output(combined, output_truncated, limit),
                output_truncated,
                guidance: None,
                cached: false,
                owns_baseline: invocation.parser == DiagnosticParser::PawlJson,
                baseline_safe,
                executed: true,
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let guidance = invocation.required.then_some(invocation.install_hint);
            let diagnostics = guidance
                .as_ref()
                .map(|message| {
                    vec![Diagnostic {
                        tool: invocation.id.clone(),
                        path: None,
                        line: None,
                        column: None,
                        severity: "error".to_owned(),
                        message: message.clone(),
                        rule: Some("tool-not-installed".to_owned()),
                    }]
                })
                .unwrap_or_default();
            ToolResult {
                tool: invocation.id,
                name: invocation.name,
                status: Status::Missing,
                failure_kind: Some(FailureKind::Toolchain),
                duration_ms: started.elapsed().as_millis(),
                command: command_display,
                diagnostics,
                output: String::new(),
                output_truncated: false,
                guidance,
                cached: false,
                owns_baseline: invocation.parser == DiagnosticParser::PawlJson,
                baseline_safe: false,
                executed: false,
            }
        }
        Err(error) => ToolResult {
            tool: invocation.id.clone(),
            name: invocation.name,
            status: Status::Failed,
            failure_kind: Some(FailureKind::Environment),
            duration_ms: started.elapsed().as_millis(),
            command: command_display,
            diagnostics: vec![Diagnostic {
                tool: invocation.id,
                path: None,
                line: None,
                column: None,
                severity: "error".to_owned(),
                message: error.to_string(),
                rule: None,
            }],
            output: error.to_string(),
            output_truncated: false,
            guidance: None,
            cached: false,
            owns_baseline: invocation.parser == DiagnosticParser::PawlJson,
            baseline_safe: false,
            executed: false,
        },
    }
}

fn execution_error(
    invocation: Invocation,
    command_display: String,
    started: Instant,
    error: io::Error,
) -> ToolResult {
    ToolResult {
        tool: invocation.id.clone(),
        name: invocation.name,
        status: Status::Failed,
        failure_kind: Some(FailureKind::Environment),
        duration_ms: started.elapsed().as_millis(),
        command: command_display,
        diagnostics: vec![Diagnostic {
            tool: invocation.id,
            path: None,
            line: None,
            column: None,
            severity: "error".to_owned(),
            message: error.to_string(),
            rule: None,
        }],
        output: error.to_string(),
        output_truncated: false,
        guidance: None,
        cached: false,
        owns_baseline: invocation.parser == DiagnosticParser::PawlJson,
        baseline_safe: false,
        executed: true,
    }
}

fn terminate_analyzer(
    child: &mut AnalyzerProcess,
) -> (io::Result<std::process::ExitStatus>, Option<io::Error>) {
    let mut cleanup_error = child.terminate().err();
    let status = child
        .wait_timeout(Duration::from_secs(1))
        .and_then(|status| {
            status.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "analyzer did not exit after termination",
                )
            })
        });
    if let Err(error) = &status {
        cleanup_error.get_or_insert_with(|| io::Error::other(error.to_string()));
    }
    (status, cleanup_error)
}

fn analyzer_cleanup_guidance(error: io::Error) -> String {
    format!("could not terminate analyzer processes: {error}")
}

fn start_output_readers(child: &mut AnalyzerProcess, limit: usize) -> io::Result<OutputReaders> {
    let stdout = child
        .take_stdout()
        .map(|stdout| Reader::spawn(stdout, limit))
        .transpose()?;
    let stderr = child
        .take_stderr()
        .map(|stderr| Reader::spawn(stderr, limit))
        .transpose()?;
    Ok((stdout, stderr))
}

/// Keeps the first `limit` captured bytes, preferring standard output.
fn combine_limited_output(
    stdout: &CapturedOutput,
    stderr: &CapturedOutput,
    limit: usize,
) -> (String, bool) {
    let stdout_keep = stdout.bytes.len().min(limit);
    let stderr_keep = stderr.bytes.len().min(limit - stdout_keep);
    let truncated =
        stdout.truncated || stderr.truncated || stdout.bytes.len() + stderr.bytes.len() > limit;
    (
        join_streams(&stdout.bytes[..stdout_keep], &stderr.bytes[..stderr_keep]),
        truncated,
    )
}

/// Appends the truncation notice shown to people; parsers never see it.
fn display_output(mut output: String, truncated: bool, limit: usize) -> String {
    if truncated {
        output.push_str(&format!(
            "\n[quality: output truncated after {limit} bytes]\n"
        ));
    }
    output
}

fn stream_capture(captured: &CapturedOutput, limit: usize) -> StreamCapture {
    if !captured.truncated {
        StreamCapture::Complete
    } else if captured.bytes.len() >= limit {
        StreamCapture::Truncated(limit)
    } else {
        StreamCapture::Unfinished
    }
}

fn classify_failure(output: &str) -> FailureKind {
    if environment_failure_detail(output).is_some() {
        FailureKind::Environment
    } else {
        FailureKind::Code
    }
}

pub fn environment_failure_detail(output: &str) -> Option<&str> {
    const PATTERNS: [&str; 9] = [
        "address already in use",
        "port is already in use",
        "unable to locate a java runtime",
        "could not find java",
        "java_home is not set",
        "no space left on device",
        "too many open files",
        "cannot allocate memory",
        "javascript heap out of memory",
    ];
    output.lines().find(|line| {
        let normalized = line.to_ascii_lowercase();
        PATTERNS.iter().any(|pattern| normalized.contains(pattern))
    })
}

fn format_command(invocation: &Invocation) -> String {
    std::iter::once(invocation.command.display().to_string())
        .chain(invocation.args.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ")
}

fn command_available(root: &std::path::Path, command: Option<&std::path::PathBuf>) -> bool {
    let Some(command) = command else {
        return false;
    };
    if command.components().count() > 1 || command.is_absolute() {
        let path = if command.is_absolute() {
            command.clone()
        } else {
            root.join(command)
        };
        is_executable(&path)
    } else {
        which::which(command).is_ok()
    }
}

fn java_runtime_available(root: &std::path::Path) -> bool {
    Command::new("java")
        .arg("-version")
        .current_dir(root)
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

#[cfg(unix)]
fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    path.metadata()
        .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &std::path::Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn reader_start_failure_terminates_an_untimed_analyzer_and_its_descendant() {
        if crate::process::inherits_terminal() {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let invocation = Invocation {
            id: "reader-fixture".to_owned(),
            name: "Reader fixture".to_owned(),
            command: "sh".into(),
            args: [
                "-c",
                "(sleep 1; touch leftover.txt) & touch started.txt; wait",
            ]
            .map(str::to_owned)
            .into(),
            working_directory: root.to_path_buf(),
            env: BTreeMap::new(),
            parser: DiagnosticParser::Generic,
            required: true,
            install_hint: String::new(),
            timeout_seconds: None,
            max_output_bytes: None,
            requires_files: Vec::new(),
            outputs: Vec::new(),
            depends_on: Vec::new(),
            cache: None,
        };
        let allocation = resources::allocate(
            resources::Environment {
                processors: 1,
                nested: true,
                ..resources::Environment::default()
            },
            1,
            None,
            1,
        );
        let result = run_one_with_readers(
            root,
            invocation,
            ExecutionSettings::default(),
            &allocation,
            |child, limit| {
                let _stdout = Reader::spawn(child.take_stdout().unwrap(), limit).unwrap();
                let start = Instant::now();
                while !root.join("started.txt").exists() {
                    assert!(start.elapsed() < Duration::from_secs(3));
                    thread::sleep(Duration::from_millis(10));
                }
                Err(io::Error::other("fixture could not start stderr reader"))
            },
        );
        assert!(matches!(result.status, Status::Failed));
        assert!(matches!(
            result.failure_kind,
            Some(FailureKind::Environment)
        ));
        assert!(
            result.diagnostics[0]
                .message
                .contains("fixture could not start stderr reader")
        );
        assert!(result.guidance.is_none(), "{:?}", result.guidance);
        thread::sleep(Duration::from_millis(1100));
        assert!(!root.join("leftover.txt").exists());
    }

    fn finding(severity: &str) -> Diagnostic {
        Diagnostic {
            tool: "lint".to_owned(),
            path: Some("src/a.ts".to_owned()),
            line: Some(1),
            column: None,
            severity: severity.to_owned(),
            message: format!("{severity} finding"),
            rule: Some("rule".to_owned()),
        }
    }

    fn passed_with(severities: &[&str]) -> ToolResult {
        ToolResult {
            tool: "lint".to_owned(),
            name: "Lint".to_owned(),
            status: Status::Passed,
            failure_kind: None,
            duration_ms: 0,
            command: "lint".to_owned(),
            diagnostics: severities
                .iter()
                .map(|severity| finding(severity))
                .collect(),
            output: String::new(),
            output_truncated: false,
            guidance: None,
            cached: false,
            baseline_safe: true,
            owns_baseline: false,
            executed: true,
        }
    }

    #[test]
    fn findings_at_the_fail_level_fail_a_successful_exit() {
        let mut result = passed_with(&["warning"]);
        assert!(!settle(
            &mut result,
            Some(Severity::Warning),
            false,
            &passes_only
        ));
        assert!(matches!(result.status, Status::Failed));
        assert!(matches!(result.failure_kind, Some(FailureKind::Code)));
        // A baseline can still suppress them.
        assert!(result.baseline_safe);
        assert!(RunReport::result_failed_at(&result, Severity::Warning));

        let mut result = passed_with(&["warning"]);
        settle(&mut result, Some(Severity::Error), false, &passes_only);
        assert!(matches!(result.status, Status::Passed));

        let mut result = passed_with(&["info"]);
        settle(&mut result, Some(Severity::Info), false, &passes_only);
        assert!(matches!(result.status, Status::Failed));
    }

    #[test]
    fn without_a_fail_level_the_exit_status_decides() {
        let mut result = passed_with(&["error"]);
        assert!(!settle(&mut result, None, false, &passes_only));
        assert!(matches!(result.status, Status::Passed));
    }

    #[test]
    fn a_promoted_pass_settles_on_its_findings_at_the_fail_level() {
        // Stands in for a baseline that covers warnings only.
        let covers_warnings = |result: &ToolResult| {
            result
                .diagnostics
                .iter()
                .all(|diagnostic| diagnostic.severity == "warning")
        };
        let mut result = passed_with(&["warning", "info"]);
        assert!(settle(
            &mut result,
            Some(Severity::Warning),
            false,
            &covers_warnings
        ));
        assert!(matches!(result.status, Status::Failed));
        // The settlement saw only the findings that fail the task.
        assert_eq!(result.diagnostics.len(), 2);

        let mut result = passed_with(&["warning", "error"]);
        assert!(!settle(
            &mut result,
            Some(Severity::Warning),
            false,
            &covers_warnings
        ));
    }

    #[test]
    fn strict_results_fail_missing_analyzers_and_truncated_passes() {
        let mut truncated = passed_with(&[]);
        truncated.output_truncated = true;
        assert!(!settle(
            &mut truncated,
            Some(Severity::Info),
            true,
            &passes_only
        ));
        assert!(matches!(truncated.status, Status::Failed));
        assert!(matches!(
            truncated.failure_kind,
            Some(FailureKind::Toolchain)
        ));
        assert!(!truncated.baseline_safe);

        let mut missing = passed_with(&[]);
        missing.status = Status::Missing;
        settle(&mut missing, Some(Severity::Info), true, &passes_only);
        assert!(missing.guidance.is_some());
        assert!(RunReport::result_failed_at(&missing, Severity::Error));

        // Without `--strict`, neither fails the task.
        let mut truncated = passed_with(&[]);
        truncated.output_truncated = true;
        settle(&mut truncated, Some(Severity::Info), false, &passes_only);
        assert!(matches!(truncated.status, Status::Passed));
    }

    fn captured(bytes: &[u8]) -> CapturedOutput {
        CapturedOutput {
            bytes: bytes.to_vec(),
            truncated: false,
        }
    }

    #[test]
    fn stream_separator_does_not_count_toward_capture_limit() {
        let (combined, truncated) =
            combine_limited_output(&captured(b"checking"), &captured(b"src/a.ts"), 16);
        assert_eq!(combined, "checking\nsrc/a.ts");
        assert!(!truncated, "the separator is not captured output");
    }

    #[test]
    fn classifies_resource_conflicts_as_environment_failures() {
        assert!(matches!(
            classify_failure("Error: address already in use 127.0.0.1:4321"),
            FailureKind::Environment
        ));
        assert!(matches!(
            classify_failure(
                "FATAL ERROR: Reached heap limit Allocation failed - JavaScript heap out of memory"
            ),
            FailureKind::Environment
        ));
        assert!(matches!(
            classify_failure("src/app.ts:1:1: error: Type mismatch"),
            FailureKind::Code
        ));
    }
}
