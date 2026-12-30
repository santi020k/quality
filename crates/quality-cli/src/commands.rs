//! What each command does, from parsed arguments to the report it prints.

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::cli::{
    self, AdapterSelection, BaselineCommand, CheckArgs, CiCommand, Command, FixArgs, FormatArgs,
    GateProfile, HooksCommand, PresetCommand, TasksCommand,
};
use crate::config::{self, Config};
use crate::project::Project;
use crate::{
    baseline, cache, changes, commit, deploy, ecosystem_presets, github_workflow, hooks, impact,
    local_ci, output, presets, progress, release, repositories, runner, stack, task_import, term,
    version_pin, workflow,
};

/// Runs a command that works on a repository. Returns whether it passed.
pub fn run(root: &Path, command: Command) -> Result<bool> {
    // Migration and deployment audits must also work before the project updates its pin.
    if !matches!(
        command,
        Command::Stack { .. }
            | Command::Migrate { .. }
            | Command::Deploy {
                command: cli::DeployCommand::Audit { .. }
            }
    ) {
        // A hook must not block the merge or the commit that moves the pin forward.
        let leniency = if matches!(
            command,
            Command::Hooks {
                command: HooksCommand::Run { .. }
            }
        ) {
            version_pin::Leniency::AnyNewer
        } else {
            version_pin::Leniency::SameMajor
        };
        version_pin::enforce(root, leniency)?;
    }
    let config = || Config::load_or_default(root);
    let project = || Project::discover(root);
    deploy::audit::preflight(root, &command)?;
    match command {
        Command::Stack { command } => stack::run(root, command),
        Command::Migrate { format, write, .. } => crate::migrate::run(root, format, write),
        Command::Repositories { command } => repositories::run(root, command),
        Command::Impact { command } => impact::run(root, command),
        Command::Perf {
            command: cli::PerfCommand::Check(args),
        } => perf_check(root, &args),
        Command::Perf { command } => crate::perf::run(root, command),
        Command::Snapshot { format } => passed(cache::snapshot(root, format)),
        Command::Cache { command } => passed(cache::run(root, &config()?.cache, command)),
        Command::Commit { command } => commit::run(root, config()?.commit.as_ref(), command),
        Command::Release { command } => release::run(root, config()?.release.as_ref(), command),
        // The legacy file may violate the new revision policy. The migrator
        // reads it directly and verifies the proposed rewrite before saving.
        Command::Deploy {
            command: cli::DeployCommand::Migrate { write },
        } => {
            if crate::v6() {
                anyhow::bail!(
                    "`quality deploy migrate` was removed in Quality 6. Run `quality migrate` to preview all conversions before using `quality migrate --write`."
                );
            }
            eprintln!(
                "warning: `quality deploy migrate` is deprecated. Run `quality migrate` to preview all conversions, including deployment markers."
            );
            deploy::migrate::run(root, write)
        }
        Command::Deploy { command } => deploy::run(root, &config()?, command),
        Command::Init {
            force,
            dry_run,
            gate,
            profile,
            upgrade,
            write,
            expanded,
            install,
        } => {
            if upgrade {
                return passed(workflow::upgrade(root, profile, write));
            }
            let profile = profile.unwrap_or(cli::PresetProfile::Recommended);
            if install {
                return passed(presets::apply(
                    &project()?,
                    profile,
                    &[],
                    gate,
                    dry_run,
                    force,
                    true,
                ));
            }
            passed(init(root, force, dry_run, gate, profile, expanded))
        }
        Command::Preset { command } => preset(project, command),
        Command::Config { command } => crate::config_cli::run(root, command),
        Command::Doctor { format } => {
            let project = project()?;
            let mut config = workflow::resolve(&project, false)?;
            config.hooks = workflow::hooks(root)?.hooks;
            let mut report = runner::doctor(&project, &config);
            report.deployment_findings = deploy::audit::inspect(root, &config)?;
            let format = format.unwrap_or(if term::terminal().agent.is_some() {
                cli::DoctorFormat::Agent
            } else {
                cli::DoctorFormat::Pretty
            });
            output::print_doctor(&report, format)?;
            Ok(!report.has_errors())
        }
        Command::Check(args) => check(root, args),
        Command::Format(args) => format(root, args),
        Command::Fix(args) => fix(root, args),
        Command::Ci { command } => ci(root, command),
        Command::Baseline { command } => passed(create_baseline(root, command)),
        Command::Tasks { command } => passed(import_tasks(root, command)),
        Command::Pull { args } => pull(root, &args),
        Command::Hooks { command } => {
            let config = workflow::hooks(root)?;
            match command {
                HooksCommand::ParallelHelper => {
                    print!("{}", include_str!("../templates/parallel-hooks.mjs"));
                    Ok(true)
                }
                HooksCommand::Install => passed(hooks::install(root, &config)),
                HooksCommand::Status {
                    format: cli::CiOutputFormat::Json,
                } => hooks::json_status(root, &config),
                HooksCommand::Status { .. } => passed(hooks::status(root, &config)),
                HooksCommand::Uninstall => passed(hooks::uninstall(root, &config)),
                HooksCommand::Run { event, args } => {
                    if event == "pre-push" {
                        deploy::audit::require_clean(root, &config)?;
                    }
                    run_hook(root, &config, &event, &args)
                }
            }
        }
        Command::Instructions { write: true, .. } => passed(write_instructions(root)),
        Command::Completions { .. } | Command::Instructions { .. } => {
            unreachable!("main answers these without a repository")
        }
    }
}

