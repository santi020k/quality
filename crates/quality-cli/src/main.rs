mod atomic;
mod baseline;
mod cache;
mod capture;
mod changes;
mod cli;
mod commit;
mod config;
mod deploy;
mod diagnostics;
mod git;
mod hooks;
mod impact;
mod local_ci;
mod output;
mod presets;
mod process;
mod progress;
mod project;
mod release;
mod repositories;
mod runner;
mod stack;
mod task_import;
mod term;
mod tools;
mod version_pin;

use std::env;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{CommandFactory, FromArgMatches};

use crate::cli::{
    AdapterSelection, BaselineCommand, CiCommand, Cli, Command, GithubWorkflowOptions,
    HooksCommand, InstructionsFormat, PresetCommand, TasksCommand,
};
use crate::config::Config;
use crate::project::Project;

fn main() {
    #[cfg(unix)]
    let _signals = match process::SignalForwarding::install() {
        Ok(signals) => signals,
        Err(error) => {
            eprintln!("quality: could not install analyzer signal forwarding: {error}");
            std::process::exit(2);
        }
    };
    if let Err(error) = run() {
        let term = term::terminal();
        if term.rich {
            eprintln!(
                "{} {}",
                term.style.red(term.symbols.cross),
                term.style.red(&format!("{error:#}"))
            );
        } else {
            eprintln!("quality: {error:#}");
        }
        std::process::exit(2);
    }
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

fn run() -> Result<()> {
    // A coding agent reads help without colors, whatever its terminal says.
    let color = if term::terminal().agent.is_some() {
        clap::ColorChoice::Never
    } else {
        clap::ColorChoice::Auto
    };
    let cli = Cli::from_arg_matches(&Cli::command().color(color).get_matches())
        .unwrap_or_else(|error| error.exit());
    if let Command::Completions { shell } = &cli.command {
        clap_complete::generate(
            *shell,
            &mut Cli::command(),
            "quality",
            &mut std::io::stdout(),
        );
        return Ok(());
    }
    if let Command::Instructions { format } = &cli.command {
        match format {
            InstructionsFormat::Agents => {
                print!(
                    "{}",
                    include_str!("../../../templates/agent-instructions.md")
                );
            }
        }
        return Ok(());
    }
    let root = cli
        .root
        .unwrap_or(env::current_dir().context("could not determine the current directory")?)
        .canonicalize()
        .context("project root does not exist")?;
    // The stack check reports an old pin, so it must also run where another version is pinned.
    if let Command::Stack { command } = cli.command {
        if !stack::run(&root, command)? {
            std::process::exit(1);
        }
        return Ok(());
    }
    version_pin::enforce(&root)?;
    if let Command::Repositories { command } = cli.command {
        return repositories::run(&root, command);
    }
    if let Command::Impact { command } = cli.command {
        return impact::run(&root, command);
    }
    if let Command::Cache { command } = cli.command {
        let config = Config::load_or_default(&root)?;
        return cache::run(&root, &config.cache, command);
    }
    if let Command::Commit { command } = cli.command {
        let config = Config::load_or_default(&root)?;
        if !commit::run(&root, config.commit.as_ref(), command)? {
            std::process::exit(1);
        }
        return Ok(());
    }
    if let Command::Release { command } = cli.command {
        let config = Config::load_or_default(&root)?;
        if !release::run(&root, config.release.as_ref(), command)? {
            std::process::exit(1);
        }
        return Ok(());
    }
    if let Command::Deploy { command } = cli.command {
        if !deploy::run(&root, &Config::load_or_default(&root)?, command)? {
            std::process::exit(1);
        }
        return Ok(());
    }
    let discover_project = || Project::discover(&root);

    match cli.command {
        Command::Init {
            force,
            dry_run,
            gate,
        } => {
            let path = root.join("quality.yml");
            if dry_run {
                print!(
                    "{}",
                    config::initial_text_with_gate(&discover_project()?, gate)?
                );
            } else {
                let project = discover_project()?;
                config::write_initial_with_gate(&path, &project, force, gate)?;
                println!("Created {}", display_path(&path));
                let config = Config::load_or_default(&root)?;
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
                    println!(
                        "and declaring `inputs` on a task lets unchanged runs reuse its pass."
                    );
                }
                println!("Next: quality doctor && quality check");
            }
        }
        Command::Preset { command } => match command {
            PresetCommand::List => presets::print_list(),
            PresetCommand::Show { profile } => presets::print_profile(profile),
            PresetCommand::Apply {
                profile,
                dry_run,
                force,
                install,
                only,
                gate,
            } => presets::apply(
                &discover_project()?,
                profile,
                &only,
                gate,
                dry_run,
                force,
                install,
            )?,
            PresetCommand::Diff => {
                if presets::diff(&discover_project()?)? {
                    std::process::exit(1);
                }
            }
            PresetCommand::Update {
                dry_run,
                force,
                install,
            } => presets::update(&discover_project()?, dry_run, force, install)?,
            PresetCommand::Setup { install } => presets::setup(&discover_project()?, install)?,
        },
        Command::Doctor { format } => {
            let config = Config::load_or_default(&root)?;
            let report = runner::doctor(&discover_project()?, &config);
            let format = format.unwrap_or(if term::terminal().agent.is_some() {
                cli::OutputFormat::Agent
            } else {
                cli::OutputFormat::Pretty
            });
            output::print_doctor(&report, format)?;
            if report.has_errors() {
                std::process::exit(1);
            }
        }
        Command::Check {
            dry_run,
            explain,
            adapters,
            execution,
            format,
            report: report_path,
            fail_fast,
            changed,
            report_level,
            fail_level,
            require_checks,
            no_cache,
        } => {
            let config = Config::load_or_default(&root)?;
            let adapters = prepare_selection(&config, adapters)?;
            let mut changes = discover_changes(&root, changed.as_deref())?;
            if let Some(changes) = &mut changes {
                changes.include_link_targets(&root)?;
            }
            if dry_run {
                runner::print_check_plan(
                    &discover_project()?,
                    &config,
                    changes.as_ref(),
                    &adapters,
                    require_checks,
                    explain,
                    !no_cache,
                )?;
                return Ok(());
            }
            let format = resolve_format(format, &config);
            let settled = baseline::settlement(&config.baseline_path(&root))?;
            let live = live_progress(format, "Checking");
            let report = runner::execute(
                &discover_project()?,
                &config,
                runner::Operation::Check,
                runner::FailurePolicy {
                    // A baseline can suppress raw failures after the run.
                    stop_at: (fail_fast && !config.baseline_path(&root).exists())
                        .then_some(fail_level),
                    settles: &settled,
                },
                changes.as_ref(),
                &adapters,
                runner::ExecutionSettings {
                    cache: !no_cache,
                    ..execution_settings(execution, require_checks)
                },
            );
            drop(live);
            let mut report = report?;
            baseline::apply(&mut report, &config.baseline_path(&root))?;
            present_run(
                &root,
                &report,
                runner::Operation::Check,
                format,
                report_path,
                report_level,
                fail_level,
            )?;
            if report.failed_at(fail_level) {
                std::process::exit(1);
            }
        }
        Command::Format {
            adapters,
            execution,
            check,
            format,
            report: report_path,
            changed,
        } => {
            let config = Config::load_or_default(&root)?;
            let adapters = prepare_selection(&config, adapters)?;
            let operation = if check {
                runner::Operation::CheckFormat
            } else {
                runner::Operation::Format
            };
            let changes = discover_changes(&root, changed.as_deref())?;
            let format = resolve_format(format, &config);
            let live = live_progress(
                format,
                if check {
                    "Checking formatting"
                } else {
                    "Formatting"
                },
            );
            let report = runner::execute(
                &discover_project()?,
                &config,
                operation,
                // No baseline applies: only a pass unblocks dependents.
                runner::FailurePolicy::strict(None),
                changes.as_ref(),
                &adapters,
                execution_settings(execution, false),
            );
            drop(live);
            let report = report?;
            present_run(
                &root,
                &report,
                operation,
                format,
                report_path,
                cli::Severity::Info,
                cli::Severity::Info,
            )?;
            if report.failed() {
                std::process::exit(1);
            }
        }
        Command::Fix {
            adapters,
            execution,
            format,
            report: report_path,
            changed,
        } => {
            let config = Config::load_or_default(&root)?;
            let adapters = prepare_selection(&config, adapters)?;
            let changes = discover_changes(&root, changed.as_deref())?;
            let format = resolve_format(format, &config);
            let live = live_progress(format, "Fixing");
            let report = runner::execute(
                &discover_project()?,
                &config,
                runner::Operation::Fix,
                // No baseline applies: only a pass unblocks dependents.
                runner::FailurePolicy::strict(None),
                changes.as_ref(),
                &adapters,
                execution_settings(execution, false),
            );
            drop(live);
            let report = report?;
            present_run(
                &root,
                &report,
                runner::Operation::Fix,
                format,
                report_path,
                cli::Severity::Info,
                cli::Severity::Info,
            )?;
            if report.failed() {
                std::process::exit(1);
            }
        }
        Command::Ci { command } => match command {
            CiCommand::Github(options) => {
                let path = generate_github_workflow(&root, options)?;
                println!("Created {}", display_path(&path));
            }
            CiCommand::Plan {
                hook,
                format,
                strict,
            } => {
                let config = Config::load_or_default(&root)?;
                let plan = local_ci::plan(&root, &config, &hook)?;
                local_ci::print_plan(&plan, format)?;
                if strict && plan.summary.uncovered > 0 {
                    std::process::exit(1);
                }
            }
            CiCommand::Local {
                hook,
                step,
                format,
                report,
                no_history,
                max_output_bytes,
                args,
            } => {
                let config = Config::load_or_default(&root)?;
                let report_data = local_ci::execute(
                    &root,
                    &config,
                    &hook,
                    local_ci::RunMode::Local {
                        step: step.map(std::num::NonZeroUsize::get),
                    },
                    &args,
                    max_output_bytes.get(),
                    matches!(format, cli::CiOutputFormat::Pretty),
                )?;
                if let Some(path) = report {
                    let path = if path.is_absolute() {
                        path
                    } else {
                        root.join(path)
                    };
                    local_ci::write_report(&report_data, &path)?;
                    eprintln!("Wrote local CI report to {}", display_path(&path));
                }
                if !no_history {
                    retain_local_ci_history(&root, &config, &report_data);
                }
                local_ci::print_report(&report_data, format)?;
                if !report_data.passed() {
                    std::process::exit(1);
                }
            }
            CiCommand::History {
                hook,
                limit,
                format,
            } => {
                local_ci::print_history(&root, hook.as_deref(), limit.get(), format)?;
            }
            CiCommand::Show { run, hook, format } => {
                local_ci::print_history_run(&root, hook.as_deref(), &run, format)?;
            }
            CiCommand::Compare {
                base,
                head,
                hook,
                format,
            } => {
                local_ci::print_comparison(
                    &root,
                    hook.as_deref(),
                    base.as_deref(),
                    head.as_deref(),
                    format,
                )?;
            }
        },
        Command::Baseline { command } => match command {
            BaselineCommand::Create {
                output,
                force,
                execution,
            } => {
                let config = Config::load_or_default(&root)?;
                let report = runner::execute(
                    &discover_project()?,
                    &config,
                    runner::Operation::Check,
                    runner::FailurePolicy {
                        stop_at: None,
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
                let path = output
                    .map(|path| {
                        if path.is_absolute() {
                            path
                        } else {
                            root.join(path)
                        }
                    })
                    .unwrap_or_else(|| config.baseline_path(&root));
                let summary = baseline::create(&report, &path, force)?;
                println!(
                    "Created {} with {} findings ({} occurrences)",
                    display_path(&path),
                    summary.findings,
                    summary.occurrences
                );
                println!("Commit this file; future checks will report only new findings.");
            }
        },
        Command::Completions { .. } => unreachable!("completions return before project discovery"),
        Command::Instructions { .. } => {
            unreachable!("instructions return before project discovery")
        }
        Command::Repositories { .. } => {
            unreachable!("repositories return before project discovery")
        }
        Command::Impact { .. } => unreachable!("impact returns before project discovery"),
        Command::Stack { .. } => unreachable!("stack returns before project discovery"),
        Command::Commit { .. } => unreachable!("commit returns before project discovery"),
        Command::Release { .. } => unreachable!("release returns before project discovery"),
        Command::Deploy { .. } => unreachable!("deploy returns before project discovery"),
        Command::Cache { .. } => unreachable!("cache returns before project discovery"),
        Command::Tasks {
            command:
                TasksCommand::Import {
                    script,
                    dry_run,
                    independent,
                    independent_known,
                    force,
                    gate,
                },
        } => {
            let config = Config::load_or_default(&root)?;
            let plan = task_import::plan(
                &discover_project()?,
                &config,
                &task_import::ImportOptions {
                    script,
                    gate,
                    independent,
                    independent_known,
                },
            )?;
            print!("{}", task_import::render(&plan));
            if dry_run {
                println!("\nPreview only; quality.yml would gain:\n");
                print!("{}", task_import::render_tasks(&plan)?);
            } else {
                let applied = task_import::apply(&root, config, &plan, force)?;
                println!("\nUpdated {}", display_path(&applied.path));
                if applied.preserved {
                    println!(
                        "Only the tasks block changed; comments and formatting elsewhere are kept."
                    );
                } else {
                    println!(
                        "quality.yml uses a layout that could not be edited in place, so it was rewritten from its parsed form; comments below the header are not kept."
                    );
                }
                println!("Next: quality check --dry-run --explain && quality check");
            }
        }
        Command::Pull { args } => {
            let config = Config::load_or_default(&root)?;
            // A pull without its gate would look checked when nothing ran.
            if !config.hooks.contains_key("pre-pull") {
                anyhow::bail!(
                    "`quality pull` runs the `pre-pull` gate before pulling, and quality.yml configures none; add `hooks.pre-pull` or run `git pull`"
                );
            }
            run_hook(&root, &config, "pre-pull", &args)?;
            let status = std::process::Command::new("git")
                .arg("pull")
                .args(args)
                .current_dir(&root)
                .status()
                .context("could not start git pull")?;
            if !status.success() {
                std::process::exit(status.code().unwrap_or(1));
            }
        }
        Command::Hooks { command } => {
            let config = Config::load_or_default(&root)?;
            match command {
                HooksCommand::Install => hooks::install(&root, &config)?,
                HooksCommand::Status => hooks::status(&root, &config)?,
                HooksCommand::Uninstall => hooks::uninstall(&root, &config)?,
                HooksCommand::Run { event, args } => {
                    run_hook(&root, &config, &event, &args)?;
                }
            }
        }
    }

    Ok(())
}

fn run_hook(
    root: &std::path::Path,
    config: &Config,
    event: &str,
    args: &[std::ffi::OsString],
) -> Result<()> {
    let report = local_ci::execute(
        root,
        config,
        event,
        local_ci::RunMode::Hook,
        args,
        1024 * 1024,
        true,
    )?;
    retain_local_ci_history(root, config, &report);
    local_ci::print_report(&report, cli::CiOutputFormat::Pretty)?;
    if !report.passed() {
        std::process::exit(1);
    }
    Ok(())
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
        jobs: options
            .jobs
            .map_or(defaults.jobs, std::num::NonZeroUsize::get),
        timeout_seconds: options.timeout_seconds.map(std::num::NonZeroU64::get),
        max_output_bytes: options.max_output_bytes.get(),
        require_checks,
        cache: defaults.cache,
    }
}

fn discover_changes(
    root: &std::path::Path,
    base: Option<&str>,
) -> Result<Option<changes::ChangeSet>> {
    base.map(|base| changes::discover(root, base)).transpose()
}

fn present_run(
    root: &std::path::Path,
    run_report: &runner::RunReport,
    operation: runner::Operation,
    format: cli::OutputFormat,
    report_path: Option<PathBuf>,
    report_level: cli::Severity,
    fail_level: cli::Severity,
) -> Result<()> {
    if let Some(report_path) = report_path {
        let report_path = if report_path.is_absolute() {
            report_path
        } else {
            root.join(report_path)
        };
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

fn retain_local_ci_history(
    root: &std::path::Path,
    config: &Config,
    report: &local_ci::LocalCiReport,
) {
    if let Err(error) = local_ci::retain_report(root, config, report) {
        eprintln!("Warning: could not retain local CI history: {error:#}");
    }
}

fn generate_github_workflow(
    root: &std::path::Path,
    options: GithubWorkflowOptions,
) -> Result<PathBuf> {
    let path = root.join(".github/workflows/quality.yml");
    if path.exists() && !options.force {
        anyhow::bail!(
            "{} already exists; pass --force to replace it",
            display_path(&path)
        );
    }
    let workflow = if let Some(reference) = options.shared_ref.as_deref() {
        let command = options
            .command
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("--command is required with --shared-ref"))?;
        render_shared_github_workflow(
            root,
            reference,
            command,
            options.pull_request_command.as_deref(),
            options.turbo_cache,
        )?
    } else {
        let install_command = options.install.as_deref().ok_or_else(|| {
            anyhow::anyhow!("--install is required unless --shared-ref is provided")
        })?;
        validate_single_line("--install", install_command)?;
        let project = Project::discover(root)?;
        let runner = if project.has_file("Package.swift") || project.path_contains(".xcodeproj/") {
            "macos-latest"
        } else {
            "ubuntu-latest"
        };
        let setup = github_project_setup(&project, install_command);
        include_str!("../../../templates/github-actions.yml")
            .replace("__QUALITY_RUNNER__", runner)
            .replace("__QUALITY_PROJECT_SETUP__", &setup)
            .replace("__QUALITY_INSTALL_COMMAND__", install_command)
    };
    atomic::write(&path, workflow.as_bytes())
        .with_context(|| format!("could not write {}", path.display()))?;
    Ok(path)
}

fn render_shared_github_workflow(
    root: &std::path::Path,
    reference: &str,
    command: &str,
    pull_request_command: Option<&str>,
    turbo_cache: bool,
) -> Result<String> {
    validate_single_line("--shared-ref", reference)?;
    validate_single_line("--command", command)?;
    if reference.contains('@') || reference.chars().any(char::is_whitespace) {
        anyhow::bail!("--shared-ref must be a tag or commit without whitespace or @");
    }
    if !root.join("pnpm-lock.yaml").is_file() {
        anyhow::bail!("--shared-ref requires a pnpm-lock.yaml repository");
    }
    let node_input = if root.join(".node-version").is_file() {
        "      node-version-file: .node-version"
    } else {
        "      node-version: \"24\""
    };
    let pnpm_input = if root_package_manager_declares_pnpm(root)? {
        ""
    } else {
        "      pnpm-version: \"11.22.0\""
    };
    let mut workflow = include_str!("../../../templates/github-actions-shared.yml")
        .replace("__QUALITY_SHARED_REF__", reference)
        .replace("__QUALITY_NODE_INPUT__", node_input)
        .replace("__QUALITY_PNPM_INPUT__", pnpm_input)
        .replace(
            "__QUALITY_SHARED_COMMAND__",
            &serde_json::to_string(command)?,
        );
    if let Some(pr_command) = pull_request_command {
        validate_single_line("--pull-request-command", pr_command)?;
        workflow.push_str(&format!(
            "      pull-request-command: {}\n",
            serde_json::to_string(pr_command)?
        ));
    }
    if turbo_cache {
        let config = ["turbo.json", "turbo.jsonc"]
            .into_iter()
            .find(|name| root.join(name).is_file())
            .context("--turbo-cache requires turbo.json or turbo.jsonc in the repository root")?;
        workflow.push_str(&format!("      task-cache-path: .turbo/cache\n      task-cache-config-path: {config}\n      task-cache-save: default-branch\n"));
    }
    Ok(workflow)
}

fn root_package_manager_declares_pnpm(root: &std::path::Path) -> Result<bool> {
    let manifest_path = root.join("package.json");
    if !manifest_path.is_file() {
        return Ok(false);
    }
    let manifest = std::fs::read_to_string(&manifest_path)
        .with_context(|| format!("could not read {}", manifest_path.display()))?;
    let manifest: serde_json::Value = serde_json::from_str(&manifest)
        .with_context(|| format!("could not parse {}", manifest_path.display()))?;
    Ok(manifest
        .get("packageManager")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|value| value.starts_with("pnpm@")))
}

fn validate_single_line(name: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() || value.contains('\n') || value.contains('\r') {
        anyhow::bail!("{name} must be one non-empty command line");
    }
    Ok(())
}

fn github_project_setup(project: &Project, install_command: &str) -> String {
    let install_tilde = format!(
        "      - name: Install tilde\n        run: |\n          curl -fsSL https://raw.githubusercontent.com/santi020k/tilde/v{version}/install.sh | sh -s -- santi020k/tilde v{version}\n          echo \"$HOME/.local/bin\" >> \"$GITHUB_PATH\"",
        version = presets::TILDE_VERSION
    );
    let mut steps = Vec::new();
    if install_command
        .split_ascii_whitespace()
        .next()
        .is_some_and(|command| command == "cargo")
        || project.has_file("Cargo.toml")
    {
        steps.push(
            "      - name: Install Rust\n        uses: dtolnay/rust-toolchain@e3de266d830a87de7ef0d2a8fd0427848d6e58f1 # stable",
        );
    }

    if project.has_file("pnpm-lock.yaml") {
        steps.push(
            "      - name: Install pnpm\n        uses: pnpm/action-setup@0977fd99725f1db4007ccb2928dbb4e90d06cc86 # v6\n        with:\n          run_install: false",
        );
        steps.push(
            "      - name: Set up Node.js\n        uses: actions/setup-node@820762786026740c76f36085b0efc47a31fe5020 # v7\n        with:\n          node-version: lts/*\n          cache: pnpm",
        );
        steps.push(
            "      - name: Install dependencies\n        run: pnpm install --frozen-lockfile",
        );
    } else if project.has_file("yarn.lock") {
        steps.push(
            "      - name: Set up Node.js\n        uses: actions/setup-node@820762786026740c76f36085b0efc47a31fe5020 # v7\n        with:\n          node-version: lts/*\n          cache: yarn",
        );
        steps.push(
            "      - name: Install dependencies\n        run: |\n          corepack enable\n          yarn install --immutable",
        );
    } else if project.has_file("package-lock.json") {
        steps.push(
            "      - name: Set up Node.js\n        uses: actions/setup-node@820762786026740c76f36085b0efc47a31fe5020 # v7\n        with:\n          node-version: lts/*\n          cache: npm",
        );
        steps.push("      - name: Install dependencies\n        run: npm ci");
    } else if project.has_file("bun.lock") || project.has_file("bun.lockb") {
        steps.push("      - name: Set up Bun\n        uses: oven-sh/setup-bun@v2");
        steps
            .push("      - name: Install dependencies\n        run: bun install --frozen-lockfile");
    }

    if project.has_file("AndroidManifest.xml") {
        steps.push(
            "      - name: Set up Java\n        uses: actions/setup-java@v5\n        with:\n          distribution: temurin\n          java-version: '17'\n          cache: gradle",
        );
    }
    if detected_tool(project, "actionlint") {
        steps.push(
            "      - name: Install actionlint\n        run: go install github.com/rhysd/actionlint/cmd/actionlint@v1.7.12",
        );
    }
    if detected_tool(project, "tilde") {
        steps.push(&install_tilde);
    }
    if detected_tool(project, "swiftlint") {
        steps.push("      - name: Install SwiftLint\n        run: brew install swiftlint");
    }
    if detected_tool(project, "swiftformat") {
        steps.push("      - name: Install SwiftFormat\n        run: brew install swiftformat");
    }

    if steps.is_empty() {
        "      # No project toolchain setup was detected.".to_owned()
    } else {
        steps.join("\n\n")
    }
}

fn detected_tool(project: &Project, id: &str) -> bool {
    tools::catalog()
        .into_iter()
        .find(|tool| tool.id == id)
        .is_some_and(|tool| tool.detect(project))
}

fn display_path(path: &std::path::Path) -> String {
    path.strip_prefix(env::current_dir().unwrap_or_default())
        .unwrap_or(path)
        .display()
        .to_string()
}

#[cfg(test)]
mod shared_workflow_tests {
    use super::validate_single_line;

    #[test]
    fn rejects_empty_or_multiline_shared_values() {
        assert!(validate_single_line("--command", "").is_err());
        assert!(validate_single_line("--command", "pnpm run check\npnpm test").is_err());
        assert!(validate_single_line("--command", "pnpm run verify").is_ok());
    }
}
