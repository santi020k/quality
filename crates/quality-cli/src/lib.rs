//! The `quality` command: one deterministic code-quality workflow for multi-platform projects.
//!
//! Install it with `cargo install quality --locked`; see <https://quality.santi020k.com>.
//! The library only exposes [`run`], which starts the command.

mod atomic;
mod automatic;
mod baseline;
mod cache;
mod capture;
mod changes;
mod cli;
mod commands;
mod commit;
mod commit_rules;
mod compact;
mod compact_preview;
mod config;
mod config_cli;
mod deploy;
mod diagnostics;
mod ecosystem_presets;
mod environment;
mod extends;
mod flaky;
mod gh;
mod git;
mod github_workflow;
mod hooks;
mod impact;
mod incremental;
mod local_ci;
mod migrate;
mod onboarding;
mod output;
mod perf;
mod pin_resolver;
mod presets;
mod process;
mod progress;
mod project;
mod readiness;
mod readiness_cli;
mod release;
mod repositories;
mod runner;
mod stack;
mod task_import;
mod term;
mod tools;
mod version_pin;
mod workflow;

use std::env;
use std::ffi::OsString;

use anyhow::{Context, Result};
use clap::error::ErrorKind;
use clap::{CommandFactory, FromArgMatches};

use crate::cli::{Cli, Command, InstructionsFormat};

/// Runs the `quality` command with the arguments of this process, then exits with its status.
///
/// This is the library's only public item. It lets the `quality-cli` crate install the same
/// command; everything else is private and may change in any release.
pub fn run() {
    term::exit_quietly_when_the_reader_leaves();
    #[cfg(unix)]
    let _signals = match process::SignalForwarding::install() {
        Ok(signals) => signals,
        Err(error) => {
            eprintln!("quality: could not install analyzer signal forwarding: {error}");
            std::process::exit(2);
        }
    };
    let error = match run_command() {
        Ok(true) => return,
        Ok(false) => std::process::exit(1),
        Err(error) => error,
    };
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

fn run_command() -> Result<bool> {
    // A coding agent reads help without colors, whatever its terminal says.
    let color = if term::terminal().agent.is_some() {
        clap::ColorChoice::Never
    } else {
        clap::ColorChoice::Auto
    };
    let arguments: Vec<OsString> = env::args_os().collect();
    let matches = match Cli::command().color(color).try_get_matches_from(&arguments) {
        Ok(matches) => matches,
        // Help and version requests are this binary's own.
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::DisplayHelp
                    | ErrorKind::DisplayVersion
                    | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
            ) =>
        {
            error.exit()
        }
        Err(error) => {
            // The exact pinned release may know a command or flag this one does not, and runs
            // instead when it is found. Otherwise the parse error stands, followed on stderr by
            // what the pin needs, with the same status.
            let pin = version_pin::judge_unparsed(&arguments);
            let _ = error.print();
            if let Some(warning) = pin? {
                eprintln!("warning: {warning}");
            }
            std::process::exit(error.exit_code());
        }
    };
    let leniency = version_pin::parsed_policy(&matches);
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|error| error.exit());
    match cli.command {
        Command::Completions { shell } => {
            clap_complete::generate(
                shell,
                &mut Cli::command(),
                "quality",
                &mut std::io::stdout(),
            );
            Ok(true)
        }
        Command::Instructions {
            format,
            write: false,
        } => {
            match format {
                InstructionsFormat::Agents => {
                    print!("{}", include_str!("../templates/agent-instructions.md"))
                }
            }
            Ok(true)
        }
        command => {
            let root = cli
                .root
                .map_or_else(
                    || env::current_dir().context("could not determine the current directory"),
                    Ok,
                )?
                .canonicalize()
                .context("project root does not exist")?;
            if let Some(leniency) = leniency {
                version_pin::enforce(&root, leniency)?;
            }
            commands::run(&root, command)
        }
    }
}
