//! Which pull request workflow commands the local hook steps cover.

use std::ffi::OsStr;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;

use super::step::{command_display, step_name};
use crate::cli::CiOutputFormat;
use crate::config::{Config, HookStepConfig};

/// The version of the `quality ci plan` report. Version 2 requires `ok`.
const PLAN_SCHEMA_VERSION: u8 = 2;

#[derive(Clone, Debug, Serialize)]
pub struct LocalCiPlan {
    pub schema_version: u8,
    pub hook: String,
    pub local_steps: Vec<LocalStepPlan>,
    pub workflow_steps: Vec<WorkflowStepPlan>,
    pub summary: PlanSummary,
}

#[derive(Clone, Debug, Serialize)]
pub struct LocalStepPlan {
    pub number: usize,
    pub name: String,
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covers: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct WorkflowStepPlan {
    pub workflow: String,
    pub job: String,
    pub name: String,
    pub status: WorkflowStepStatus,
    pub detail: String,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStepStatus {
    Covered,
    GithubOnly,
    Uncovered,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct PlanSummary {
    pub local_steps: usize,
    pub covered: usize,
    pub github_only: usize,
    pub uncovered: usize,
}

pub fn plan(root: &Path, config: &Config, hook_name: &str) -> Result<LocalCiPlan> {
    let hook = config
        .hooks
        .get(hook_name)
        .with_context(|| format!("hook `{hook_name}` is not configured in quality.yml"))?;
    let local_steps = hook
        .steps
        .iter()
        .enumerate()
        .map(|(index, step)| LocalStepPlan {
            number: index + 1,
            name: step_name(step),
            command: command_display(step, &[]),
            working_directory: step
                .working_directory
                .as_ref()
                .map(|path| path.display().to_string()),
            covers: step.covers.clone(),
        })
        .collect::<Vec<_>>();
    let workflow_steps = inspect_pull_request_workflows(root, &hook.steps)?;
    let summary = PlanSummary {
        local_steps: local_steps.len(),
        covered: workflow_steps
            .iter()
            .filter(|step| matches!(step.status, WorkflowStepStatus::Covered))
            .count(),
        github_only: workflow_steps
            .iter()
            .filter(|step| matches!(step.status, WorkflowStepStatus::GithubOnly))
            .count(),
        uncovered: workflow_steps
            .iter()
            .filter(|step| matches!(step.status, WorkflowStepStatus::Uncovered))
            .count(),
    };
    Ok(LocalCiPlan {
        schema_version: PLAN_SCHEMA_VERSION,
        hook: hook_name.to_owned(),
        local_steps,
        workflow_steps,
        summary,
    })
}

pub fn print_plan(plan: &LocalCiPlan, format: CiOutputFormat, ok: bool) -> Result<()> {
    match format {
        CiOutputFormat::Json => println!(
            "{}",
            serde_json::to_string_pretty(&crate::output::Outcome::new(ok, plan))?
        ),
        CiOutputFormat::Pretty => {
            println!("Local CI plan ({})", plan.hook);
            println!();
            println!("Local gate:");
            for step in &plan.local_steps {
                println!("  {}. {}", step.number, step.name);
                println!("     {}", step.command);
                for covered in &step.covers {
                    println!("     covers: {covered}");
                }
            }
            if plan.workflow_steps.is_empty() {
                println!();
                println!("No pull-request workflow steps were found.");
            } else {
                println!();
                println!("Pull-request workflow coverage:");
                let term = crate::term::terminal();
                for step in &plan.workflow_steps {
                    let marker = term.mark(match step.status {
                        WorkflowStepStatus::Covered => crate::term::Mark::Pass,
                        WorkflowStepStatus::GithubOnly => crate::term::Mark::Skip,
                        WorkflowStepStatus::Uncovered => crate::term::Mark::Warn,
                    });
                    println!(
                        "  {marker} {} / {} / {} — {}",
                        step.workflow, step.job, step.name, step.detail
                    );
                }
            }
            println!();
            println!(
                "{} covered · {} GitHub-only · {} uncovered · {}",
                plan.summary.covered,
                plan.summary.github_only,
                plan.summary.uncovered,
                crate::term::plural(plan.summary.local_steps, "local step")
            );
        }
    }
    Ok(())
}

fn inspect_pull_request_workflows(
    root: &Path,
    local_steps: &[HookStepConfig],
) -> Result<Vec<WorkflowStepPlan>> {
    let directory = root.join(".github/workflows");
    if !directory.is_dir() {
        return Ok(Vec::new());
    }
    let mut paths = fs::read_dir(&directory)
        .with_context(|| format!("could not read {}", directory.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            matches!(
                path.extension().and_then(OsStr::to_str),
                Some("yml" | "yaml")
            )
        })
        .collect::<Vec<_>>();
    paths.sort();

    let mut results = Vec::new();
    for path in paths {
        let text = fs::read_to_string(&path)
            .with_context(|| format!("could not read {}", path.display()))?;
        let value: yaml_serde::Value = yaml_serde::from_str(&text)
            .with_context(|| format!("invalid workflow in {}", path.display()))?;
        if !has_pull_request_trigger(&value) {
            continue;
        }
        let workflow_env = mapping_value(&value, "env");
        let workflow_defaults = run_defaults(&value);
        let workflow = path
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or("workflow")
            .to_owned();
        let Some(jobs) = mapping_value(&value, "jobs").and_then(yaml_serde::Value::as_mapping)
        else {
            continue;
        };
        for (job_id, job) in jobs {
            let job_name = job_id.as_str().unwrap_or("job").to_owned();
            if let Some(reusable) = mapping_value(job, "uses").and_then(yaml_serde::Value::as_str) {
                results.push(WorkflowStepPlan {
                    workflow: workflow.clone(),
                    job: job_name,
                    name: "Reusable workflow".to_owned(),
                    status: WorkflowStepStatus::GithubOnly,
                    detail: format!("uses {reusable}"),
                });
                continue;
            }
            let Some(steps) = mapping_value(job, "steps").and_then(yaml_serde::Value::as_sequence)
            else {
                continue;
            };
            let job_context = github_only_job_reason(job);
            let job_env = mapping_value(job, "env");
            let job_defaults = run_defaults(job);
            for (step_index, step) in steps.iter().enumerate() {
                let name = mapping_value(step, "name")
                    .and_then(yaml_serde::Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Step {}", step_index + 1));
                if let Some(action) =
                    mapping_value(step, "uses").and_then(yaml_serde::Value::as_str)
                {
                    results.push(WorkflowStepPlan {
                        workflow: workflow.clone(),
                        job: job_name.clone(),
                        name,
                        status: WorkflowStepStatus::GithubOnly,
                        detail: format!("GitHub-hosted action: {action}"),
                    });
                    continue;
                }
                let Some(run) = mapping_value(step, "run").and_then(yaml_serde::Value::as_str)
                else {
                    continue;
                };
                let conditional = mapping_value(step, "if").is_some_and(condition_requires_github);
                if conditional || run.contains("${{") {
                    results.push(WorkflowStepPlan {
                        workflow: workflow.clone(),
                        job: job_name.clone(),
                        name,
                        status: WorkflowStepStatus::GithubOnly,
                        detail: "requires GitHub context or condition".to_owned(),
                    });
                    continue;
                }
                if let Some(reason) = job_context {
                    results.push(WorkflowStepPlan {
                        workflow: workflow.clone(),
                        job: job_name.clone(),
                        name,
                        status: WorkflowStepStatus::GithubOnly,
                        detail: reason.to_owned(),
                    });
                    continue;
                }
                let step_env = mapping_value(step, "env");
                let shell = mapping_value(step, "shell")
                    .and_then(yaml_serde::Value::as_str)
                    .or_else(|| defaults_value(job_defaults, "shell"))
                    .or_else(|| defaults_value(workflow_defaults, "shell"));
                if let Some((status, detail)) =
                    execution_context_reason(workflow_env, job_env, step_env, shell)
                {
                    results.push(WorkflowStepPlan {
                        workflow: workflow.clone(),
                        job: job_name.clone(),
                        name,
                        status,
                        detail,
                    });
                    continue;
                }
                if environment_setup_command(run) {
                    results.push(WorkflowStepPlan {
                        workflow: workflow.clone(),
                        job: job_name.clone(),
                        name,
                        status: WorkflowStepStatus::GithubOnly,
                        detail: "hosted-runner environment setup".to_owned(),
                    });
                    continue;
                }
                let workflow_directory = mapping_value(step, "working-directory")
                    .and_then(yaml_serde::Value::as_str)
                    .or_else(|| defaults_value(job_defaults, "working-directory"))
                    .or_else(|| defaults_value(workflow_defaults, "working-directory"));
                if workflow_directory.is_some_and(|directory| directory.contains("${{")) {
                    results.push(WorkflowStepPlan {
                        workflow: workflow.clone(),
                        job: job_name.clone(),
                        name,
                        status: WorkflowStepStatus::GithubOnly,
                        detail: "working directory requires GitHub context".to_owned(),
                    });
                    continue;
                }
                let covered = local_steps.iter().any(|local| {
                    (normalize_command(run) == normalize_command(&command_display(local, &[]))
                        || local
                            .covers
                            .iter()
                            .any(|command| normalize_command(run) == normalize_command(command)))
                        && local
                            .working_directory
                            .as_ref()
                            .and_then(|path| path.to_str())
                            == workflow_directory
                });
                results.push(WorkflowStepPlan {
                    workflow: workflow.clone(),
                    job: job_name.clone(),
                    name,
                    status: if covered {
                        WorkflowStepStatus::Covered
                    } else {
                        WorkflowStepStatus::Uncovered
                    },
                    detail: if covered {
                        "matches the local gate".to_owned()
                    } else {
                        "localizable command is not in the selected hook".to_owned()
                    },
                });
            }
        }
    }
    Ok(results)
}

fn run_defaults(value: &yaml_serde::Value) -> Option<&yaml_serde::Value> {
    mapping_value(value, "defaults").and_then(|defaults| mapping_value(defaults, "run"))
}

fn defaults_value<'a>(defaults: Option<&'a yaml_serde::Value>, key: &str) -> Option<&'a str> {
    defaults
        .and_then(|value| mapping_value(value, key))
        .and_then(yaml_serde::Value::as_str)
}

fn execution_context_reason(
    workflow_env: Option<&yaml_serde::Value>,
    job_env: Option<&yaml_serde::Value>,
    step_env: Option<&yaml_serde::Value>,
    shell: Option<&str>,
) -> Option<(WorkflowStepStatus, String)> {
    let environments = [workflow_env, job_env, step_env]
        .into_iter()
        .flatten()
        .filter(|value| context_value_present(value))
        .collect::<Vec<_>>();
    if !environments.is_empty() {
        let github_context = environments.iter().any(|value| contains_expression(value));
        return Some((
            if github_context {
                WorkflowStepStatus::GithubOnly
            } else {
                WorkflowStepStatus::Uncovered
            },
            if github_context {
                "environment requires GitHub context".to_owned()
            } else {
                "workflow environment is not represented by the local hook".to_owned()
            },
        ));
    }
    shell.map(|shell| {
        if shell.contains("${{") {
            (
                WorkflowStepStatus::GithubOnly,
                "shell requires GitHub context".to_owned(),
            )
        } else {
            (
                WorkflowStepStatus::Uncovered,
                "workflow shell is not represented by the local hook".to_owned(),
            )
        }
    })
}

fn context_value_present(value: &yaml_serde::Value) -> bool {
    match value {
        yaml_serde::Value::Null => false,
        yaml_serde::Value::String(text) => !text.is_empty(),
        yaml_serde::Value::Sequence(values) => !values.is_empty(),
        yaml_serde::Value::Mapping(values) => !values.is_empty(),
        yaml_serde::Value::Tagged(tagged) => context_value_present(&tagged.value),
        _ => true,
    }
}

fn condition_requires_github(value: &yaml_serde::Value) -> bool {
    match value {
        yaml_serde::Value::Bool(true) => false,
        yaml_serde::Value::String(condition) => !matches!(condition.trim(), "true" | "${{ true }}"),
        yaml_serde::Value::Tagged(tagged) => condition_requires_github(&tagged.value),
        _ => true,
    }
}

fn contains_expression(value: &yaml_serde::Value) -> bool {
    match value {
        yaml_serde::Value::String(text) => text.contains("${{"),
        yaml_serde::Value::Sequence(values) => values.iter().any(contains_expression),
        yaml_serde::Value::Mapping(values) => values
            .iter()
            .any(|(key, value)| contains_expression(key) || contains_expression(value)),
        yaml_serde::Value::Tagged(tagged) => contains_expression(&tagged.value),
        _ => false,
    }
}

fn github_only_job_reason(job: &yaml_serde::Value) -> Option<&'static str> {
    if mapping_value(job, "strategy").is_some() {
        return Some("job uses a GitHub matrix strategy");
    }
    if mapping_value(job, "services").is_some() {
        return Some("job uses GitHub service containers");
    }
    if mapping_value(job, "container").is_some() {
        return Some("job uses a GitHub job container");
    }
    if mapping_value(job, "if").is_some_and(condition_requires_github)
        || mapping_value(job, "runs-on").is_some_and(contains_expression)
    {
        return Some("job requires GitHub context or conditions");
    }
    if let Some(runner) = mapping_value(job, "runs-on") {
        match runner_operating_system_value(runner) {
            Some(runner_os) if runner_os != std::env::consts::OS => {
                return Some("job uses a different runner operating system");
            }
            None => return Some("job runner operating system cannot be determined"),
            Some(_) => {}
        }
    }
    None
}

fn runner_operating_system_value(value: &yaml_serde::Value) -> Option<&'static str> {
    match value {
        yaml_serde::Value::String(label) => runner_operating_system(label),
        yaml_serde::Value::Sequence(labels) => {
            labels.iter().find_map(runner_operating_system_value)
        }
        yaml_serde::Value::Mapping(values) => values.iter().find_map(|(key, value)| {
            (key.as_str() == Some("labels"))
                .then(|| runner_operating_system_value(value))
                .flatten()
        }),
        yaml_serde::Value::Tagged(tagged) => runner_operating_system_value(&tagged.value),
        _ => None,
    }
}

