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

/// The 5.x preview can only enable the new defaults. Quality 6 always uses them.
fn v6() -> bool {
    env!("CARGO_PKG_VERSION_MAJOR")
        .parse::<u64>()
        .expect("Cargo major version")
        >= 6
        || env::var_os("QUALITY_PREVIEW_V6").is_some_and(|value| value == "1")
}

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
        Err(error) => {
            // The exact pinned release may know a command or flag this one does not. Help and
            // version requests are answered here, as before.
            if !matches!(
                error.kind(),
                ErrorKind::DisplayHelp
                    | ErrorKind::DisplayVersion
                    | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
            ) {
                version_pin::delegate_unparsed(&arguments)?;
            }
            error.exit()
        }
    };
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
            commands::run(&root, command)
        }
    }
}