fn write_instructions(root: &Path) -> Result<()> {
    const START: &str = "<!-- quality-instructions:start -->";
    const END: &str = "<!-- quality-instructions:end -->";
    let path = root.join("AGENTS.md");
    anyhow::ensure!(!path.is_symlink(), "refusing to replace linked AGENTS.md");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err.into()),
    };
    for name in [
        "quality-instructions",
        "santi020k-quality-policy",
        "commitprompt",
    ] {
        let start = format!("<!-- {name}:start -->");
        let end = format!("<!-- {name}:end -->");
        let counts = (text.matches(&start).count(), text.matches(&end).count());
        anyhow::ensure!(
            counts == (0, 0) || (counts == (1, 1) && text.find(&start) < text.find(&end)),
            "orphaned, reversed or duplicate {name} markers in AGENTS.md"
        );
    }
    let guide = include_str!("../templates/agent-instructions.md").trim_end();
    let section = format!("{START}\n{guide}\n{END}");
    let next = if let (Some(a), Some(b)) = (text.find(START), text.find(END)) {
        anyhow::ensure!(
            !text[a + START.len()..b].contains("<!--"),
            "nested markers in AGENTS.md"
        );
        format!("{}{section}{}", &text[..a], &text[b + END.len()..])
    } else if text.is_empty() {
        format!("{section}\n")
    } else {
        anyhow::ensure!(
            !text.contains("## Code quality"),
            "AGENTS.md already has unmanaged quality guidance. Review `quality instructions` and add managed markers around the matching section."
        );
        format!("{}\n\n{section}\n", text.trim_end())
    };
    if next != text {
        crate::atomic::write(&path, next.as_bytes())?;
    }
    println!("Quality instructions are current in AGENTS.md");
    Ok(())
}

/// For commands that either finish or return an error.
fn passed(result: Result<()>) -> Result<bool> {
    result.map(|()| true)
}

fn init(
    root: &Path,
    force: bool,
    dry_run: bool,
    gate: GateProfile,
    profile: cli::PresetProfile,
    expanded: bool,
) -> Result<()> {
    let project = Project::discover(root)?;
    let path = root.join("quality.yml");
    let text = config::starter(&project, gate, profile, expanded)?;
    if dry_run {
        workflow::preview(&project, Config::from_text(&text, &path)?)?;
        print!("{text}");
        return Ok(());
    }
    anyhow::ensure!(
        force || !path.exists(),
        "{} already exists; use --upgrade to preview automatic checks or --force to replace it",
        path.display()
    );
    crate::atomic::write(&path, text.as_bytes())?;
    println!("Created {}", display_path(&path));
    let config = Config::load_or_default(root)?;
    if config
        .tasks
        .values()
        .any(|task| !task.depends_on.is_empty())
    {
        println!(
            "The repository gate was split into {} ordered tasks; its original order is kept.",
            config.tasks.len()
        );
        // Name the script: without one, `tasks import` picks the Auto gate,
        // which can differ from the `--gate` this command used.
        let script = config::detected_gate_script(&project, gate)
            .map(|script| format!("{script} "))
            .unwrap_or_default();
        println!(
            "Speed it up: `quality tasks import {script}--independent-known --force` runs read-only checks in parallel,"
        );
        println!("and declaring `inputs` on a task lets unchanged runs reuse its pass.");
    }
    println!(
        "Run `quality check`. Preview additional analyzers with `quality preset apply {profile} --dry-run`."
    );
    println!(
        "Optional: `quality hooks install` for Git and `quality instructions --write` for coding agents."
    );
    Ok(())
}

