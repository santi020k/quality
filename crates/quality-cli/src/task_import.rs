//! Splits a serial package script into Quality tasks.
//!
//! A gate imported as one `pnpm run verify` task is a single opaque process, so
//! nothing in it runs in parallel or is cached. This module reads a script that
//! is a pure `&&` chain (or an `npm-run-all` list) and proposes one task per
//! step. Steps keep their original order through `depends_on` unless the caller
//! marks them independent. Automatic imports split calls to named scripts and
//! keep each script's command and package-manager environment intact.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::cli::GateProfile;
use crate::config::{Config, DiagnosticParser, TaskConfig};
use crate::project::Project;

type Scripts = serde_json::Map<String, serde_json::Value>;

const MAX_DEPTH: usize = 8;
const PACKAGE_MANAGERS: &[&str] = &["pnpm", "npm", "yarn", "bun", "npx", "pnpx", "bunx"];
/// Package-manager commands that a same-named script does not replace.
const MANAGER_BUILTINS: &[&str] = &[
    "add", "audit", "bin", "cache", "config", "create", "dedupe", "deploy", "dlx", "env", "exec",
    "fetch", "help", "i", "import", "info", "init", "install", "licenses", "link", "list", "ls",
    "outdated", "pack", "patch", "prune", "publish", "rebuild", "remove", "root", "run", "setup",
    "store", "unlink", "up", "update", "upgrade", "why", "x",
];
/// Bun runs its own test runner and bundler for `bun test` and `bun build`;
/// only `bun run <name>` reaches a script with one of these names.
const BUN_BUILTINS: &[&str] = &["a", "build", "patch-commit", "pm", "repl", "rm", "test"];
/// Yarn keeps these commands even when a script has the same name.
const YARN_BUILTINS: &[&str] = &[
    "autoclean",
    "check",
    "constraints",
    "explain",
    "generate-lock-entry",
    "global",
    "login",
    "logout",
    "node",
    "npm",
    "owner",
    "plugin",
    "policies",
    "set",
    "tag",
    "team",
    "unplug",
    "upgrade-interactive",
    "version",
    "versions",
    "workspace",
    "workspaces",
];
const PNPM_BUILTINS: &[&str] = &[
    "cat-file",
    "cat-index",
    "doctor",
    "find-hash",
    "install-test",
    "it",
    "ln",
    "patch-commit",
    "patch-remove",
    "rm",
    "self-update",
    "server",
    "un",
    "uninstall",
    "view",
];

/// Whether `<manager> <name>` runs the manager's own command rather than the
/// package script called `name`.
pub(crate) fn manager_builtin(manager: &str, name: &str) -> bool {
    let own: &[&str] = match manager {
        "bun" => BUN_BUILTINS,
        "yarn" => YARN_BUILTINS,
        "pnpm" => PNPM_BUILTINS,
        _ => &[],
    };
    MANAGER_BUILTINS.contains(&name) || own.contains(&name)
}

/// One command of the original script, exactly as tokenized.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Step {
    tokens: Vec<String>,
}

/// Steps that may run together; every stage waits for the one before it.
type Stage = Vec<Step>;

#[derive(Clone, Debug, serde::Serialize)]
pub struct PlannedTask {
    pub id: String,
    pub source: String,
    pub task: TaskConfig,
    /// Why the step is free of the original order, when it is.
    pub independent: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ImportPlan {
    pub script: String,
    pub manager: String,
    pub tasks: Vec<PlannedTask>,
    /// The single-process task this import supersedes, when one exists.
    pub replaces: Option<String>,
    /// Tasks created by `init` that a nested expansion replaces with their steps.
    inlined: BTreeSet<String>,
    runs_outside_scripts: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ImportOptions {
    pub script: Option<String>,
    pub gate: GateProfile,
    pub independent: Vec<String>,
    pub independent_known: bool,
}

pub fn plan(project: &Project, config: &Config, options: &ImportOptions) -> Result<ImportPlan> {
    plan_tasks(project, config, options, false)
}

pub(crate) fn plan_repository_gate(
    project: &Project,
    config: &Config,
    gate: GateProfile,
) -> Result<ImportPlan> {
    let options = ImportOptions {
        gate,
        ..ImportOptions::default()
    };
    plan_tasks(project, config, &options, true)
}

fn plan_tasks(
    project: &Project,
    config: &Config,
    options: &ImportOptions,
    package_scripts_only: bool,
) -> Result<ImportPlan> {
    let path = project.root.join("package.json");
    let text =
        fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))?;
    let manifest: serde_json::Value = serde_json::from_str(&text)
        .with_context(|| format!("invalid JSON in {}", path.display()))?;
    let scripts = manifest
        .get("scripts")
        .and_then(serde_json::Value::as_object)
        .context("package.json declares no scripts")?;
    let manager = crate::config::package_manager(project, &manifest).to_owned();
    let script = match &options.script {
        Some(script) => {
            if crate::config::script_invokes_quality(scripts, script) {
                bail!(
                    "`{script}` invokes `quality check`; importing it would run the same gate recursively. Import the underlying checks instead."
                );
            }
            script.clone()
        }
        None => crate::config::gate_script(scripts, options.gate)
            .context(
                "no repository gate script was detected; name the script to import, for example `quality tasks import verify`",
            )?
            .to_owned(),
    };
    let command = scripts
        .get(&script)
        .and_then(serde_json::Value::as_str)
        .with_context(|| format!("package.json has no `{script}` script"))?;
    if let Some(hook) = lifecycle_hook(scripts, &script) {
        bail!(
            "`{script}` has a `{hook}` lifecycle script; importing its steps would drop that script, so it is left unchanged"
        );
    }

    let steps =
        split_chain(command).with_context(|| format!("`{script}` cannot be split safely"))?;
    let named = steps
        .iter()
        .all(|step| invoked_script(scripts, &step.tokens).is_some());
    if package_scripts_only && !named {
        bail!("`{script}` contains commands outside named package scripts");
    }
    // Reconstruct the shallow split that init and presets write. An explicit
    // import may expand one of those tasks into several differently named ones.
    let initial = if !package_scripts_only && named && steps.len() > 1 && !config.tasks.is_empty() {
        plan_steps(
            project,
            config,
            scripts,
            &manager,
            steps.iter().cloned().map(|step| vec![step]),
            &ImportOptions::default(),
        )?
    } else {
        Vec::new()
    };
    let stages = if package_scripts_only {
        steps.into_iter().map(|step| vec![step]).collect()
    } else {
        expand(project, scripts, &manager, steps, &mut vec![script.clone()])
            .with_context(|| format!("`{script}` cannot be split safely"))?
    };
    let total: usize = stages.iter().map(Vec::len).sum();
    if total < 2 {
        bail!("`{script}` runs a single command; there is nothing to split");
    }
    let runs_outside_scripts = stages
        .iter()
        .flatten()
        .any(|step| invoked_script(scripts, &step.tokens).is_none());

    let replaces = config
        .tasks
        .iter()
        .find(|(_, task)| replaceable_wrapper(task, &manager, &script))
        .map(|(id, _)| id.clone());
    if let Some(replaced) = &replaces
        && let Some((consumer, _)) = config
            .tasks
            .iter()
            .find(|(_, task)| task.depends_on.contains(replaced))
    {
        bail!(
            "`{consumer}` depends on `{replaced}`; importing would replace that prerequisite. Update the dependency before importing `{script}`."
        );
    }
    let tasks = plan_steps(project, config, scripts, &manager, stages, options)?;
    let inlined = inlined_tasks(config, &initial, &tasks)?;
    Ok(ImportPlan {
        script,
        manager,
        tasks,
        replaces,
        inlined,
        runs_outside_scripts,
    })
}

