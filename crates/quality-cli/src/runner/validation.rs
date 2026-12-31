//! What a finished `quality check` vouches for: the whole applicable repository gate, or less.
//!
//! The assessment only describes the run. It never changes results or the exit status.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;

use super::{RunReport, Status};
use crate::cli::CheckArgs;
use crate::config::Config;

/// Longest task ID or reason shown on the console.
const TEXT_LIMIT: usize = 200;
/// Most disabled checks shown on the console. JSON includes the full list.
const DISABLED_LIMIT: usize = 100;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Coverage {
    /// Every applicable check of the repository gate ran and produced a result.
    Complete,
    /// The quick editing loop, without inferred tests and builds.
    Quick,
    /// Selected by `--only`, `--exclude`, or changed files.
    Narrowed,
    /// No check ran.
    Empty,
    /// A check is missing, failed, or did not start.
    Incomplete,
}

#[derive(Clone, Debug, Serialize)]
pub struct DisabledCheck {
    pub id: String,
    pub reason: String,
    /// Enabled and checked, or absent, at the comparison base. `None` without a readable base.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub newly_disabled: Option<bool>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Validation {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub impact: Option<crate::impact::CheckImpact>,
    pub coverage: Coverage,
    /// True only for a complete run of the applicable gate.
    pub complete: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
    /// The command that validates the whole gate, when this run did not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_command: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub disabled: Vec<DisabledCheck>,
    /// The local revision whose quality.yml `newly_disabled` compares against.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comparison_base: Option<String>,
}

impl RunReport {
    /// Records what this check validated. Call once after the run, baseline and strict mode.
    pub fn annotate_validation(
        &mut self,
        args: &CheckArgs,
        config: &Config,
        root: &Path,
        impact: Option<crate::impact::CheckImpact>,
    ) {
        let mut validation = assess(self, args, config, None);
        if !validation.disabled.is_empty() {
            let base = self
                .scope
                .as_ref()
                .and_then(|scope| scope.rerun_base.clone())
                .or_else(|| crate::workflow::conditional_base(root))
                .unwrap_or_else(|| "HEAD".to_owned());
            if let Some(tasks) = base_tasks(root, &base) {
                compare(&mut validation.disabled, &tasks);
                validation.comparison_base = Some(bounded(&base));
            }
        }
        validation.impact = impact;
        self.validation = Some(validation);
    }
}

fn compare(disabled: &mut [DisabledCheck], tasks: &BTreeMap<String, bool>) {
    for check in disabled {
        check.newly_disabled = Some(tasks.get(&check.id).copied().unwrap_or(true));
    }
}