fn preset(project: impl Fn() -> Result<Project>, command: PresetCommand) -> Result<bool> {
    match command {
        PresetCommand::List { format } => presets::print_list(format),
        PresetCommand::Show { profile, format } => presets::print_profile(profile, format),
        PresetCommand::Apply {
            profile,
            dry_run,
            force,
            install,
            only,
            gate,
        } => presets::apply(&project()?, profile, &only, gate, dry_run, force, install)?,
        PresetCommand::Diff { format } => {
            return presets::diff(&project()?, format).map(|differs| !differs);
        }
        PresetCommand::Update {
            dry_run,
            force,
            install,
        } => presets::update(&project()?, dry_run, force, install)?,
        PresetCommand::Setup { install } => presets::setup(&project()?, install)?,
    }
    Ok(true)
}

fn select_conditional(
    root: &Path,
    config: &mut Config,
    added: &[String],
    selection: &mut AdapterSelection,
    full: bool,
    changes: Option<&changes::ChangeSet>,
) {
    let mut ids = crate::automatic::CONDITIONAL
        .iter()
        .map(|&(id, _)| id)
        .filter(|id| added.iter().any(|added| added == id) && selection.includes(id))
        .peekable();
    if ids.peek().is_none() {
        return;
    }
    if !selection.only.is_empty() {
        let builds = prerequisites(config, ids);
        selection.only.extend(builds);
        selection.normalize();
        return;
    }
    if full {
        return;
    }
    // Unknown history must never silently drop a check.
    let inferred;
    let scope = if let Some(changes) = changes {
        changes
    } else {
        let Some(set) = workflow::conditional_base(root)
            .and_then(|base| discover_changes(root, Some(&base)).ok().flatten())
        else {
            return;
        };
        inferred = set;
        &inferred
    };
    for id in ids {
        if let Some(task) = config.tasks.get_mut(id) {
            task.enabled = scope
                .selection_paths()
                .any(|path| crate::automatic::affected(id, path));
        }
    }
}

/// Every task or tool that `roots` depend on, directly or through other
/// dependencies. Cycles stop at visited IDs and unknown IDs are kept as named.
fn prerequisites<'a>(config: &Config, roots: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let dependencies = |id: &str| {
        config
            .tasks
            .get(id)
            .map(|task| &task.depends_on)
            .or_else(|| config.tools.get(id).map(|tool| &tool.depends_on))
            .cloned()
            .unwrap_or_default()
    };
    let roots: Vec<&str> = roots.into_iter().collect();
    let mut seen: std::collections::BTreeSet<String> =
        roots.iter().map(|&id| id.to_owned()).collect();
    let mut pending: Vec<String> = roots.into_iter().flat_map(dependencies).collect();
    let mut found = Vec::new();
    while let Some(id) = pending.pop() {
        if seen.insert(id.clone()) {
            pending.extend(dependencies(&id));
            found.push(id);
        }
    }
    found
}

fn check(root: &Path, args: CheckArgs) -> Result<bool> {
    let Some((report, args, format)) = run_check(root, args, None)? else {
        return Ok(true);
    };
    present_run(
        root,
        &report,
        runner::Operation::Check,
        format,
        args.report,
        args.report_level,
        args.fail_level,
    )?;
    Ok(!report.failed_at(args.fail_level))
}

/// Profiles the same check `quality check` runs, with the same strictness and failures.
fn perf_check(root: &Path, args: &cli::PerfCheckArgs) -> Result<bool> {
    let session = crate::perf::Session::begin();
    let live = match args.format {
        cli::CiOutputFormat::Pretty => cli::OutputFormat::Pretty,
        cli::CiOutputFormat::Json => cli::OutputFormat::Json,
    };
    let (report, check, _) =
        run_check(root, args.check_args(), Some(live))?.context("a profiled check always runs")?;
    crate::perf::finish_check(
        root,
        session,
        &report,
        !report.failed_at(check.fail_level),
        crate::perf::CheckOptions {
            quick: check.quick,
            strict: check.strict,
            budget: args.budget,
            retain: !args.no_history,
            threshold_percent: args.threshold,
        },
        args.format,
    )
}