fn runner_operating_system(label: &str) -> Option<&'static str> {
    let label = label.to_ascii_lowercase();
    if label == "linux" || label == "ubuntu" || label.starts_with("ubuntu-") {
        Some("linux")
    } else if label == "macos" || label.starts_with("macos-") || label.starts_with("xcode-") {
        Some("macos")
    } else if label == "windows" || label.starts_with("windows-") {
        Some("windows")
    } else {
        None
    }
}

fn environment_setup_command(command: &str) -> bool {
    let normalized = normalize_command(command);
    if normalized
        .chars()
        .any(|character| matches!(character, '&' | '|' | ';' | '`'))
        || normalized.contains("$(")
    {
        return false;
    }
    normalized
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .all(setup_command_fragment)
}

fn setup_command_fragment(command: &str) -> bool {
    [
        "pnpm install",
        "npm ci",
        "npm install",
        "yarn install",
        "bun install",
        "brew install",
        "rustup component add",
    ]
    .iter()
    .any(|prefix| command_starts_with_invocation(command, prefix))
        || go_tool_install_command(command)
        || writes_github_environment_file(command)
}

fn command_starts_with_invocation(command: &str, invocation: &str) -> bool {
    command
        .strip_prefix(invocation)
        .is_some_and(|remainder| remainder.is_empty() || remainder.starts_with(char::is_whitespace))
}