/// The assessment, with `base_tasks` as whether each task or tool took part in the check at the
/// comparison base.
pub fn assess(
    report: &RunReport,
    args: &CheckArgs,
    config: &Config,
    base_tasks: Option<&BTreeMap<String, bool>>,
) -> Validation {
    let mut reasons = Vec::new();
    let failed = report
        .results
        .iter()
        .filter(|result| {
            RunReport::result_failed_at(result, args.fail_level)
                && matches!(result.status, Status::Failed)
        })
        .count();
    let missing = report.summary.missing;
    if failed > 0 {
        reasons.push(format!("{} failed", crate::term::plural(failed, "check")));
    }
    if missing > 0 {
        reasons.push(format!("{} missing", crate::term::plural(missing, "check")));
    }
    if !report.skipped.is_empty() {
        reasons.push(format!(
            "{} did not start",
            crate::term::plural(report.skipped.len(), "check")
        ));
    }
    if report.results.iter().any(|result| result.output_truncated) {
        reasons.push("tool output was truncated".to_owned());
    }
    let incomplete = !reasons.is_empty();
    if args.quick {
        reasons.push("quick mode leaves out inferred tests and builds".to_owned());
    }
    // Automatic change selection is the repository's normal gate. An explicit
    // filter only vouches for the requested subset.
    let filtered = report
        .scope
        .as_ref()
        .is_some_and(|scope| !scope.only.is_empty() || !scope.exclude.is_empty());
    let relaxed = matches!(args.fail_level, crate::cli::Severity::Error);
    let narrowed = filtered || args.changed.is_some() || relaxed;
    if relaxed {
        reasons.push("the selected fail level allows warnings".into());
    }
    if filtered {
        reasons.push("checks were selected with --only or --exclude".to_owned());
    }
    if args.changed.is_some()
        && let Some(scope) = &report.scope
        && let (Some(base), Some(files)) = (&scope.base, scope.files)
    {
        reasons.push(format!(
            "scoped to {} against {}",
            crate::term::plural(files, "changed file"),
            bounded(base)
        ));
    }
    let empty = report.results.is_empty();
    if empty {
        reasons.push("no check ran".to_owned());
    }
    let coverage = if incomplete {
        Coverage::Incomplete
    } else if empty {
        Coverage::Empty
    } else if args.quick {
        Coverage::Quick
    } else if narrowed {
        Coverage::Narrowed
    } else {
        Coverage::Complete
    };
    let complete = coverage == Coverage::Complete;
    let next_command = (!complete).then(|| {
        if missing > 0 || (empty && !narrowed && !args.quick) {
            "quality doctor"
        } else if args.strict && config.profile != Some(crate::cli::PresetProfile::Strict) {
            "quality check --strict"
        } else {
            "quality check"
        }
        .to_owned()
    });
    // Conditional tasks skipped by the planner have no user-supplied reason.
    let tasks = config
        .tasks
        .iter()
        .filter(|(_, task)| !task.enabled)
        .filter_map(|(id, task)| Some((id.clone(), task.reason.as_ref()?)));
    let tools = config
        .tools
        .iter()
        // `check: false` keeps a built-in tool for formatting and fixes but
        // leaves it out of `quality check`, so the gate vouches for less.
        .filter(|(_, tool)| tool.enabled == Some(false) || tool.check == Some(false))
        .filter_map(|(id, tool)| Some((format!("tools.{id}"), tool.reason.as_ref()?)));
    let mut disabled: Vec<_> = tasks
        .chain(tools)
        .map(|(id, reason)| DisabledCheck {
            id,
            reason: reason.clone(),
            newly_disabled: None,
        })
        .collect();
    if let Some(base) = base_tasks {
        compare(&mut disabled, base);
    }
    Validation {
        impact: None,
        coverage,
        complete,
        reasons,
        next_command,
        disabled,
        comparison_base: None,
    }
}

/// A missing blob in a partial clone must never cause an implicit fetch.
fn base_tasks(root: &Path, base: &str) -> Option<BTreeMap<String, bool>> {
    let local = || {
        let mut git = crate::git::isolated_command(root);
        git.env("GIT_NO_LAZY_FETCH", "1");
        git
    };
    let revision = crate::git::resolve_revision(local(), base).ok()?;
    let object = format!("{revision}:./quality.yml");
    let output = local().args(["cat-file", "blob", &object]).output().ok()?;
    if !output.status.success() {
        let tree = local()
            .args(["ls-tree", &revision, "--", "quality.yml"])
            .output()
            .ok()?;
        return (tree.status.success() && tree.stdout.is_empty()).then(BTreeMap::new);
    }
    let mut policy: yaml_serde::Value = yaml_serde::from_slice(&output.stdout).ok()?;
    crate::compact::expand(&mut policy).ok()?;
    if let Some(reference) = crate::extends::reference(&policy).ok()? {
        // Compare with the preset from that revision. Today's installed packages
        // cannot tell us which checks were enabled at the comparison base.
        let mut preset = if crate::extends::is_bundled(&reference) {
            crate::extends::load_with(root, &reference, crate::config::Legacy::Accept)
                .ok()?
                .base
        } else {
            if crate::extends::package(&reference).ok()?.is_some() {
                return None;
            }
            let path = crate::extends::locate(&reference).ok()?;
            let name = path.to_str()?.replace('\\', "/");
            let object = format!("{revision}:./{name}");
            let blob = local().args(["cat-file", "blob", &object]).output().ok()?;
            if !blob.status.success() {
                return None;
            }
            let mut preset = yaml_serde::from_slice(&blob.stdout).ok()?;
            crate::compact::expand(&mut preset).ok()?;
            preset
        };
        crate::extends::merge_policy(&mut preset, policy);
        policy = preset;
    }
    parse_base_tasks(&policy)
}

fn parse_base_tasks(config: &yaml_serde::Value) -> Option<BTreeMap<String, bool>> {
    let mut checks = BTreeMap::new();
    for section in ["tasks", "tools"] {
        if let Some(entries) = config.get(section).and_then(yaml_serde::Value::as_mapping) {
            for (id, entry) in entries {
                let id = id.as_str()?;
                let key = if section == "tools" {
                    format!("tools.{id}")
                } else {
                    id.to_owned()
                };
                let flag = |name: &str| {
                    entry
                        .get(name)
                        .and_then(yaml_serde::Value::as_bool)
                        .unwrap_or(true)
                };
                // A tool counts toward the base gate only when it is enabled
                // and takes part in `quality check`.
                let active = flag("enabled") && (section != "tools" || flag("check"));
                checks.insert(key, active);
            }
        }
    }
    Some(checks)
}