/// Resolves and runs a check. `None` means a plan was printed instead. `format` overrides
/// the configured report format, which decides whether live progress is drawn.
fn run_check(
    root: &Path,
    mut args: CheckArgs,
    format: Option<cli::OutputFormat>,
) -> Result<Option<(runner::RunReport, CheckArgs, cli::OutputFormat)>> {
    let timer = std::time::Instant::now();
    let project = Project::discover(root)?;
    let (mut config, added) = workflow::resolve_with_ids(&project, args.quick)?;
    crate::perf::phase("discover", timer.elapsed());
    let timer = std::time::Instant::now();
    if config.profile == Some(cli::PresetProfile::Strict) {
        args.strict = true;
        args.require_checks |= !args.quick;
    }
    if args.strict {
        args.report_level = cli::Severity::Info;
        args.fail_level = cli::Severity::Info;
    }
    let findings = deploy::audit::inspect(root, &config)?;
    if args.dry_run || args.explain {
        // A plan has no diagnostic records. Keep its existing error contract.
        deploy::audit::enforce(&findings)?;
    } else if !findings.is_empty() {
        let report = runner::RunReport::deployment_failure(
            findings,
            execution_settings(args.execution, args.require_checks),
        );
        let format = format.unwrap_or_else(|| resolve_format(args.format, &config));
        return Ok(Some((report, args, format)));
    }
    let mut adapters = prepare_selection(&config, std::mem::take(&mut args.adapters))?;
    let changes = if args.quick
        && args.changed.is_none()
        && env::var_os(hooks::HOOK_VARIABLE).is_some_and(|event| event == "pre-commit")
    {
        changes::staged(root).ok()
    } else if args.changed.is_some() || args.full || args.strict && !args.quick {
        discover_changes(root, args.changed.as_deref())?
    } else {
        workflow::base(root, config.profile, args.quick)
            .and_then(|base| discover_changes(root, Some(base)).ok().flatten())
            .filter(|changes| !changes.files.is_empty())
    };
    select_conditional(
        root,
        &mut config,
        &added,
        &mut adapters,
        args.full,
        changes.as_ref(),
    );
    crate::perf::phase("select", timer.elapsed());
    if args.github_output || matches!(args.format, Some(cli::OutputFormat::Json)) && args.dry_run {
        runner::write_check_plan(
            &project,
            &config,
            changes.as_ref(),
            &adapters,
            args.require_checks,
            !args.no_cache,
            args.github_output,
        )?;
        return Ok(None);
    }
    if args.dry_run && !matches!(args.format, None | Some(cli::OutputFormat::Pretty)) {
        anyhow::bail!("`--dry-run` prints text, or JSON with `--format json`");
    }
    if args.dry_run || args.explain {
        runner::print_check_plan(
            &project,
            &config,
            changes.as_ref(),
            &adapters,
            args.require_checks,
            args.explain,
            !args.no_cache,
        )?;
        return Ok(None);
    }
    let format = format.unwrap_or_else(|| resolve_format(args.format, &config));
    args.no_cache |= !config.cache.enabled;
    let timer = std::time::Instant::now();
    let baseline_path = config.baseline_path(root);
    let settled = baseline::settlement(&baseline_path)?;
    let has_baseline = baseline_path.exists();
    crate::perf::phase("baseline", timer.elapsed());
    for note in crate::environment::worktrees(root) {
        eprintln!("quality: {note}");
    }
    let live = live_progress(format, "Checking");
    let report = runner::execute(
        &project,
        &config,
        runner::Operation::Check,
        runner::FailurePolicy {
            // A baseline can suppress raw failures after the run.
            stop_at: (args.fail_fast && !has_baseline).then_some(args.fail_level),
            fail_level: Some(args.fail_level),
            strict_results: args.strict,
            settles: &settled,
        },
        changes.as_ref(),
        &adapters,
        runner::ExecutionSettings {
            cache: !args.no_cache,
            ..execution_settings(args.execution, args.require_checks)
        },
    );
    drop(live);
    let mut report = report?;
    let timer = std::time::Instant::now();
    baseline::apply(&mut report, &baseline_path)?;
    crate::perf::phase("baseline", timer.elapsed());
    if args.strict {
        report.enforce_strict();
    }
    Ok(Some((report, args, format)))
}