fn go_tool_install_command(command: &str) -> bool {
    command_starts_with_invocation(command, "go install")
        .then(|| command.strip_prefix("go install"))
        .flatten()
        .and_then(|arguments| arguments.split_ascii_whitespace().next())
        .is_some_and(|target| target.contains('@') && !target.starts_with('.'))
}

fn writes_github_environment_file(command: &str) -> bool {
    [
        "$GITHUB_PATH",
        "$GITHUB_ENV",
        "$env:GITHUB_PATH",
        "$env:GITHUB_ENV",
    ]
    .iter()
    .any(|variable| has_shell_redirection_to(command, variable))
}

fn has_shell_redirection_to(command: &str, variable: &str) -> bool {
    let mut single_quoted = false;
    let mut double_quoted = false;
    let mut escaped = false;
    for (index, character) in command.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if !single_quoted => escaped = true,
            '\'' if !double_quoted => single_quoted = !single_quoted,
            '"' if !single_quoted => double_quoted = !double_quoted,
            '>' if !single_quoted
                && !double_quoted
                && redirection_target_matches(&command[index + 1..], variable) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn redirection_target_matches(remainder: &str, variable: &str) -> bool {
    let remainder = remainder
        .strip_prefix('>')
        .unwrap_or(remainder)
        .trim_start();
    if let Some(quoted) = remainder.strip_prefix('"') {
        return quoted
            .strip_prefix(variable)
            .is_some_and(|suffix| suffix.starts_with('"'));
    }
    if remainder.starts_with('\'') {
        return false;
    }
    remainder.strip_prefix(variable).is_some_and(|suffix| {
        suffix.is_empty()
            || suffix
                .chars()
                .next()
                .is_some_and(|character| character.is_whitespace() || ";&|".contains(character))
    })
}

fn has_pull_request_trigger(value: &yaml_serde::Value) -> bool {
    let Some(trigger) = mapping_value(value, "on") else {
        return false;
    };
    match trigger {
        yaml_serde::Value::String(name) => is_pull_request_event(name),
        yaml_serde::Value::Sequence(names) => names
            .iter()
            .filter_map(yaml_serde::Value::as_str)
            .any(is_pull_request_event),
        yaml_serde::Value::Mapping(events) => events
            .keys()
            .filter_map(yaml_serde::Value::as_str)
            .any(is_pull_request_event),
        _ => false,
    }
}

fn is_pull_request_event(event: &str) -> bool {
    matches!(event, "pull_request" | "pull_request_target")
}

fn mapping_value<'a>(value: &'a yaml_serde::Value, key: &str) -> Option<&'a yaml_serde::Value> {
    value
        .as_mapping()?
        .get(yaml_serde::Value::String(key.to_owned()))
}