fn plan_steps(
    project: &Project,
    config: &Config,
    scripts: &Scripts,
    manager: &str,
    stages: impl IntoIterator<Item = Stage>,
    options: &ImportOptions,
) -> Result<Vec<PlannedTask>> {
    let mut reserved: BTreeSet<String> = crate::tools::catalog()
        .into_iter()
        .map(|tool| tool.id.to_owned())
        .chain(config.migrated_custom.iter().cloned())
        .collect();

    let mut tasks: Vec<PlannedTask> = Vec::new();
    // The latest stage that can write. Later steps wait for it; read-only steps
    // never join it, so nothing has to wait for them.
    let mut previous: Vec<String> = Vec::new();
    for stage in stages {
        let mut current = Vec::new();
        for step in stage {
            let id = unique_id(&step_id(&step.tokens), &mut reserved);
            let marked = options.independent.contains(&id);
            let independent = if marked {
                Some("marked independent".to_owned())
            } else if options.independent_known {
                known_independent(scripts, &step.tokens, 0)
                    .map(|kind| format!("known read-only {kind}"))
            } else {
                None
            };
            let (command, args) = task_command(project, manager, &step.tokens)?;
            if independent.is_none() {
                current.push(id.clone());
            }
            // A known read-only step still reads what an earlier step wrote:
            // `codegen && tsc --noEmit` must not type-check stale sources. Only
            // a step the caller marks independent leaves the order entirely.
            let depends_on = if marked { Vec::new() } else { previous.clone() };
            tasks.push(PlannedTask {
                source: render_tokens(&step.tokens),
                task: TaskConfig {
                    command,
                    args,
                    depends_on,
                    ..TaskConfig::default()
                },
                id,
                independent,
            });
        }
        if !current.is_empty() {
            previous = current;
        }
    }
    let known: BTreeSet<&str> = tasks.iter().map(|task| task.id.as_str()).collect();
    if let Some(unknown) = options
        .independent
        .iter()
        .find(|id| !known.contains(id.as_str()))
    {
        bail!(
            "`--independent {unknown}` does not name a step; steps are: {}",
            tasks
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(tasks)
}

/// Whether `task` is a plain root wrapper for `script` that importing may
/// replace. The imported script belongs to the root manifest; a matching
/// command in another workspace is a different gate. Splitting a customized
/// task must not discard its execution, selection, or format and fix policy,
/// so such a task is kept for explicit reconciliation. The destructuring is
/// exhaustive: a new task field must be classified here before it compiles.
fn replaceable_wrapper(task: &TaskConfig, manager: &str, script: &str) -> bool {
    let TaskConfig {
        outputs,
        requires_files,
        // Display-only metadata does not change what the gate runs.
        name: _,
        install_hint: _,
        command,
        args,
        working_directory: _,
        env,
        required,
        extensions,
        config_files,
        parser,
        timeout_seconds,
        max_output_bytes,
        depends_on,
        inputs,
        cache,
        enabled,
        file_mode,
        format_check_args,
        format_args,
        fix_args,
    } = task;
    command.as_os_str() == manager
        && args.len() == 2
        && args[0] == "run"
        && args[1] == script
        && runs_at_root(task)
        && *required
        && *enabled
        && *parser == DiagnosticParser::Generic
        && timeout_seconds.is_none()
        && max_output_bytes.is_none()
        && depends_on.is_empty()
        && extensions.is_empty()
        && config_files.is_empty()
        && inputs.is_empty()
        && outputs.is_empty()
        && requires_files.is_empty()
        && env.is_empty()
        && cache.is_none()
        && file_mode.is_none()
        && format_check_args.is_none()
        && format_args.is_none()
        && fix_args.is_none()
}

fn runs_at_root(task: &TaskConfig) -> bool {
    task.working_directory.as_ref().is_none_or(|directory| {
        directory
            .components()
            .all(|component| matches!(component, std::path::Component::CurDir))
    })
}

/// Only remove wrappers from an intact generated chain. A renamed, edited,
/// or externally referenced task needs a human decision about its replacement.
fn inlined_tasks(
    config: &Config,
    initial: &[PlannedTask],
    expanded: &[PlannedTask],
) -> Result<BTreeSet<String>> {
    let next: BTreeMap<_, _> = expanded.iter().map(|task| (&task.id, &task.task)).collect();
    let inlined: BTreeSet<_> = initial
        .iter()
        // A nested step can normalize to the same ID as its wrapper.
        .filter(|task| {
            next.get(&task.id)
                .is_none_or(|step| step.command != task.task.command || step.args != task.task.args)
        })
        .filter(|task| {
            config.tasks.values().any(|existing| {
                existing.command == task.task.command
                    && existing.args == task.task.args
                    && runs_at_root(existing)
            })
        })
        .map(|task| task.id.clone())
        .collect();
    if inlined.is_empty() {
        return Ok(inlined);
    }
    for original in initial {
        if config.tasks.get(&original.id) != Some(&original.task) {
            bail!(
                "task `{}` differs from the original gate split. Reconcile the tasks in quality.yml before importing nested scripts.",
                original.id
            );
        }
    }
    for (id, task) in &config.tasks {
        if initial.iter().any(|original| original.id == *id) {
            continue;
        }
        if next.contains_key(id) {
            bail!(
                "expanding the gate would overwrite unrelated task `{id}`. Rename that task before importing."
            );
        }
        if let Some(dependency) = task.depends_on.iter().find(|id| inlined.contains(*id)) {
            bail!(
                "`{id}` depends on `{dependency}`, which the import would expand. Update the dependency before importing."
            );
        }
    }
    Ok(inlined)
}

pub fn render(plan: &ImportPlan) -> String {
    let mut output = String::new();
    let _ = writeln!(
        output,
        "Import plan for `{} run {}`: {} tasks",
        plan.manager,
        plan.script,
        plan.tasks.len()
    );
    for (index, planned) in plan.tasks.iter().enumerate() {
        let _ = writeln!(output, "\n{:>3}. {}", index + 1, planned.id);
        let _ = writeln!(output, "     Step: {}", planned.source);
        let _ = writeln!(
            output,
            "     Runs: {} {}",
            planned.task.command.display(),
            render_tokens(&planned.task.args)
        );
        let _ = match (&planned.independent, planned.task.depends_on.is_empty()) {
            (Some(reason), true) => writeln!(output, "     Order: independent ({reason})"),
            (Some(reason), false) => writeln!(
                output,
                "     Order: after {} ({reason}; later steps do not wait for it)",
                planned.task.depends_on.join(", ")
            ),
            (None, true) => writeln!(output, "     Order: starts first"),
            (None, false) => writeln!(
                output,
                "     Order: after {}",
                planned.task.depends_on.join(", ")
            ),
        };
    }
    if let Some(replaced) = &plan.replaces {
        let _ = writeln!(output, "\nReplaces the single-process task `{replaced}`.");
    }
    for id in &plan.inlined {
        let _ = writeln!(
            output,
            "\nReplaces the generated task `{id}` with its steps."
        );
    }
    if plan.runs_outside_scripts {
        output.push_str(
            "\nSome tasks run outside the original package script. Keep the gate whole if those tasks depend on variables such as `npm_lifecycle_event`.\n",
        );
    }
    let ordered = plan
        .tasks
        .iter()
        .filter(|task| task.independent.is_none())
        .count();
    let _ = writeln!(
        output,
        "\n{} the script's order through `depends_on`; {} in parallel.",
        if ordered == 1 {
            "1 task keeps".to_owned()
        } else {
            format!("{ordered} tasks keep")
        },
        if plan.tasks.len() - ordered == 1 {
            "1 runs".to_owned()
        } else {
            format!("{} run", plan.tasks.len() - ordered)
        }
    );
    output.push_str(
        "Remove a `depends_on` entry only when that step does not need the earlier one's output.\n\
         Add `inputs` to a task to let `quality check` reuse its pass while those files are unchanged.\n",
    );
    output
}

/// The `tasks:` entries the plan writes, for previews.
pub fn render_tasks(plan: &ImportPlan) -> Result<String> {
    let tasks: BTreeMap<&str, &TaskConfig> = plan
        .tasks
        .iter()
        .map(|planned| (planned.id.as_str(), &planned.task))
        .collect();
    yaml_serde::to_string(&BTreeMap::from([("tasks", tasks)]))
        .context("could not serialize the planned tasks")
}

#[derive(Debug)]
pub struct Applied {
    pub path: PathBuf,
    /// Whether the file was edited in place, keeping comments and formatting.
    pub preserved: bool,
}

/// Writes the planned tasks into `quality.yml`. The existing text is edited in
/// place — replaced entries removed, new ones appended to the `tasks` block —
/// so comments, key order, and formatting elsewhere survive. The edit is used
/// only when it parses to exactly the intended configuration; otherwise the
/// file is rewritten from its parsed form, keeping the leading comment block.
pub fn apply(root: &Path, mut config: Config, plan: &ImportPlan, force: bool) -> Result<Applied> {
    if !force && !plan.inlined.is_empty() {
        bail!("expanding existing tasks requires --force; review the plan before replacing them");
    }
    let mut removed = plan.inlined.clone();
    for id in &removed {
        config.tasks.remove(id);
    }
    if let Some(replaced) = &plan.replaces {
        config.tasks.remove(replaced);
        removed.insert(replaced.clone());
    }
    for planned in &plan.tasks {
        if config.tasks.contains_key(&planned.id) {
            removed.insert(planned.id.clone());
        }
        if config.tasks.contains_key(&planned.id) && !force {
            bail!(
                "task `{}` already exists in quality.yml; pass --force to replace it",
                planned.id
            );
        }
        config
            .tasks
            .insert(planned.id.clone(), planned.task.clone());
    }
    config.validate()?;
    let path = root.join("quality.yml");
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let expected = serde_json::to_value(&config)?;
    let edited = edit_tasks_block(&existing, &removed, &plan.tasks).filter(|text| {
        // Compare effective configurations: `config` includes what `extends` gives, and the
        // tasks that a Quality 5 `custom` section still in the file loads as.
        Config::parse_effective(text, root)
            .and_then(|mut parsed| {
                parsed.absorb_legacy_custom()?;
                Ok(parsed)
            })
            .ok()
            .and_then(|parsed| serde_json::to_value(parsed).ok())
            .is_some_and(|parsed| parsed == expected)
    });
    if let Some(text) = edited {
        crate::atomic::write(&path, text.as_bytes())
            .with_context(|| format!("could not write {}", path.display()))?;
        return Ok(Applied {
            path,
            preserved: true,
        });
    }
    let mut text: String = existing
        .lines()
        .take_while(|line| line.starts_with('#'))
        .flat_map(|line| [line, "\n"])
        .collect();
    if text.is_empty() {
        text.push_str(
            "# yaml-language-server: $schema=https://quality.santi020k.com/quality.schema.json\n",
        );
    }
    text.push_str(&config.to_yaml()?);
    crate::atomic::write(&path, text.as_bytes())
        .with_context(|| format!("could not write {}", path.display()))?;
    Ok(Applied {
        path,
        preserved: false,
    })
}

fn indentation(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// Edits the top-level block-style `tasks:` mapping as text. Returns `None`
/// for layouts it does not understand (flow style, tabs, quoted keys, a
/// missing entry); the caller then falls back to rewriting the file.
fn edit_tasks_block(
    existing: &str,
    removed: &BTreeSet<String>,
    added: &[PlannedTask],
) -> Option<String> {
    if existing.trim().is_empty() {
        return None;
    }
    let mut lines: Vec<String> = existing.lines().map(str::to_owned).collect();
    let is_header = |line: &str| {
        line.strip_prefix("tasks:")
            .is_some_and(|rest| rest.trim().is_empty() || rest.trim_start().starts_with('#'))
    };
    let header = match lines.iter().position(|line| is_header(line)) {
        Some(index) => index,
        None => {
            // An inline or quoted `tasks` key cannot be edited as a block.
            if lines.iter().any(|line| {
                line.starts_with("tasks")
                    || line.starts_with("\"tasks")
                    || line.starts_with("'tasks")
            }) || !removed.is_empty()
            {
                return None;
            }
            lines.push("tasks:".to_owned());
            lines.len() - 1
        }
    };
    // The block runs to the last indented line before the next top-level key.
    let mut end = header + 1;
    for (index, line) in lines.iter().enumerate().skip(header + 1) {
        if line.starts_with('\t') {
            return None;
        }
        if is_blank(line) || line.starts_with('#') {
            continue;
        }
        if !line.starts_with(' ') {
            break;
        }
        end = index + 1;
    }
    let indent = lines[header + 1..end]
        .iter()
        .find(|line| !is_blank(line) && !line.trim_start().starts_with('#'))
        .map_or(2, |line| indentation(line));

    for id in removed {
        let start = (header + 1..end).find(|index| {
            let line = &lines[*index];
            indentation(line) == indent
                && line[indent..]
                    .strip_prefix(id.as_str())
                    .is_some_and(|rest| {
                        rest.strip_prefix(':').is_some_and(|rest| {
                            rest.trim().is_empty() || rest.trim_start().starts_with('#')
                        })
                    })
        })?;
        let stop = (start + 1..end)
            .find(|index| !is_blank(&lines[*index]) && indentation(&lines[*index]) <= indent)
            .unwrap_or(end);
        // Blank lines that separated the entry from the next one stay behind.
        let mut stop_trimmed = stop;
        while stop_trimmed > start + 1 && is_blank(&lines[stop_trimmed - 1]) && stop != end {
            stop_trimmed -= 1;
        }
        lines.drain(start..stop_trimmed);
        end -= stop_trimmed - start;
        // Do not leave two blank lines where the entry used to be.
        if start < end && is_blank(&lines[start]) && is_blank(&lines[start - 1]) {
            lines.remove(start);
            end -= 1;
        }
    }

    let mut insertion = Vec::new();
    for planned in added {
        let entry = yaml_serde::to_string(&BTreeMap::from([(&planned.id, &planned.task)])).ok()?;
        // The serializer nests by two spaces; follow the file's own step.
        insertion.extend(entry.lines().map(|line| {
            let depth = indentation(line) / 2;
            format!("{}{}", " ".repeat(indent * (depth + 1)), line.trim_start())
        }));
    }
    lines.splice(end..end, insertion);
    let mut text = lines.join("\n");
    text.push('\n');
    Some(text)
}

/// Expands a script into ordered stages, inlining nested serial scripts.
fn expand(
    project: &Project,
    scripts: &Scripts,
    manager: &str,
    steps: Vec<Step>,
    visiting: &mut Vec<String>,
) -> Result<Vec<Stage>> {
    let mut stages = Vec::new();
    for step in steps {
        if let Some((parallel, names)) = run_all_scripts(&step.tokens)
            && names.iter().all(|name| scripts.contains_key(name))
        {
            let steps: Vec<Step> = names
                .iter()
                .map(|name| Step {
                    tokens: vec![manager.to_owned(), "run".to_owned(), name.clone()],
                })
                .collect();
            if parallel {
                stages.push(steps);
            } else {
                for step in steps {
                    stages.extend(expand_step(project, scripts, manager, step, visiting)?);
                }
            }
            continue;
        }
        stages.extend(expand_step(project, scripts, manager, step, visiting)?);
    }
    Ok(stages)
}

/// Expands `<manager> run <script>` in place when that script is itself a safe chain
/// without lifecycle scripts; otherwise the step stays one task.
fn expand_step(
    project: &Project,
    scripts: &Scripts,
    manager: &str,
    step: Step,
    visiting: &mut Vec<String>,
) -> Result<Vec<Stage>> {
    let Some(name) = invoked_script(scripts, &step.tokens) else {
        task_command(project, manager, &step.tokens)?;
        return Ok(vec![vec![step]]);
    };
    if lifecycle_hook(scripts, name).is_some()
        || visiting.len() >= MAX_DEPTH
        || visiting.iter().any(|seen| seen == name)
    {
        return Ok(vec![vec![step]]);
    }
    let Some(command) = scripts.get(name).and_then(serde_json::Value::as_str) else {
        return Ok(vec![vec![step]]);
    };
    visiting.push(name.to_owned());
    let nested =
        split_chain(command).and_then(|steps| expand(project, scripts, manager, steps, visiting));
    visiting.pop();
    match nested {
        Ok(stages) if stages.iter().map(Vec::len).sum::<usize>() > 1 => Ok(stages),
        // A script that cannot be split safely keeps running as written.
        _ => Ok(vec![vec![step]]),
    }
}

fn lifecycle_hook(scripts: &Scripts, name: &str) -> Option<String> {
    ["pre", "post"]
        .into_iter()
        .map(|prefix| format!("{prefix}{name}"))
        .find(|hook| scripts.contains_key(hook))
}

/// The script a step runs when it is exactly `<manager> run <name>` or the
/// `<manager> <name>` shorthand, with no extra flags or arguments.
fn invoked_script<'a>(scripts: &Scripts, tokens: &'a [String]) -> Option<&'a str> {
    let name = match tokens {
        [manager, run, name]
            if matches!(manager.as_str(), "pnpm" | "npm" | "yarn" | "bun")
                && matches!(run.as_str(), "run" | "run-script") =>
        {
            name
        }
        [manager, name]
            if matches!(manager.as_str(), "pnpm" | "yarn" | "bun")
                && !manager_builtin(manager, name) =>
        {
            name
        }
        _ => return None,
    };
    (!name.starts_with('-') && scripts.contains_key(name)).then_some(name.as_str())
}

/// Recognizes `run-s a b`, `run-p a b`, and `npm-run-all [-s|-p] a b`. Returns
/// whether the listed scripts run in parallel. Other flags, glob patterns, and
/// scripts with arguments keep the step whole.
fn run_all_scripts(tokens: &[String]) -> Option<(bool, Vec<String>)> {
    let (command, rest) = tokens.split_first()?;
    let (mut parallel, mut flag_seen) = match command.as_str() {
        "run-s" => (false, true),
        "run-p" => (true, true),
        "npm-run-all" | "npm-run-all2" => (false, false),
        _ => return None,
    };
    let mut names = Vec::new();
    for token in rest {
        match token.as_str() {
            "-s" | "--serial" | "--sequential" | "-p" | "--parallel" => {
                if flag_seen || !names.is_empty() {
                    return None;
                }
                flag_seen = true;
                parallel = matches!(token.as_str(), "-p" | "--parallel");
            }
            name if name.starts_with('-') || name.contains(['*', ' ', '{', '}']) => return None,
            name => names.push(name.to_owned()),
        }
    }
    (!names.is_empty()).then_some((parallel, names))
}

/// Splits a script on top-level `&&`, refusing anything only a shell can run.
fn split_chain(command: &str) -> Result<Vec<Step>> {
    let mut steps = Vec::new();
    let mut tokens: Vec<String> = Vec::new();
    let mut token: Option<String> = None;
    let mut characters = command.chars().peekable();
    let finish_token = |token: &mut Option<String>, tokens: &mut Vec<String>| {
        if let Some(value) = token.take() {
            tokens.push(value);
        }
    };
    while let Some(character) = characters.next() {
        match character {
            '\'' => {
                let value = token.get_or_insert_with(String::new);
                loop {
                    match characters.next() {
                        Some('\'') => break,
                        Some(inner) => value.push(inner),
                        None => bail!("it has an unterminated quote"),
                    }
                }
            }
            '"' => {
                let value = token.get_or_insert_with(String::new);
                loop {
                    match characters.next() {
                        Some('"') => break,
                        Some(inner @ ('$' | '`' | '\\')) => {
                            bail!("it uses shell syntax `{inner}` inside double quotes")
                        }
                        Some(inner) => value.push(inner),
                        None => bail!("it has an unterminated quote"),
                    }
                }
            }
            '&' if characters.peek() == Some(&'&') => {
                characters.next();
                finish_token(&mut token, &mut tokens);
                if tokens.is_empty() {
                    bail!("it has an empty command next to `&&`");
                }
                steps.push(Step {
                    tokens: std::mem::take(&mut tokens),
                });
            }
            // A newline before the first token, including after `&&`, is safe.
            '\n' if token.is_none() && tokens.is_empty() => {}
            '\n' | '\r' => {
                if character == '\n' && characters.all(|rest| matches!(rest, ' ' | '\t' | '\n')) {
                    break;
                }
                bail!("it uses an unquoted line break, which a task cannot reproduce");
            }
            ' ' | '\t' => finish_token(&mut token, &mut tokens),
            '|' | ';' | '&' | '(' | ')' | '<' | '>' | '`' | '$' | '*' | '?' | '[' | '{' | '}'
            | '\\' | '!' => {
                bail!("it uses shell syntax `{character}`, which a task cannot reproduce")
            }
            '~' | '#' if token.is_none() => {
                bail!("it uses shell syntax `{character}`, which a task cannot reproduce")
            }
            character => token.get_or_insert_with(String::new).push(character),
        }
    }
    finish_token(&mut token, &mut tokens);
    if tokens.is_empty() {
        bail!("it has an empty command");
    }
    steps.push(Step { tokens });
    for step in &steps {
        let first = step.tokens[0].as_str();
        if first.contains('=') {
            bail!("it sets an environment variable inline (`{first}`)");
        }
        if matches!(
            first,
            "." | ":"
                | "alias"
                | "cd"
                | "eval"
                | "exec"
                | "exit"
                | "export"
                | "read"
                | "readonly"
                | "set"
                | "shift"
                | "source"
                | "trap"
                | "ulimit"
                | "umask"
                | "unalias"
                | "unset"
        ) {
            bail!("it uses the shell builtin `{first}`, which a task cannot reproduce");
        }
    }
    Ok(steps)
}

/// Preserve the package script's local binary lookup without introducing downloads.
fn task_command(
    project: &Project,
    manager: &str,
    tokens: &[String],
) -> Result<(PathBuf, Vec<String>)> {
    let first = tokens[0].as_str();
    if PACKAGE_MANAGERS.contains(&first) {
        return Ok((PathBuf::from(first), tokens[1..].to_vec()));
    }
    match manager {
        "pnpm" | "yarn" => {
            let mut args = vec!["exec".to_owned()];
            args.extend(tokens.iter().cloned());
            Ok((PathBuf::from(manager), args))
        }
        _ if first.contains('/') => Ok((PathBuf::from(first), tokens[1..].to_vec())),
        // Keep the package script when an install could change which command
        // it resolves. Never substitute an executable from the ambient PATH.
        _ => {
            let local = Path::new("node_modules/.bin").join(first);
            let executable = which::which_in(local, None::<&str>, &project.root).with_context(|| {
                format!("`{first}` has no executable in node_modules/.bin; keep the package script or use an explicit command path")
            })?;
            let command = executable.strip_prefix(&project.root)?.to_path_buf();
            Ok((command, tokens[1..].to_vec()))
        }
    }
}

fn step_id(tokens: &[String]) -> String {
    let scripted = match tokens {
        [manager, run, name]
            if PACKAGE_MANAGERS.contains(&manager.as_str())
                && matches!(run.as_str(), "run" | "run-script") =>
        {
            Some(name.as_str())
        }
        [manager, name]
            if matches!(manager.as_str(), "pnpm" | "yarn" | "bun")
                && !name.starts_with('-')
                && !manager_builtin(manager, name) =>
        {
            Some(name.as_str())
        }
        _ => None,
    };
    let raw = scripted.map(str::to_owned).unwrap_or_else(|| {
        let stem = |value: &str| {
            Path::new(value)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or(value)
                .to_owned()
        };
        let command = stem(&tokens[0]);
        let generic = matches!(
            command.as_str(),
            "node" | "sh" | "bash" | "npx" | "pnpm" | "npm" | "yarn" | "bun" | "cargo" | "turbo"
        );
        match tokens[1..].iter().find(|token| !token.starts_with('-')) {
            Some(argument) if generic => format!("{command}-{}", stem(argument)),
            _ => command,
        }
    });
    let mut id = String::new();
    for character in raw.chars() {
        let character = character.to_ascii_lowercase();
        if character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_' {
            id.push(character);
        } else if !id.ends_with('-') {
            id.push('-');
        }
    }
    let id = id.trim_matches('-');
    if id.is_empty() {
        "step".to_owned()
    } else {
        id.to_owned()
    }
}