fn format(root: &Path, args: FormatArgs) -> Result<bool> {
    let (operation, verb) = if args.check {
        (runner::Operation::CheckFormat, "Checking formatting")
    } else {
        (runner::Operation::Format, "Formatting")
    };
    rewrite(
        root,
        operation,
        verb,
        FixArgs {
            adapters: args.adapters,
            execution: args.execution,
            format: args.format,
            report: args.report,
            changed: args.changed,
        },
    )
}

fn fix(root: &Path, args: FixArgs) -> Result<bool> {
    rewrite(root, runner::Operation::Fix, "Fixing", args)
}

fn rewrite(
    root: &Path,
    operation: runner::Operation,
    verb: &'static str,
    args: FixArgs,
) -> Result<bool> {
    let config = Config::load_or_default(root)?;
    let adapters = prepare_selection(&config, args.adapters)?;
    let changes = discover_changes(root, args.changed.as_deref())?;
    let format = resolve_format(args.format, &config);
    let live = live_progress(format, verb);
    let report = runner::execute(
        &Project::discover(root)?,
        &config,
        operation,
        // No baseline applies: only a pass unblocks dependents.
        runner::FailurePolicy::strict(None),
        changes.as_ref(),
        &adapters,
        execution_settings(args.execution, false),
    );
    drop(live);
    let report = report?;
    present_run(
        root,
        &report,
        operation,
        format,
        args.report,
        cli::Severity::Info,
        cli::Severity::Info,
    )?;
    Ok(!report.failed())
}

fn ci(root: &Path, command: CiCommand) -> Result<bool> {
    match command {
        CiCommand::Incremental { command } => return crate::incremental::run(root, command),
        CiCommand::Flaky { history, format } => return crate::flaky::run(root, &history, format),
        CiCommand::Parity { options, evidence } => {
            return crate::readiness_cli::parity(root, options, evidence.as_deref());
        }
        CiCommand::Diagnose(args) => return crate::readiness_cli::report(root, args, false),
        CiCommand::Readiness(args) => return crate::readiness_cli::generate(root, args),
        CiCommand::Github(options) => {
            let path = github_workflow::generate(root, options)?;
            println!("Created {}", display_path(&path));
        }
        CiCommand::Plan {
            hook,
            format,
            strict,
        } => {
            let config = workflow::hooks(root)?;
            let plan = local_ci::plan(root, &config, &hook)?;
            let ok = !strict || plan.summary.uncovered == 0;
            local_ci::print_plan(&plan, format, ok)?;
            return Ok(ok);
        }
        CiCommand::Local {
            hook,
            step,
            format,
            report: report_path,
            no_history,
            max_output_bytes,
            args,
        } => {
            let config = workflow::hooks(root)?;
            let report = local_ci::execute(
                root,
                &config,
                &hook,
                local_ci::RunMode::Local {
                    step: step.map(std::num::NonZeroUsize::get),
                },
                &args,
                max_output_bytes.get(),
                matches!(format, cli::CiOutputFormat::Pretty),
            )?;
            if let Some(path) = report_path {
                let path = root.join(path);
                local_ci::write_report(&report, &path)?;
                eprintln!("Wrote local CI report to {}", display_path(&path));
            }
            if !no_history {
                retain_local_ci_history(root, &config, &report);
            }
            local_ci::print_report(&report, format)?;
            return Ok(report.passed());
        }
        CiCommand::History {
            hook,
            limit,
            budget_seconds,
            format,
        } => local_ci::print_history(
            root,
            hook.as_deref(),
            limit.get(),
            budget_seconds.map(std::num::NonZeroU64::get),
            format,
        )?,
        CiCommand::Show { run, hook, format } => {
            local_ci::print_history_run(root, hook.as_deref(), &run, format)?;
        }
        CiCommand::Compare {
            base,
            head,
            hook,
            format,
        } => local_ci::print_comparison(
            root,
            hook.as_deref(),
            base.as_deref(),
            head.as_deref(),
            format,
        )?,
    }
    Ok(true)
}