/// Repository text on one line, at most [`TEXT_LIMIT`] characters.
fn bounded(value: &str) -> String {
    let line = value
        .split(|character: char| character.is_control() || character.is_whitespace())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if line.chars().count() <= TEXT_LIMIT {
        line
    } else {
        let mut cut: String = line.chars().take(TEXT_LIMIT - 1).collect();
        cut.push('…');
        cut
    }
}

/// The validation section shared by the human and agent reports.
pub fn render(validation: &Validation, markdown: bool) -> String {
    use std::fmt::Write;
    let code = |text: &str| {
        if markdown {
            format!("`{}`", text.replace('`', "'"))
        } else {
            text.to_owned()
        }
    };
    let mut output = String::new();
    let heading = if markdown {
        "\n## Validation\n\n"
    } else {
        "\nValidation\n"
    };
    output.push_str(heading);
    let bullet = if markdown { "- " } else { "  " };
    let label = match validation.coverage {
        Coverage::Complete => "complete",
        Coverage::Quick => "partial (quick mode)",
        Coverage::Narrowed => "partial (narrowed selection)",
        Coverage::Empty => "empty",
        Coverage::Incomplete => "incomplete",
    };
    let _ = writeln!(output, "{bullet}Coverage: {label}");
    for reason in &validation.reasons {
        let _ = writeln!(output, "{bullet}Reason: {reason}");
    }
    if let Some(command) = &validation.next_command {
        let _ = writeln!(output, "{bullet}Next: {}", code(command));
    }
    if let Some(impact) = &validation.impact {
        let mode = if impact.full { "full" } else { "affected" };
        let nodes = crate::term::sample(
            &impact
                .selected
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            8,
        );
        let _ = writeln!(
            output,
            "{bullet}CI impact ({mode} plan only): {} selected. {}",
            impact.selected.len(),
            bounded(&nodes)
        );
    }
    for task in validation.disabled.iter().take(DISABLED_LIMIT) {
        let new = match task.newly_disabled {
            Some(true) => " [newly disabled]",
            _ => "",
        };
        let _ = writeln!(
            output,
            "{bullet}Disabled: {}{new} ({})",
            code(&bounded(&task.id)),
            code(&bounded(&task.reason))
        );
    }
    if validation.disabled.len() > DISABLED_LIMIT {
        let _ = writeln!(output, "{bullet}More disabled checks in the JSON report.");
    }
    if let Some(base) = &validation.comparison_base
        && validation
            .disabled
            .iter()
            .any(|task| task.newly_disabled == Some(true))
    {
        let _ = writeln!(output, "{bullet}Compared with: {}", code(base));
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TaskConfig;
    use crate::runner::{ExecutionSettings, RunScope, ToolResult};
    use clap::Parser;

    #[derive(Parser)]
    struct Wrapper {
        #[command(flatten)]
        check: CheckArgs,
    }

    fn args(flags: &[&str]) -> CheckArgs {
        Wrapper::parse_from(std::iter::once("check").chain(flags.iter().copied())).check
    }

    fn result(status: Status) -> ToolResult {
        ToolResult {
            tool: "lint".to_owned(),
            name: "Lint".to_owned(),
            status,
            failure_kind: None,
            duration_ms: 0,
            command: "lint".to_owned(),
            diagnostics: Vec::new(),
            output: String::new(),
            output_truncated: false,
            guidance: None,
            cached: false,
            baseline_safe: true,
            owns_baseline: false,
            executed: true,
        }
    }

    fn report(results: Vec<ToolResult>, scope: Option<RunScope>) -> RunReport {
        RunReport::new(results, scope, ExecutionSettings::default())
    }

    fn disabled_config() -> Config {
        let mut config = Config::default();
        for (id, enabled, reason) in [
            ("old", false, Some("replaced\nby `new`")),
            ("fresh", false, Some("flaky")),
            ("kept", true, None),
        ] {
            config.tasks.insert(
                id.to_owned(),
                TaskConfig {
                    command: "make".into(),
                    enabled,
                    reason: reason.map(str::to_owned),
                    ..TaskConfig::default()
                },
            );
        }
        config
    }

    #[test]
    fn a_full_passing_run_is_complete_without_a_next_command() {
        let validation = assess(
            &report(vec![result(Status::Passed)], None),
            &args(&[]),
            &Config::default(),
            None,
        );
        assert_eq!(validation.coverage, Coverage::Complete);
        assert!(validation.complete && validation.reasons.is_empty());
        assert!(validation.next_command.is_none());
    }

    #[test]
    fn quick_narrowed_and_empty_runs_are_partial_even_when_they_pass() {
        let passed = || vec![result(Status::Passed)];
        let quick = assess(
            &report(passed(), None),
            &args(&["--quick"]),
            &Config::default(),
            None,
        );
        assert_eq!(quick.coverage, Coverage::Quick);
        assert_eq!(quick.next_command.as_deref(), Some("quality check"));

        let only = RunScope {
            mode: None,
            base: None,
            rerun_base: None,
            files: None,
            only: vec!["lint".to_owned()],
            exclude: Vec::new(),
        };
        let narrowed = assess(
            &report(passed(), Some(only)),
            &args(&[]),
            &Config::default(),
            None,
        );
        assert_eq!(narrowed.coverage, Coverage::Narrowed);
        assert!(!narrowed.complete);

        let changed = RunScope {
            mode: Some("changed"),
            base: Some("main".to_owned()),
            rerun_base: Some("abc".to_owned()),
            files: Some(2),
            only: Vec::new(),
            exclude: Vec::new(),
        };
        let strict = assess(
            &report(passed(), Some(changed)),
            &args(&["--strict", "--changed", "main"]),
            &Config::default(),
            None,
        );
        assert_eq!(strict.coverage, Coverage::Narrowed);
        assert_eq!(
            strict.next_command.as_deref(),
            Some("quality check --strict")
        );
        assert!(
            strict
                .reasons
                .iter()
                .any(|reason| reason.contains("2 changed files"))
        );

        let empty = assess(
            &report(Vec::new(), None),
            &args(&[]),
            &Config::default(),
            None,
        );
        assert_eq!(empty.coverage, Coverage::Empty);
        assert_eq!(empty.next_command.as_deref(), Some("quality doctor"));
    }

    #[test]
    fn missing_and_failed_results_are_incomplete() {
        let mut optional = result(Status::Missing);
        optional.executed = false;
        let validation = assess(
            &report(vec![result(Status::Passed), optional], None),
            &args(&[]),
            &Config::default(),
            None,
        );
        assert_eq!(validation.coverage, Coverage::Incomplete);
        assert_eq!(validation.reasons, ["1 check missing"]);
        let failed = assess(
            &report(vec![result(Status::Failed)], None),
            &args(&["--quick"]),
            &Config::default(),
            None,
        );
        assert_eq!(failed.coverage, Coverage::Incomplete);
    }

    #[test]
    fn disabled_tasks_carry_reasons_and_new_ones_against_the_base() {
        let base = parse_base_tasks(
            &yaml_serde::from_str("tasks:\n  old:\n    enabled: false\n").unwrap(),
        )
        .unwrap();
        let validation = assess(
            &report(vec![result(Status::Passed)], None),
            &args(&[]),
            &disabled_config(),
            Some(&base),
        );
        let disabled: Vec<_> = validation
            .disabled
            .iter()
            .map(|task| {
                (
                    task.id.as_str(),
                    Some(task.reason.as_str()),
                    task.newly_disabled,
                )
            })
            .collect();
        assert_eq!(
            disabled,
            [
                ("fresh", Some("flaky"), Some(true)),
                ("old", Some("replaced\nby `new`"), Some(false)),
            ]
        );
        // A disabled task is a configuration decision, not a partial run.
        assert!(validation.complete);

        let text = render(&validation, true);
        assert!(
            text.contains("- Disabled: `fresh` [newly disabled] (`flaky`)"),
            "{text}"
        );
        assert!(
            text.contains("- Disabled: `old` (`replaced by 'new'`)"),
            "{text}"
        );
        let unknown = assess(
            &report(Vec::new(), None),
            &args(&[]),
            &disabled_config(),
            None,
        );
        assert!(
            unknown
                .disabled
                .iter()
                .all(|task| task.newly_disabled.is_none())
        );
    }

    fn tool_config() -> Config {
        use crate::config::ToolConfig;
        let mut config = Config::default();
        for (id, enabled, check, reason) in [
            ("eslint", None, Some(false), Some("format only")),
            ("prettier", Some(false), None, Some("replaced")),
            ("ruff", None, Some(false), Some("format only")),
            ("tsc", None, Some(false), Some("checked elsewhere")),
            ("tilde", Some(false), Some(false), Some("both")),
            ("typos", None, Some(true), None),
            ("biome", None, None, None),
        ] {
            config.tools.insert(
                id.to_owned(),
                ToolConfig {
                    enabled,
                    check,
                    reason: reason.map(str::to_owned),
                    ..ToolConfig::default()
                },
            );
        }
        config
    }

    #[test]
    fn built_in_tools_left_out_of_the_check_are_disabled_and_compared() {
        let base = parse_base_tasks(
            &yaml_serde::from_str(
                "tools:\n  eslint:\n    check: false\n  prettier:\n    check: false\n  ruff:\n    enabled: true\n  tilde:\n    enabled: false\n",
            )
            .unwrap(),
        )
        .unwrap();
        let validation = assess(
            &report(vec![result(Status::Passed)], None),
            &args(&[]),
            &tool_config(),
            Some(&base),
        );
        let disabled: Vec<_> = validation
            .disabled
            .iter()
            .map(|tool| (tool.id.as_str(), tool.reason.as_str(), tool.newly_disabled))
            .collect();
        assert_eq!(
            disabled,
            [
                // Out of the check at the base too.
                ("tools.eslint", "format only", Some(false)),
                // Moving from `check: false` to `enabled: false` adds nothing new.
                ("tools.prettier", "replaced", Some(false)),
                // Checked at the base, out of the check now.
                ("tools.ruff", "format only", Some(true)),
                // Already disabled at the base.
                ("tools.tilde", "both", Some(false)),
                // Absent at the base, so it was checked there.
                ("tools.tsc", "checked elsewhere", Some(true)),
            ]
        );
        assert!(validation.complete);
        let text = render(&validation, true);
        assert!(
            text.contains("- Disabled: `tools.ruff` [newly disabled] (`format only`)"),
            "{text}"
        );
        assert!(
            text.contains("- Disabled: `tools.eslint` (`format only`)"),
            "{text}"
        );

        let unknown = assess(&report(Vec::new(), None), &args(&[]), &tool_config(), None);
        assert_eq!(unknown.disabled.len(), 5);
        assert!(
            unknown
                .disabled
                .iter()
                .all(|tool| tool.newly_disabled.is_none())
        );
    }

    #[test]
    fn base_tools_are_active_only_when_enabled_and_checked() {
        let tools = parse_base_tasks(
            &yaml_serde::from_str(
                "tools:\n  a: {}\n  b:\n    check: false\n  c:\n    enabled: false\n  d:\n    check: true\n    enabled: true\n  e:\n    enabled: true\n    check: false\ntasks:\n  check:\n    command: make\n",
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(tools.get("tools.a"), Some(&true));
        assert_eq!(tools.get("tools.b"), Some(&false));
        assert_eq!(tools.get("tools.c"), Some(&false));
        assert_eq!(tools.get("tools.d"), Some(&true));
        assert_eq!(tools.get("tools.e"), Some(&false));
        // `check` only applies to tools; a task named `check` stays enabled.
        assert_eq!(tools.get("check"), Some(&true));
    }

    #[test]
    fn json_omits_empty_sections_and_reports_partial_coverage() {
        let validation = assess(
            &report(vec![result(Status::Passed)], None),
            &args(&["--quick"]),
            &Config::default(),
            None,
        );
        let value = serde_json::to_value(&validation).unwrap();
        assert_eq!(value["coverage"], "quick");
        assert_eq!(value["complete"], false);
        assert_eq!(value["next_command"], "quality check");
        assert!(value.get("disabled").is_none());
        assert!(render(&validation, false).contains("  Next: quality check"));
    }

    #[test]
    fn bounded_text_is_one_short_line() {
        assert_eq!(bounded("a\u{1b}[2J\n b"), "a [2J b");
        assert_eq!(bounded(&"x".repeat(500)).chars().count(), TEXT_LIMIT);
    }

    #[test]
    fn base_tasks_default_to_enabled() {
        let tasks = parse_base_tasks(&yaml_serde::from_str(
            "version: 1\ntasks:\n  a:\n    command: make\n  b:\n    command: make\n    enabled: false\n",
        ).unwrap()).unwrap();
        assert_eq!(tasks.get("a"), Some(&true));
        assert_eq!(tasks.get("b"), Some(&false));
        assert!(parse_base_tasks(&yaml_serde::from_str("tasks: {1: off}").unwrap()).is_none());
    }
}
