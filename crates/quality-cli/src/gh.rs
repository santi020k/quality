//! Running the GitHub CLI for output that Quality reads.

use std::path::Path;
use std::process::Command;

/// Variables that make `gh` act as if a person were reading a pipe: it then colors JSON
/// and headers, which no longer parse, and can start a pager or a prompt.
const TERMINAL_VARIABLES: [&str; 2] = ["CLICOLOR_FORCE", "GH_FORCE_TTY"];

/// `gh` at `program`, run in `root`, with output for a program. The caller's credentials,
/// host, and other settings still apply.
pub fn command(program: &Path, root: &Path) -> Command {
    let mut command = Command::new(program);
    command.current_dir(root);
    for variable in TERMINAL_VARIABLES {
        command.env_remove(variable);
    }
    command.env("NO_COLOR", "1");
    command
}