fn create_baseline(root: &Path, command: BaselineCommand) -> Result<()> {
    let execution = match &command {
        BaselineCommand::Create { execution, .. } | BaselineCommand::Migrate { execution, .. } => {
            *execution
        }
    };
    let project = Project::discover(root)?;
    let config = workflow::resolve(&project, false)?;
    let report = runner::execute(
        &project,
        &config,
        runner::Operation::Check,
        runner::FailurePolicy {
            stop_at: None,
            fail_level: None,
            strict_results: false,
            // Findings it records must not keep dependents from reporting theirs.
            settles: &baseline::recordable,
        },
        None,
        &AdapterSelection::default(),
        // A baseline records what the analyzers report now, never a reused pass.
        runner::ExecutionSettings {
            cache: false,
            ..execution_settings(execution, false)
        },
    )?;
    let (output, force) = match command {
        BaselineCommand::Migrate { tool, write, .. } => {
            return baseline::migrate(&report, &config.baseline_path(root), &tool, write);
        }
        BaselineCommand::Create { output, force, .. } => (output, force),
    };
    let path = output.map_or_else(|| config.baseline_path(root), |path| root.join(path));
    let summary = baseline::create(&report, &path, force)?;
    println!(
        "Created {} with {} ({})",
        display_path(&path),
        crate::term::plural(summary.findings, "finding"),
        crate::term::plural(summary.occurrences, "occurrence")
    );
    println!("Commit this file; future checks will report only new findings.");
    Ok(())
}

fn import_tasks(root: &Path, command: TasksCommand) -> Result<()> {
    let (script, dry_run, independent, independent_known, force, gate, format) = match command {
        TasksCommand::Import {
            format,
            script,
            dry_run,
            independent,
            independent_known,
            force,
            gate,
        } => (
            script,
            dry_run,
            independent,
            independent_known,
            force,
            gate,
            format,
        ),
        TasksCommand::Presets { write, format } => return task_presets(root, write, format),
    };
    let config = Config::load_or_default(root)?;
    let plan = task_import::plan(
        &Project::discover(root)?,
        &config,
        &task_import::ImportOptions {
            script,
            gate,
            independent,
            independent_known,
        },
    )?;
    if matches!(format, cli::CiOutputFormat::Json) {
        let applied = if dry_run {
            None
        } else {
            Some(task_import::apply(root, config, &plan, force)?)
        };
        println!(
            "{}",
            serde_json::json!({
                "schema_version":1, "ok":true, "dry_run":dry_run,
                "script":plan.script, "manager":plan.manager, "tasks":plan.tasks, "replaces":plan.replaces,
                "path":applied.as_ref().map(|result| &result.path),
                "preserved":applied.map(|result| result.preserved)
            })
        );
        return Ok(());
    }
    print!("{}", task_import::render(&plan));
    if dry_run {
        println!("\nPreview only; quality.yml would gain:\n");
        print!("{}", task_import::render_tasks(&plan)?);
        return Ok(());
    }
    let applied = task_import::apply(root, config, &plan, force)?;
    println!("\nUpdated {}", display_path(&applied.path));
    if applied.preserved {
        println!("Only the tasks block changed; comments and formatting elsewhere are kept.");
    } else {
        println!(
            "quality.yml uses a layout that could not be edited in place, so it was rewritten from its parsed form; comments below the header are not kept."
        );
    }
    println!("Next: quality check --dry-run --explain && quality check");
    Ok(())
}