fn unique_id(base: &str, reserved: &mut BTreeSet<String>) -> String {
    let mut candidate = base.to_owned();
    let mut suffix = 2;
    while reserved.contains(&candidate) {
        candidate = format!("{base}-{suffix}");
        suffix += 1;
    }
    reserved.insert(candidate.clone());
    candidate
}

/// Later steps need not wait for a read-only check. The check itself still
/// waits for preceding steps that may write its inputs.
fn known_independent(scripts: &Scripts, tokens: &[String], depth: usize) -> Option<&'static str> {
    if let Some(name) = invoked_script(scripts, tokens) {
        if depth >= MAX_DEPTH || lifecycle_hook(scripts, name).is_some() {
            return None;
        }
        let command = scripts.get(name)?.as_str()?;
        let steps = split_chain(command).ok()?;
        let [step] = steps.as_slice() else {
            return None;
        };
        return known_independent(scripts, &step.tokens, depth + 1);
    }
    let (command, arguments) = tokens.split_first()?;
    let has = |flags: &[&str]| {
        arguments.iter().any(|argument| {
            flags
                .iter()
                .any(|flag| argument == flag || argument.starts_with(&format!("{flag}=")))
        })
    };
    let fixes = arguments
        .iter()
        .any(|argument| argument.starts_with("--fix") || argument.starts_with("--apply"));
    // A report can be the next step's input even when no source file changes.
    let writes = fixes
        || arguments.iter().any(|argument| argument.starts_with("-o"))
        || has(&[
            "--write",
            "-w",
            "--write-changes",
            "--output",
            "--output-file",
            "--reporter-file",
            "--cache",
            "--cache-location",
            "--generateTrace",
            "--generateCpuProfile",
            "--tsBuildInfoFile",
            "--incremental",
        ]);
    if writes {
        return None;
    }
    match command.as_str() {
        "eslint" | "oxlint" | "stylelint" | "markdownlint" | "markdownlint-cli2" | "actionlint"
        | "shellcheck" => Some("lint"),
        "biome"
            if matches!(
                arguments.first().map(String::as_str),
                Some("check" | "lint" | "ci")
            ) =>
        {
            Some("lint")
        }
        "tsc" | "vue-tsc" if no_emit(arguments) && !has(&["-b", "--build"]) => Some("type check"),
        "prettier" if has(&["--check", "-c", "--list-different", "-l"]) => Some("format check"),
        "cspell" | "codespell" | "typos" | "tilde" => Some("spell check"),
        "knip" => Some("unused-code check"),
        _ => None,
    }
}