fn normalize_command(command: &str) -> String {
    command.replace("\r\n", "\n").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_workflows_preserve_on_aliases_tags_and_expressions() {
        let workflow: yaml_serde::Value = yaml_serde::from_str(
            r#"on: [pull_request, workflow_dispatch]
env: &environment
  FLAG: 'on'
  VALUE: !context '${{ github.ref }}'
jobs:
  test:
    env: *environment
    runs-on: !runner [self-hosted, linux]
    steps:
      - run: |-
          pnpm check
          pnpm test
"#,
        )
        .unwrap();
        assert!(has_pull_request_trigger(&workflow));
        let job = mapping_value(mapping_value(&workflow, "jobs").unwrap(), "test").unwrap();
        let environment = mapping_value(job, "env").unwrap();
        assert!(contains_expression(environment));
        assert_eq!(
            mapping_value(environment, "FLAG").unwrap().as_str(),
            Some("on")
        );
        assert_eq!(
            runner_operating_system_value(mapping_value(job, "runs-on").unwrap()),
            Some("linux")
        );
        let steps = mapping_value(job, "steps").unwrap().as_sequence().unwrap();
        assert_eq!(
            mapping_value(&steps[0], "run").unwrap().as_str(),
            Some("pnpm check\npnpm test")
        );
    }

    #[test]
    fn identifies_hosted_runner_setup_commands() {
        assert!(environment_setup_command("pnpm install --frozen-lockfile"));
        assert!(environment_setup_command(
            "go install example.test/tool@v1\necho bin >> $GITHUB_PATH"
        ));
        assert!(!environment_setup_command(
            "pnpm install --frozen-lockfile && pnpm test"
        ));
        assert!(!environment_setup_command(
            "pnpm install --frozen-lockfile & pnpm test"
        ));
        assert!(!environment_setup_command("pnpm install\npnpm test"));
        assert!(!environment_setup_command("pnpm run check"));
        assert!(!environment_setup_command("go install ./..."));
        assert!(!environment_setup_command("npm install-test"));
        assert!(!environment_setup_command(
            "grep '$GITHUB_ENV' scripts/setup.sh"
        ));
        assert!(!environment_setup_command(
            "grep '>> $GITHUB_ENV' scripts/setup.sh"
        ));
        assert!(environment_setup_command("echo bin >> \"$GITHUB_PATH\""));
        assert!(!environment_setup_command("echo bin >> '$GITHUB_PATH'"));
    }

    #[test]
    fn command_normalization_preserves_semantic_whitespace() {
        assert_ne!(
            normalize_command(r#"printf "a  b""#),
            normalize_command(r#"printf "a b""#)
        );
        assert_eq!(normalize_command("pnpm run check\r\n"), "pnpm run check");
    }

    #[test]
    fn runner_labels_map_to_their_operating_system() {
        assert_eq!(runner_operating_system("ubuntu-22.04"), Some("linux"));
        assert_eq!(runner_operating_system("macos-latest"), Some("macos"));
        assert_eq!(runner_operating_system("xcode-27"), Some("macos"));
        assert_eq!(runner_operating_system("windows-2022"), Some("windows"));
        assert_eq!(runner_operating_system("self-hosted"), None);
        let labels =
            yaml_serde::from_str::<yaml_serde::Value>("[self-hosted, windows, x64]").unwrap();
        assert_eq!(runner_operating_system_value(&labels), Some("windows"));
        let expression =
            yaml_serde::from_str::<yaml_serde::Value>(r#"[self-hosted, "${{ vars.RUNNER_OS }}"]"#)
                .unwrap();
        assert!(contains_expression(&expression));
        let mapped = yaml_serde::from_str::<yaml_serde::Value>(
            "{ group: hosted, labels: [self-hosted, windows-2022] }",
        )
        .unwrap();
        assert_eq!(runner_operating_system_value(&mapped), Some("windows"));
        assert_eq!(
            runner_operating_system_value(&yaml_serde::Value::String("self-hosted".to_owned())),
            None
        );
        let self_hosted_job = yaml_serde::from_str::<yaml_serde::Value>(
            "runs-on: self-hosted\nsteps:\n  - run: pnpm test\n",
        )
        .unwrap();
        assert_eq!(
            github_only_job_reason(&self_hosted_job),
            Some("job runner operating system cannot be determined")
        );
    }

    #[test]
    fn literal_true_conditions_do_not_require_github_context() {
        assert!(!condition_requires_github(&yaml_serde::Value::Bool(true)));
        assert!(!condition_requires_github(&yaml_serde::Value::String(
            "${{ true }}".to_owned()
        )));
        assert!(condition_requires_github(&yaml_serde::Value::Bool(false)));
        assert!(condition_requires_github(&yaml_serde::Value::String(
            "github.ref == 'refs/heads/main'".to_owned()
        )));
    }
}