/// Lists the `uses` presets that quality.yml entries match exactly, and with `write`
/// rewrites those entries in place. Nothing changes without `write`.
fn task_presets(root: &Path, write: bool, format: cli::AdoptionFormat) -> Result<()> {
    let path = root.join("quality.yml");
    // The atomic write would replace the link with a file and leave its target unchanged.
    anyhow::ensure!(
        !write || !path.is_symlink(),
        "refusing to replace linked quality.yml. Run `quality tasks presets` without --write and apply the suggestions to the shared file."
    );
    let report = ecosystem_presets::report(root)?;
    let migration = if write && !report.suggestions.is_empty() {
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("could not read {}", display_path(&path)))?;
        let migration = ecosystem_presets::migrate_text(&text, &path)?;
        if !migration.applied.is_empty() {
            crate::atomic::write(&path, migration.text.as_bytes())
                .with_context(|| format!("could not write {}", display_path(&path)))?;
        }
        Some(migration)
    } else {
        None
    };
    if matches!(format, cli::AdoptionFormat::Json) {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "schema_version":1,"ok":true,
                "adopted": report.adopted,
                "suggestions": report.suggestions,
                "applied": migration.as_ref().map(|migration| &migration.applied),
                "skipped": migration.as_ref().map(|migration| &migration.skipped),
            }))?
        );
        return Ok(());
    }
    if !report.adopted.is_empty() {
        println!("Using presets:");
        for adopted in &report.adopted {
            println!("  {}: uses {}", adopted.location, adopted.preset);
        }
    }
    if report.suggestions.is_empty() {
        let other = if report.adopted.is_empty() {
            ""
        } else {
            " other"
        };
        println!("No{other} task or hook step matches a preset exactly.");
        return Ok(());
    }
    if let Some(migration) = migration {
        if !migration.applied.is_empty() {
            println!("Updated quality.yml; comments and formatting elsewhere are kept:");
            for applied in &migration.applied {
                println!("  {}: uses {}", applied.location, applied.preset);
            }
        }
        if !migration.skipped.is_empty() {
            println!("Left unchanged, because a comment or the layout would not survive the edit:");
            for skipped in &migration.skipped {
                println!("  {}: uses {}", skipped.location, skipped.preset);
            }
        }
        return Ok(());
    }
    println!("Can name a preset without changing what runs:");
    for suggestion in &report.suggestions {
        let keeps = if suggestion.overrides.is_empty() {
            String::new()
        } else {
            format!(" (keeps {})", suggestion.overrides.join(", "))
        };
        println!(
            "  {}: uses {}{keeps}",
            suggestion.location, suggestion.preset
        );
    }
    println!("Run `quality tasks presets --write` to rewrite them in quality.yml.");
    Ok(())
}