/// Whether the last `--noEmit` stands. TypeScript reads a boolean option's
/// next argument, so `--noEmit false` emits.
fn no_emit(arguments: &[String]) -> bool {
    arguments
        .iter()
        .enumerate()
        .fold(false, |no_emit, (index, argument)| {
            if argument == "--noEmit" {
                arguments.get(index + 1).is_none_or(|next| next != "false")
            } else {
                no_emit
            }
        })
}

fn render_tokens(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|token| {
            if token.is_empty() || token.contains(char::is_whitespace) {
                format!("'{token}'")
            } else {
                token.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(manifest: serde_json::Value) -> (tempfile::TempDir, Project) {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("package.json"), manifest.to_string()).unwrap();
        let project = Project::discover(directory.path()).unwrap();
        (directory, project)
    }

    fn planned(manifest: serde_json::Value, options: ImportOptions) -> Result<ImportPlan> {
        let (_directory, project) = project(manifest);
        plan(&project, &Config::default(), &options)
    }

    fn order(plan: &ImportPlan) -> Vec<(String, Vec<String>)> {
        plan.tasks
            .iter()
            .map(|task| (task.id.clone(), task.task.depends_on.clone()))
            .collect()
    }

    fn pair(id: &str, after: &[&str]) -> (String, Vec<String>) {
        (
            id.to_owned(),
            after.iter().map(|value| (*value).to_owned()).collect(),
        )
    }

    #[test]
    fn a_chain_keeps_its_order_and_package_binary_lookup() {
        let plan = planned(
            serde_json::json!({
                "packageManager": "pnpm@11.22.0",
                "scripts": {
                    "verify": "pnpm run lint && tsc --noEmit && pnpm build && node scripts/check.mjs 'two words'",
                    "lint": "eslint .",
                    "build": "vite build"
                }
            }),
            ImportOptions::default(),
        )
        .unwrap();
        assert_eq!(plan.script, "verify");
        assert_eq!(
            order(&plan),
            [
                pair("lint", &[]),
                pair("tsc", &["lint"]),
                pair("build", &["tsc"]),
                pair("node-check", &["build"]),
            ]
        );
        assert_eq!(plan.tasks[0].task.command, PathBuf::from("pnpm"));
        assert_eq!(plan.tasks[0].task.args, ["run", "lint"]);
        assert_eq!(plan.tasks[1].task.args, ["exec", "tsc", "--noEmit"]);
        assert_eq!(plan.tasks[2].task.args, ["build"]);
        assert_eq!(
            plan.tasks[3].task.args,
            ["exec", "node", "scripts/check.mjs", "two words"]
        );
        assert!(plan.tasks.iter().all(|task| task.task.inputs.is_empty()));
        let text = render(&plan);
        assert!(text.contains("Order: after lint"), "{text}");
        assert!(text.contains("4 tasks keep the script's order"), "{text}");
        assert!(text.contains("Some tasks run outside the original package script"));
        assert!(text.contains("npm_lifecycle_event"));
    }

    #[test]
    fn nested_chains_and_run_all_lists_are_inlined_in_order() {
        let plan = planned(
            serde_json::json!({
                "packageManager": "pnpm@11.22.0",
                "scripts": {
                    "validate": "pnpm run check && run-p test:unit test:e2e && npm-run-all --serial docs pack",
                    "check": "pnpm run lint && pnpm run typecheck",
                    "lint": "eslint .",
                    "typecheck": "tsc --noEmit",
                    "test:unit": "vitest run",
                    "test:e2e": "playwright test",
                    "docs": "typedoc",
                    "pack": "pnpm pack"
                }
            }),
            ImportOptions::default(),
        )
        .unwrap();
        assert_eq!(
            order(&plan),
            [
                pair("lint", &[]),
                pair("typecheck", &["lint"]),
                pair("test-unit", &["typecheck"]),
                pair("test-e2e", &["typecheck"]),
                pair("docs", &["test-unit", "test-e2e"]),
                pair("pack", &["docs"]),
            ]
        );
    }

    #[test]
    fn explicit_imports_refuse_direct_and_indirect_calls_to_the_same_gate() {
        for verify in [
            "quality check && npm run lint",
            "pnpm exec quality --root . check && pnpm run lint",
            "npm run check && npm run lint",
            "run-s lint check",
            "run-p lint check",
            "npm-run-all --serial lint check",
            "npm-run-all2 --parallel lint check",
            "npm test && npm run lint",
            "npm run hooked && npm run lint",
        ] {
            let (directory, project) = project(serde_json::json!({
                "scripts": {
                    "verify": verify,
                    "lint": "eslint . --max-warnings=0",
                    "check": "pnpm run gate",
                    "gate": "quality --root=. check",
                    "test": "quality check",
                    "hooked": "tsc -b",
                    "prehooked": "quality check"
                }
            }));
            let error = plan(
                &project,
                &Config::default(),
                &ImportOptions {
                    script: Some("verify".into()),
                    ..ImportOptions::default()
                },
            )
            .unwrap_err();
            assert!(
                error.to_string().contains("invokes `quality check`"),
                "{verify}: {error:#}"
            );
            assert!(!directory.path().join("quality.yml").exists());
            let initial = crate::config::initial_text(&project).unwrap();
            let config: Config = yaml_serde::from_str(&initial).unwrap();
            assert!(config.tasks.is_empty(), "{verify}: {initial}");
        }

        let safe = planned(
            serde_json::json!({
                "packageManager": "pnpm@11.22.0",
                "scripts": {
                    "verify": "pnpm run lint && biome check . && quality --root packages/site check",
                    "lint": "eslint . --max-warnings=0",
                    "check": "quality check"
                }
            }),
            ImportOptions {
                script: Some("verify".into()),
                ..ImportOptions::default()
            },
        ).unwrap();
        assert_eq!(safe.tasks.len(), 3);
    }

    #[test]
    fn importing_a_nested_gate_after_init_replaces_each_wrapper_once() {
        let (directory, project) = project(serde_json::json!({
            "scripts": {
                "verify": "npm run build && npm run test",
                "build": "npm run codegen && npm run compile",
                "codegen": "node generate.mjs",
                "compile": "tsc -b",
                "test": "node --test"
            }
        }));
        let root = directory.path();
        let path = root.join("quality.yml");
        let original = format!(
            "{}  docs:\n    command: node\n    args: [docs.mjs]\n",
            crate::config::initial_text(&project).unwrap()
        );
        fs::write(&path, &original).unwrap();
        let config = Config::load_or_default(root).unwrap();
        assert_eq!(config.tasks["test"].depends_on, ["build"]);
        let options = ImportOptions {
            script: Some("verify".to_owned()),
            independent_known: true,
            ..ImportOptions::default()
        };
        let expanded = plan(&project, &config, &options).unwrap();
        assert_eq!(
            order(&expanded),
            [
                pair("codegen", &[]),
                pair("compile", &["codegen"]),
                pair("test", &["compile"])
            ]
        );
        assert!(render(&expanded).contains("Replaces the generated task `build`"));
        assert!(apply(root, config.clone(), &expanded, false).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), original);

        let mut customized = config.clone();
        customized
            .tasks
            .get_mut("build")
            .unwrap()
            .inputs
            .push("src/".into());
        let error = plan(&project, &customized, &options).unwrap_err();
        assert!(error.to_string().contains("`build` differs"));
        let mut referenced = config.clone();
        referenced
            .tasks
            .get_mut("docs")
            .unwrap()
            .depends_on
            .push("build".into());
        let error = plan(&project, &referenced, &options).unwrap_err();
        assert!(error.to_string().contains("`docs` depends on `build`"));
        let mut collision = config.clone();
        collision
            .tasks
            .insert("codegen".to_owned(), config.tasks["docs"].clone());
        let error = plan(&project, &collision, &options).unwrap_err();
        assert!(error.to_string().contains("unrelated task `codegen`"));

        assert!(
            apply(root, config.clone(), &expanded, true)
                .unwrap()
                .preserved
        );
        let written = Config::load_or_default(root).unwrap();
        assert_eq!(written.tasks.len(), 4);
        assert_eq!(written.tasks["docs"], config.tasks["docs"]);
        for planned in &expanded.tasks {
            assert_eq!(written.tasks[&planned.id], planned.task);
        }
        let repeated = plan(&project, &written, &options).unwrap();
        assert!(repeated.inlined.is_empty());
        apply(root, written.clone(), &repeated, true).unwrap();
        assert_eq!(Config::load_or_default(root).unwrap().tasks, written.tasks);
    }

    #[test]
    fn a_nested_step_reusing_the_wrapper_id_cannot_inherit_its_dependents() {
        let (_directory, project) = project(serde_json::json!({
            "scripts": {
                "verify": "npm run build:app && npm run test",
                "build:app": "npm run build-app && npm run bundle",
                "build-app": "tsc -b",
                "bundle": "node bundle.mjs",
                "test": "node --test"
            }
        }));
        let mut config: Config =
            yaml_serde::from_str(&crate::config::initial_text(&project).unwrap()).unwrap();
        config
            .tasks
            .insert("docs".into(), config.tasks["test"].clone());
        let error = plan(&project, &config, &ImportOptions::default()).unwrap_err();
        assert!(error.to_string().contains("`docs` depends on `build-app`"));
    }

    #[test]
    fn report_writers_keep_their_consumers_in_order() {
        for lint in [
            "eslint --max-warnings=0 . --format json --output-file lint.json",
            "eslint --max-warnings=0 . --output-file=lint.json",
            "eslint --max-warnings=0 . -o lint.json",
            "stylelint -o lint.json src",
            "biome check --reporter=json --reporter-file=lint.json",
            "tsc --noEmit --generateTrace traces",
        ] {
            let plan = planned(
                serde_json::json!({
                    "scripts": {
                        "verify": "npm run lint && npm run upload",
                        "lint": lint,
                        "upload": "node upload.mjs"
                    }
                }),
                ImportOptions {
                    independent_known: true,
                    ..ImportOptions::default()
                },
            )
            .unwrap();
            assert!(plan.tasks[0].independent.is_none(), "{lint}");
            assert_eq!(order(&plan)[1], pair("upload", &["lint"]), "{lint}");
        }
    }

    #[test]
    fn independence_is_explicit_or_limited_to_known_read_only_steps() {
        let manifest = serde_json::json!({
            "packageManager": "pnpm@11.22.0",
            "scripts": {
                "verify": "pnpm run lint && pnpm run lint:fix && pnpm run typecheck && pnpm run format:check && pnpm run spell && knip && pnpm run build && pnpm run test",
                "lint": "eslint . --max-warnings=0",
                "lint:fix": "eslint . --fix",
                "typecheck": "tsc --noEmit",
                "format:check": "prettier --check .",
                "spell": "cspell .",
                "build": "tsc -b",
                "test": "vitest run"
            }
        });
        let known = planned(
            manifest.clone(),
            ImportOptions {
                independent_known: true,
                ..ImportOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            order(&known),
            [
                pair("lint", &[]),
                pair("lint-fix", &[]),
                pair("typecheck", &["lint-fix"]),
                pair("format-check", &["lint-fix"]),
                pair("spell", &["lint-fix"]),
                pair("knip-2", &["lint-fix"]),
                pair("build", &["lint-fix"]),
                pair("test", &["build"]),
            ]
        );
        assert!(
            known.tasks[1].independent.is_none(),
            "a fixer keeps its place"
        );
        assert_eq!(
            known.tasks[0].independent.as_deref(),
            Some("known read-only lint")
        );

        let explicit = planned(
            manifest.clone(),
            ImportOptions {
                independent: vec!["spell".to_owned()],
                ..ImportOptions::default()
            },
        )
        .unwrap();
        assert_eq!(order(&explicit)[4], pair("spell", &[]));
        assert_eq!(order(&explicit)[5], pair("knip-2", &["format-check"]));

        let unknown = planned(
            manifest,
            ImportOptions {
                independent: vec!["missing".to_owned()],
                ..ImportOptions::default()
            },
        )
        .unwrap_err();
        assert!(format!("{unknown:#}").contains("does not name a step"));
    }

    #[test]
    fn a_type_check_that_emits_keeps_its_place() {
        // A step after a writer waits for it; a read-only type check is no writer.
        let known = |typecheck: &str| {
            let manifest = serde_json::json!({
                "packageManager": "pnpm@11.22.0",
                "scripts": {
                    "verify": "pnpm run typecheck && pnpm run lint",
                    "typecheck": typecheck,
                    "lint": "eslint ."
                }
            });
            let options = ImportOptions {
                independent_known: true,
                ..ImportOptions::default()
            };
            order(&planned(manifest, options).unwrap())
        };
        for emitting in [
            "tsc --noEmit false",
            "tsc -p . --noEmit true --noEmit false",
        ] {
            assert_eq!(
                known(emitting)[1],
                pair("lint", &["typecheck"]),
                "{emitting}"
            );
        }
        for read_only in ["tsc --noEmit", "tsc --noEmit -p .", "tsc --noEmit true"] {
            assert_eq!(known(read_only)[1], pair("lint", &[]), "{read_only}");
        }
    }

    #[test]
    fn scripts_with_lifecycle_hooks_keep_their_dependencies() {
        for (manager, lint, phase) in [
            ("npm", "npm run lint", "pre"),
            ("pnpm", "pnpm lint", "post"),
        ] {
            let hook = format!("{phase}lint");
            let plan = planned(
                serde_json::json!({
                    "packageManager": format!("{manager}@11.0.0"),
                    "scripts": {
                        "verify": format!("{manager} run generate && {lint} && {manager} run wrapped && {manager} run plain"),
                        "generate": "node build.mjs",
                        "lint": "eslint .",
                        hook: "node setup.mjs",
                        "wrapped": lint,
                        "plain": "eslint src"
                    }
                }),
                ImportOptions {
                    independent_known: true,
                    ..ImportOptions::default()
                },
            )
            .unwrap();
            assert_eq!(
                order(&plan),
                [
                    pair("generate", &[]),
                    pair("lint", &["generate"]),
                    pair("wrapped", &["lint"]),
                    pair("plain", &["wrapped"]),
                ]
            );
            assert_eq!(
                plan.tasks[3].independent.as_deref(),
                Some("known read-only lint")
            );
        }
    }

    #[test]
    fn scripts_that_need_a_shell_are_refused_or_kept_whole() {
        for (script, reason) in [
            ("pnpm lint || true", "shell syntax `|`"),
            ("pnpm lint; pnpm test", "shell syntax `;`"),
            (
                "node lint.mjs && node build.mjs\nnode test.mjs",
                "unquoted line break",
            ),
            (
                "pnpm lint\r\npnpm test && pnpm build",
                "unquoted line break",
            ),
            ("pnpm lint \\\n&& pnpm test", "shell syntax `\\`"),
            ("pnpm lint & pnpm test", "shell syntax `&`"),
            (": && node --version", "shell builtin `:`"),
            ("cd app && pnpm test", "shell builtin `cd`"),
            ("ulimit -n 1024 && pnpm test", "shell builtin `ulimit`"),
            ("umask 077 && pnpm build", "shell builtin `umask`"),
            ("CI=1 pnpm test && pnpm lint", "environment variable"),
            ("eslint src/*.ts && pnpm test", "shell syntax `*`"),
            (
                "node lint.mjs && node check.mjs src/[ab].ts",
                "shell syntax `[`",
            ),
            ("echo \"$HOME\" && pnpm test", "inside double quotes"),
            ("pnpm lint && pnpm test > out.txt", "shell syntax `>`"),
            ("pnpm lint && 'unterminated", "unterminated quote"),
            ("pnpm lint && ", "empty command"),
            ("pnpm lint", "nothing to split"),
        ] {
            let error = planned(
                serde_json::json!({"scripts": {"verify": script, "lint": "eslint ."}}),
                ImportOptions::default(),
            )
            .unwrap_err();
            assert!(format!("{error:#}").contains(reason), "{script}: {error:#}");
        }

        let plan = planned(
            serde_json::json!({
                "packageManager": "pnpm@11.22.0",
                "scripts": {
                    "verify": "pnpm run shelly && pnpm run hooked && pnpm --filter app run test && pnpm run loop && pnpm run multiline",
                    "shelly": "eslint . | tee lint.log && echo done",
                    "prehooked": "echo before",
                    "hooked": "pnpm run a && pnpm run b",
                    "loop": "pnpm run verify && pnpm run a",
                    "multiline": "pnpm run a && pnpm run b\npnpm run a",
                    "a": "true",
                    "b": "true"
                }
            }),
            ImportOptions::default(),
        )
        .unwrap();
        let ids: Vec<_> = plan.tasks.iter().map(|task| task.id.as_str()).collect();
        assert_eq!(
            ids,
            ["shelly", "hooked", "pnpm-app", "verify", "a", "multiline"]
        );
        assert_eq!(plan.tasks[2].task.args, ["--filter", "app", "run", "test"]);
        assert_eq!(plan.tasks[5].task.args, ["run", "multiline"]);
    }

    #[test]
    fn quoted_newlines_and_line_breaks_after_and_are_preserved() {
        let steps = split_chain("\nnode 'one\ntwo' &&\n\n node \"three\nfour\"\n \t").unwrap();
        assert_eq!(steps[0].tokens, ["node", "one\ntwo"]);
        assert_eq!(steps[1].tokens, ["node", "three\nfour"]);
    }

    #[test]
    fn quoted_brackets_and_non_shell_whitespace_remain_literal() {
        let steps =
            split_chain("node\t'src/[ab].ts' name\u{a0}with\u{2003}spaces && node \"src/[cd].ts\"")
                .unwrap();
        assert_eq!(
            steps[0].tokens,
            ["node", "src/[ab].ts", "name\u{a0}with\u{2003}spaces"]
        );
        assert_eq!(steps[1].tokens, ["node", "src/[cd].ts"]);
    }

    #[test]
    fn lifecycle_scripts_missing_scripts_and_id_collisions_are_handled() {
        let lifecycle = planned(
            serde_json::json!({"scripts": {"verify": "pnpm a && pnpm b", "preverify": "echo"}}),
            ImportOptions::default(),
        )
        .unwrap_err();
        assert!(format!("{lifecycle:#}").contains("lifecycle script"));

        let missing = planned(
            serde_json::json!({"scripts": {"verify": "pnpm a && pnpm b"}}),
            ImportOptions {
                script: Some("release".to_owned()),
                ..ImportOptions::default()
            },
        )
        .unwrap_err();
        assert!(format!("{missing:#}").contains("no `release` script"));

        let undetected = planned(
            serde_json::json!({"scripts": {"build": "a && b"}}),
            ImportOptions::default(),
        )
        .unwrap_err();
        assert!(format!("{undetected:#}").contains("name the script to import"));

        let (directory, project) = project(serde_json::json!({
            "packageManager": "npm@11.0.0",
            "scripts": {"verify": "eslint . && eslint tests && npm run eslint", "eslint": "eslint ."}
        }));
        let local = write_local_binary(directory.path(), "eslint");
        let plan = plan(&project, &Config::default(), &ImportOptions::default()).unwrap();
        let ids: Vec<_> = plan.tasks.iter().map(|task| task.id.as_str()).collect();
        assert_eq!(ids, ["eslint-2", "eslint-3", "eslint-4"]);
        assert_eq!(plan.tasks[0].task.command, local);
        assert_eq!(plan.tasks[0].task.args, ["."]);
    }

    fn write_local_binary(root: &Path, name: &str) -> PathBuf {
        let bin = Path::new("node_modules/.bin");
        fs::create_dir_all(root.join(bin)).unwrap();
        let local = if cfg!(windows) {
            bin.join(format!("{name}.cmd"))
        } else {
            bin.join(name)
        };
        let file = root.join(&local);
        fs::write(&file, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        local
    }

    #[test]
    fn npm_and_bun_keep_unresolved_binaries_in_the_package_script() {
        for manager in ["npm", "bun"] {
            let (directory, project) = project(serde_json::json!({
                "packageManager": format!("{manager}@1.0.0"),
                "scripts": {
                    "verify": format!("{manager} run checks && ./native-check"),
                    "checks": "eslint . && tsc --noEmit"
                }
            }));
            let plan_steps = |script: &str| {
                plan(
                    &project,
                    &Config::default(),
                    &ImportOptions {
                        script: Some(script.to_owned()),
                        ..ImportOptions::default()
                    },
                )
            };
            let error = plan_steps("checks").unwrap_err();
            assert!(format!("{error:#}").contains("node_modules/.bin"));

            let wrapped = plan_steps("verify").unwrap();
            assert_eq!(wrapped.tasks.len(), 2);
            assert_eq!(wrapped.tasks[0].task.command, Path::new(manager));
            assert_eq!(wrapped.tasks[0].task.args, ["run", "checks"]);
            assert_eq!(wrapped.tasks[1].task.command, Path::new("./native-check"));

            let eslint = write_local_binary(directory.path(), "eslint");
            let tsc = write_local_binary(directory.path(), "tsc");
            let installed = plan_steps("verify").unwrap();
            assert_eq!(installed.tasks.len(), 3);
            assert_eq!(installed.tasks[0].task.command, eslint);
            assert_eq!(installed.tasks[1].task.command, tsc);
            assert_eq!(installed.tasks[1].task.args, ["--noEmit"]);
        }
    }

    #[test]
    fn manager_builtins_are_not_replaced_by_same_named_scripts() {
        for (manager, verify, expected) in [
            (
                "bun",
                "bun test && bun build ./src/index.ts --outdir dist",
                [
                    ("bun-test", vec!["test"]),
                    (
                        "bun-build",
                        vec!["build", "./src/index.ts", "--outdir", "dist"],
                    ),
                ],
            ),
            (
                "yarn",
                "yarn check && yarn version --patch",
                [
                    ("yarn-check", vec!["check"]),
                    ("yarn-version", vec!["version", "--patch"]),
                ],
            ),
        ] {
            let plan = planned(
                serde_json::json!({
                    "packageManager": format!("{manager}@1.0.0"),
                    "scripts": {
                        "verify": verify,
                        "test": "quality check",
                        "build": "tsc -b",
                        "check": "quality check",
                        "version": "node bump.mjs"
                    }
                }),
                ImportOptions::default(),
            )
            .unwrap();
            assert!(plan.runs_outside_scripts, "{manager}");
            for (task, (id, args)) in plan.tasks.iter().zip(expected) {
                assert_eq!(task.id, id, "{manager}");
                assert_eq!(task.task.command, Path::new(manager), "{manager}");
                assert_eq!(task.task.args, args, "{manager}");
            }
        }
    }

    #[test]
    fn known_read_only_steps_wait_for_earlier_writers() {
        let plan = planned(
            serde_json::json!({
                "packageManager": "pnpm@11.22.0",
                "scripts": {
                    "verify": "pnpm run lint && pnpm run codegen && pnpm run typecheck && pnpm run test",
                    "lint": "eslint .",
                    "codegen": "node generate.mjs",
                    "typecheck": "tsc --noEmit",
                    "test": "vitest run"
                }
            }),
            ImportOptions {
                independent_known: true,
                ..ImportOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            order(&plan),
            [
                pair("lint", &[]),
                pair("codegen", &[]),
                pair("typecheck", &["codegen"]),
                pair("test", &["codegen"]),
            ]
        );
        let rendered = render(&plan);
        assert!(
            rendered.contains(
                "Order: after codegen (known read-only type check; later steps do not wait for it)"
            ),
            "{rendered}"
        );
    }

    #[test]
    fn importing_preserves_workspace_gates_and_custom_execution_policies() {
        for policy in [
            "working_directory: packages/api",
            "required: false",
            "parser: eslint-json",
            "timeout_seconds: 30",
            "depends_on: [prepare]",
            "extensions: [ts]",
            "config_files: [tsconfig.json]",
            "inputs: ['src/**']",
            "cache: false",
            "format_args: [run, verify, --write]",
            "format_check_args: [run, verify, --check]",
            "fix_args: [run, verify, --fix]",
            "file_mode: project",
            "enabled: false",
            "env: {CI: '1'}",
            "outputs: [reports/gate.json]",
            "requires_files: [reports/input.json]",
        ] {
            let (directory, project) = project(serde_json::json!({
                "packageManager": "pnpm@11.22.0",
                "scripts": {"verify": "pnpm run lint && pnpm run test", "lint": "eslint .", "test": "vitest run"}
            }));
            let root = directory.path();
            fs::write(
                root.join("quality.yml"),
                format!("version: 1\ntasks:\n  existing-gate:\n    command: pnpm\n    args: [run, verify]\n    {policy}\n  prepare:\n    command: pnpm\n    args: [run, prepare]\n"),
            )
            .unwrap();
            let config = Config::load_or_default(root).unwrap();
            let original = serde_json::to_value(&config.tasks["existing-gate"]).unwrap();
            let plan = plan(&project, &config, &ImportOptions::default()).unwrap();
            assert!(plan.replaces.is_none(), "{policy}");
            apply(root, config, &plan, false).unwrap();
            let written = Config::load_or_default(root).unwrap();
            assert_eq!(
                serde_json::to_value(&written.tasks["existing-gate"]).unwrap(),
                original,
                "{policy}"
            );
            assert!(written.tasks.contains_key("lint"));
            assert_eq!(written.tasks["test"].depends_on, ["lint"]);
        }
    }

    #[test]
    fn applying_replaces_the_imported_gate_and_keeps_other_configuration() {
        let (directory, project) = project(serde_json::json!({
            "packageManager": "pnpm@11.22.0",
            "scripts": {"verify": "pnpm run lint && pnpm run test", "lint": "eslint .", "test": "vitest run"}
        }));
        let root = directory.path();
        fs::write(
            root.join("quality.yml"),
            "# keep this header\nversion: 1\ntools:\n  eslint:\n    enabled: true\n    check: false\ntasks:\n  repository-check:\n    command: pnpm\n    args: [run, verify]\n  docs:\n    command: pnpm\n    args: [run, docs]\n",
        )
        .unwrap();
        let config = Config::load_or_default(root).unwrap();
        let plan = plan(&project, &config, &ImportOptions::default()).unwrap();
        assert_eq!(plan.replaces.as_deref(), Some("repository-check"));
        assert!(render_tasks(&plan).unwrap().contains("depends_on:"));

        assert!(apply(root, config, &plan, false).unwrap().preserved);
        let text = fs::read_to_string(root.join("quality.yml")).unwrap();
        assert!(text.starts_with("# keep this header\n"), "{text}");
        let written = Config::load_or_default(root).unwrap();
        assert_eq!(
            written.tasks.keys().collect::<Vec<_>>(),
            ["docs", "lint", "test"]
        );
        assert_eq!(written.tasks["test"].depends_on, ["lint"]);
        assert_eq!(written.tool("eslint").check, Some(false));

        let again = super::plan(&project, &written, &ImportOptions::default()).unwrap();
        let conflict = apply(root, written.clone(), &again, false).unwrap_err();
        assert!(format!("{conflict:#}").contains("pass --force"));
        assert!(apply(root, written, &again, true).unwrap().preserved);
    }

    #[test]
    fn import_refuses_to_replace_a_gate_used_as_a_prerequisite() {
        let (directory, project) = project(serde_json::json!({
            "scripts": {"verify": "npm run lint && npm run test", "lint": "eslint .", "test": "vitest run"}
        }));
        let root = directory.path();
        let path = root.join("quality.yml");
        let original = "version: 1\ntasks:\n  lint:\n    command: npm\n    args: [run, verify]\n  publish:\n    command: npm\n    args: [run, publish]\n    depends_on: [lint]\n";
        fs::write(&path, original).unwrap();
        let config = Config::load_or_default(root).unwrap();
        let error = plan(&project, &config, &ImportOptions::default()).unwrap_err();
        assert!(format!("{error:#}").contains("`publish` depends on `lint`"));
        assert_eq!(fs::read_to_string(path).unwrap(), original);
    }

    #[test]
    fn applying_edits_the_tasks_block_in_place_and_keeps_comments() {
        let (directory, project) = project(serde_json::json!({
            "packageManager": "pnpm@11.22.0",
            "scripts": {"verify": "pnpm run lint && pnpm run test", "lint": "eslint .", "test": "vitest run"}
        }));
        let root = directory.path();
        let original = "# header\n\nversion: 1 # schema version\n\n# Analyzers\ntools:\n    eslint:\n        enabled: true   # keep formatting\n        check: false\n\n# Repository gates\ntasks:\n    # the docs build is slow\n    docs:\n        command: pnpm\n        args: [run, docs]\n\n    repository-check:\n        name: Gate\n        command: pnpm\n        args:\n            - run\n            - verify\n\n    # unrelated\n    audit:\n        command: pnpm\n        args: [audit]\n\n# Hooks stay last\nhooks:\n    pre-push:\n        steps:\n            - command: pnpm\n              args: [run, verify]\n";
        fs::write(root.join("quality.yml"), original).unwrap();
        let config = Config::load_or_default(root).unwrap();
        let plan = plan(&project, &config, &ImportOptions::default()).unwrap();
        assert!(apply(root, config, &plan, false).unwrap().preserved);
        let text = fs::read_to_string(root.join("quality.yml")).unwrap();
        for kept in [
            "# header\n\nversion: 1 # schema version\n",
            "        enabled: true   # keep formatting\n",
            "    # the docs build is slow\n    docs:\n        command: pnpm\n        args: [run, docs]\n",
            "    # unrelated\n    audit:\n",
            "# Hooks stay last\nhooks:\n",
        ] {
            assert!(text.contains(kept), "missing {kept:?} in:\n{text}");
        }
        assert!(!text.contains("repository-check"), "{text}");
        assert!(
            text.contains("\n    lint:\n        command: pnpm\n"),
            "{text}"
        );
        assert!(
            text.find("    test:").unwrap() < text.find("# Hooks stay last").unwrap(),
            "new tasks stay inside the tasks block:\n{text}"
        );
        let written = Config::load_or_default(root).unwrap();
        assert_eq!(
            written.tasks.keys().collect::<Vec<_>>(),
            ["audit", "docs", "lint", "test"]
        );
        assert_eq!(written.tasks["test"].depends_on, ["lint"]);
        assert_eq!(written.hooks["pre-push"].steps.len(), 1);
    }

    #[test]
    fn applying_adds_a_tasks_block_or_falls_back_when_the_layout_is_unknown() {
        let manifest = serde_json::json!({
            "packageManager": "pnpm@11.22.0",
            "scripts": {"verify": "pnpm run lint && pnpm run test", "lint": "eslint .", "test": "vitest run"}
        });

        // No tasks yet: the block is appended and everything else is untouched.
        let (directory, project) = project(manifest.clone());
        let root = directory.path();
        fs::write(
            root.join("quality.yml"),
            "version: 1 # keep me\noutput: pretty",
        )
        .unwrap();
        let config = Config::load_or_default(root).unwrap();
        let plan = super::plan(&project, &config, &ImportOptions::default()).unwrap();
        assert!(apply(root, config, &plan, false).unwrap().preserved);
        let text = fs::read_to_string(root.join("quality.yml")).unwrap();
        assert!(
            text.starts_with("version: 1 # keep me\noutput: pretty\ntasks:\n  lint:\n"),
            "{text}"
        );

        // Flow-style and quoted layouts are rewritten from the parsed form instead.
        for layout in [
            "# header\nversion: 1\ntasks: {repository-check: {command: pnpm, args: [run, verify]}}\n",
            "# header\nversion: 1\ntasks:\n  \"repository-check\":\n    command: pnpm\n    args: [run, verify]\n",
            "# header\nversion: 1\n\"tasks\":\n  repository-check:\n    command: pnpm\n    args: [run, verify]\n",
        ] {
            let (directory, project) = super::tests::project(manifest.clone());
            let root = directory.path();
            fs::write(root.join("quality.yml"), layout).unwrap();
            let config = Config::load_or_default(root).unwrap();
            let plan = super::plan(&project, &config, &ImportOptions::default()).unwrap();
            assert_eq!(plan.replaces.as_deref(), Some("repository-check"));
            let applied = apply(root, config, &plan, false).unwrap();
            assert!(!applied.preserved, "{layout}");
            let text = fs::read_to_string(root.join("quality.yml")).unwrap();
            assert!(text.starts_with("# header\n"), "{text}");
            let written = Config::load_or_default(root).unwrap();
            assert_eq!(written.tasks.keys().collect::<Vec<_>>(), ["lint", "test"]);
        }

        // A new file has nothing to preserve.
        let (directory, project) = super::tests::project(manifest);
        let root = directory.path();
        let plan = super::plan(&project, &Config::default(), &ImportOptions::default()).unwrap();
        assert!(
            !apply(root, Config::default(), &plan, false)
                .unwrap()
                .preserved
        );
        assert!(
            Config::load_or_default(root)
                .unwrap()
                .tasks
                .contains_key("lint")
        );
    }
}
