//! Ship the same planner used by the composite Action with every CLI distribution.
//! Only the bundled programs are executed. The checkout supplies data, never a script.
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

use anyhow::{Context, Result};
use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Select jobs for this event. Writes GitHub outputs and a decision summary.
    Plan {
        #[arg(long, default_value = ".github/incremental-ci.json")]
        config: PathBuf,
        /// Require fresh evidence for every job.
        #[arg(long)]
        full: bool,
    },
    /// Validate the JSON needs context in INCREMENTAL_CI_NEEDS.
    Gate,
    /// Run offline PR scenarios. With no arguments, run the built-in examples.
    Test {
        /// Scenario file for the repository configuration.
        #[arg(long)]
        fixtures: Option<PathBuf>,
        /// Repository configuration to test instead of .github/incremental-ci.json.
        #[arg(long, requires = "fixtures")]
        config: Option<PathBuf>,
    },
}

const PLANNER: &str = "incremental-ci.mjs";
const FIXTURES: &str = "test-incremental-ci.mjs";

pub fn run(root: &Path, command: Command) -> Result<bool> {
    let directory = tempfile::Builder::new().prefix("quality-ci-").tempdir()?;
    // Node resolves the main module through symlinks (including macOS /var).
    let path = directory.path().canonicalize()?;
    fs::write(
        path.join(PLANNER),
        include_bytes!("../templates/incremental-ci.mjs"),
    )?;
    let mut node = process::Command::new("node");
    node.current_dir(root);
    match command {
        Command::Plan { config, full } => {
            node.arg(path.join(PLANNER))
                .args(["plan", "--config"])
                .arg(config);
            if full {
                node.arg("--full");
            }
        }
        Command::Gate => {
            node.arg(path.join(PLANNER)).arg("gate");
        }
        Command::Test { fixtures, config } => {
            fs::write(
                path.join(FIXTURES),
                include_bytes!("../templates/test-incremental-ci.mjs"),
            )?;
            node.arg(path.join(FIXTURES)).arg("--fixtures");
            if let Some(fixtures) = fixtures {
                node.arg(fixtures);
                if let Some(config) = config {
                    node.arg("--config").arg(config);
                }
            } else {
                fs::write(
                    path.join("example.json"),
                    include_bytes!("../templates/ci-example.json"),
                )?;
                fs::write(
                    path.join("fixtures.json"),
                    include_bytes!("../templates/ci-fixtures.json"),
                )?;
                node.current_dir(path)
                    .args(["fixtures.json", "--config", "example.json"]);
            }
        }
    }
    let status = node
        .status()
        .context("incremental CI requires Node.js 20 or later on PATH")?;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => anyhow::bail!("incremental CI exited with {status}"),
    }
}