fn pull(root: &Path, args: &[OsString]) -> Result<bool> {
    // The same hooks as install, status and `hooks run`, including a profile's inferred gates.
    let config = workflow::hooks(root)?;
    // A pull without its gate would look checked when nothing ran.
    if !config.hooks.contains_key("pre-pull") {
        anyhow::bail!(
            "`quality pull` runs the `pre-pull` gate before pulling, and quality.yml configures none; add `hooks.pre-pull` or run `git pull`"
        );
    }
    if !run_hook(root, &config, "pre-pull", args)? {
        return Ok(false);
    }
    let status = std::process::Command::new("git")
        .arg("pull")
        .args(args)
        .current_dir(root)
        .status()
        .context("could not start git pull")?;
    if !status.success() {
        // Scripts can tell Git's failures apart by its own exit code.
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(true)
}

fn run_hook(root: &Path, config: &Config, event: &str, args: &[OsString]) -> Result<bool> {
    if !config.hooks.contains_key(event) {
        // Git shares one hooks directory between every worktree, so an older branch or
        // worktree whose quality.yml does not configure this event still runs the launcher.
        if event != "pre-pull" && config::is_hook_event(event) && hooks::launched_by_git(event) {
            eprintln!(
                "quality: skipped the {event} hook, which quality.yml in {} does not configure",
                root.display()
            );
            return Ok(true);
        }
        // A direct call, such as from CI or a typing mistake, names a gate that must run.
        let mut configured: Vec<&str> = config.hooks.keys().map(String::as_str).collect();
        configured.sort_unstable();
        let configured = if configured.is_empty() {
            "none".to_owned()
        } else {
            configured.join(", ")
        };
        if !config::is_hook_event(event) {
            anyhow::bail!(
                "`{event}` is not a Git hook; quality.yml in {} configures: {configured}",
                root.display()
            );
        }
        anyhow::bail!(
            "quality.yml in {} does not configure the `{event}` hook; it configures: {configured}. Add `hooks.{event}` or run a configured hook",
            root.display()
        );
    }
    let staged = (event == "pre-commit")
        .then(|| hooks::index_snapshot(root))
        .flatten();
    let report = local_ci::execute(
        root,
        config,
        event,
        local_ci::RunMode::Hook,
        args,
        1024 * 1024,
        true,
    )?;
    if !report.passed()
        && let Some(staged) = staged
    {
        hooks::check_recovery(root, &staged);
    }
    retain_local_ci_history(root, config, &report);
    local_ci::print_report(&report, cli::CiOutputFormat::Pretty)?;
    Ok(report.passed())
}

/// The report format: `--format` when given, otherwise `output` from quality.yml.
/// A coding agent gets the agent report in place of `pretty`, which is written for
/// a person; a machine-readable `output` is for a program and stays as configured.
fn resolve_format(flag: Option<cli::OutputFormat>, config: &Config) -> cli::OutputFormat {
    flag.unwrap_or_else(|| match config.output_format() {
        cli::OutputFormat::Pretty if term::terminal().agent.is_some() => cli::OutputFormat::Agent,
        configured => configured,
    })
}

/// Live progress for the operations that run tools, in the report a person reads.
fn live_progress(format: cli::OutputFormat, verb: &'static str) -> Option<progress::Live> {
    matches!(format, cli::OutputFormat::Pretty)
        .then(|| progress::start(term::terminal(), verb))
        .flatten()
}

fn prepare_selection(config: &Config, mut selection: AdapterSelection) -> Result<AdapterSelection> {
    selection.normalize();
    let ids: Vec<_> = selection
        .only
        .iter()
        .chain(&selection.exclude)
        .cloned()
        .collect();
    config.validate_adapter_selection(&ids)?;
    Ok(selection)
}

fn execution_settings(
    options: cli::ExecutionOptions,
    require_checks: bool,
) -> runner::ExecutionSettings {
    let defaults = runner::ExecutionSettings::default();
    runner::ExecutionSettings {
        job_budget: options.job_budget.map(std::num::NonZeroUsize::get),
        jobs: options
            .jobs
            .map_or(defaults.jobs, std::num::NonZeroUsize::get),
        timeout_seconds: options.timeout_seconds.map(std::num::NonZeroU64::get),
        max_output_bytes: options.max_output_bytes.get(),
        require_checks,
        cache: defaults.cache,
    }
}

fn discover_changes(root: &Path, base: Option<&str>) -> Result<Option<changes::ChangeSet>> {
    let Some(base) = base else {
        return Ok(None);
    };
    let mut changes = changes::discover(root, base)?;
    changes.include_link_targets(root)?;
    Ok(Some(changes))
}

fn present_run(
    root: &Path,
    run_report: &runner::RunReport,
    operation: runner::Operation,
    format: cli::OutputFormat,
    report_path: Option<PathBuf>,
    report_level: cli::Severity,
    fail_level: cli::Severity,
) -> Result<()> {
    if let Some(report_path) = report_path {
        let report_path = root.join(report_path);
        output::write_sarif(run_report, &report_path, report_level, root)?;
        eprintln!("Wrote SARIF report to {}", display_path(&report_path));
    }
    output::print_run(
        run_report,
        operation,
        format,
        report_level,
        fail_level,
        root,
    )
}

fn retain_local_ci_history(root: &Path, config: &Config, report: &local_ci::LocalCiReport) {
    if let Err(error) = local_ci::retain_report(root, config, report) {
        eprintln!("Warning: could not retain local CI history: {error:#}");
    }
}

/// A path as someone in the current directory would write it.
pub fn display_path(path: &Path) -> String {
    path.strip_prefix(env::current_dir().unwrap_or_default())
        .unwrap_or(path)
        .display()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn depends(ids: &[&str]) -> config::TaskConfig {
        config::TaskConfig {
            depends_on: ids.iter().map(|id| (*id).to_owned()).collect(),
            ..config::TaskConfig::default()
        }
    }

    #[test]
    fn only_browser_selects_its_build_prerequisites_transitively() {
        let mut config = Config::default();
        for (id, task) in [
            ("auto-browser", depends(&["site-build"])),
            ("site-build", depends(&["generate"])),
            // A cycle and an unknown dependency must not loop or panic.
            ("generate", depends(&["site-build", "missing"])),
            ("unrelated", depends(&[])),
        ] {
            config.tasks.insert(id.to_owned(), task);
        }
        let mut selection = AdapterSelection {
            only: vec!["auto-browser".to_owned()],
            exclude: Vec::new(),
        };
        select_conditional(
            Path::new("."),
            &mut config,
            &["auto-browser".to_owned()],
            &mut selection,
            false,
            None,
        );
        assert_eq!(
            selection.only,
            ["auto-browser", "generate", "missing", "site-build"]
        );
    }
}
