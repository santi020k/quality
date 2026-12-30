//! `quality init --setup`: one reviewed setup for a repository. It writes the recommended
//! quality.yml, the `.quality-version` pin, the managed AGENTS.md section and Git hook
//! launchers. `quality init --dry-run` previews the same plan. Every part is planned before
//! anything is written, and a part that would replace someone's file stops the whole setup.
//! Nothing here reaches the network.

use std::path::Path;

use anyhow::Result;

use crate::cli::{GateProfile, PresetProfile, SetupPart};
use crate::config::{self, Config};
use crate::project::Project;
use crate::{hooks, version_pin, workflow};

const POLICY: &str = "quality.yml";
const PIN: &str = ".quality-version";
const AGENTS: &str = "AGENTS.md";
const START: &str = "<!-- quality-instructions:start -->";
const END: &str = "<!-- quality-instructions:end -->";

/// The AGENTS.md text with a current managed Quality section, or `None` when it is current.
/// Fails instead of guessing when the file is linked, its markers are damaged, or it already
/// has unmanaged Quality guidance.
pub fn instructions(root: &Path) -> Result<Option<String>> {
    let path = root.join(AGENTS);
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
    Ok((next != text).then_some(next))
}

/// How `quality init` was asked to set up the repository.
pub struct Options {
    pub gate: GateProfile,
    pub profile: PresetProfile,
    pub expanded: bool,
    /// Replace an existing quality.yml. Never applies to any other file.
    pub force: bool,
    pub skip: Vec<SetupPart>,
}

enum Action {
    Write {
        file: &'static str,
        text: String,
        verb: &'static str,
    },
    Hooks(Vec<String>),
    Current(String),
    Skipped,
    Conflict(String),
}

struct Step {
    part: SetupPart,
    action: Action,
}

fn label(part: SetupPart) -> &'static str {
    match part {
        SetupPart::Policy => "policy",
        SetupPart::Pin => "pin",
        SetupPart::Instructions => "instructions",
        SetupPart::Hooks => "hooks",
    }
}

fn plan(root: &Path, options: &Options) -> Result<Vec<Step>> {
    let skipped = |part: SetupPart| options.skip.contains(&part);
    let policy_path = root.join(POLICY);
    let policy = if skipped(SetupPart::Policy) {
        Action::Skipped
    } else {
        let project = Project::discover(root)?;
        let text = config::starter(&project, options.gate, options.profile, options.expanded)?;
        if policy_path.is_symlink() {
            Action::Conflict("refusing to replace linked quality.yml".to_owned())
        } else if !policy_path.exists() {
            Action::Write {
                file: POLICY,
                text,
                verb: "Create",
            }
        } else if std::fs::read_to_string(&policy_path).is_ok_and(|current| current == text) {
            Action::Current("quality.yml is current".to_owned())
        } else if options.force {
            Action::Write {
                file: POLICY,
                text,
                verb: "Replace",
            }
        } else {
            Action::Current(
                "keep the existing quality.yml; `--force` replaces it, `quality init --upgrade` previews automatic checks".to_owned(),
            )
        }
    };

    let pin = if skipped(SetupPart::Pin) {
        Action::Skipped
    } else {
        pin_action(root)
    };

    let instructions = if skipped(SetupPart::Instructions) {
        Action::Skipped
    } else {
        match instructions(root) {
            Ok(Some(text)) => Action::Write {
                file: AGENTS,
                text,
                verb: if root.join(AGENTS).exists() {
                    "Update"
                } else {
                    "Create"
                },
            },
            Ok(None) => Action::Current("AGENTS.md has the current Quality section".to_owned()),
            Err(error) => Action::Conflict(format!("{error:#}")),
        }
    };

    let hooks = if skipped(SetupPart::Hooks) {
        Action::Skipped
    } else {
        // The hooks follow the policy this setup leaves behind.
        let config = match &policy {
            Action::Write { text, .. } => {
                workflow::with_repository_hooks(root, Config::from_text(text, &policy_path)?)
            }
            _ => workflow::hooks(root),
        };
        match config {
            Ok(config) => {
                let plan = hooks::plan_install(root, &config);
                if !plan.conflicts.is_empty() {
                    Action::Conflict(plan.conflicts.join("; "))
                } else if plan.changes.is_empty() {
                    Action::Current("Git hook launchers are current".to_owned())
                } else {
                    Action::Hooks(plan.changes)
                }
            }
            Err(error) => Action::Conflict(format!("{error:#}")),
        }
    };

    Ok(vec![
        Step {
            part: SetupPart::Policy,
            action: policy,
        },
        Step {
            part: SetupPart::Pin,
            action: pin,
        },
        Step {
            part: SetupPart::Instructions,
            action: instructions,
        },
        Step {
            part: SetupPart::Hooks,
            action: hooks,
        },
    ])
}

fn pin_action(root: &Path) -> Action {
    let current = env!("CARGO_PKG_VERSION");
    let path = root.join(PIN);
    if path.is_symlink() {
        return Action::Conflict("refusing to replace linked .quality-version".to_owned());
    }
    match version_pin::read(root) {
        Ok(None) if path.exists() => {
            Action::Conflict(".quality-version exists but is not a file".to_owned())
        }
        Ok(None) => Action::Write {
            file: PIN,
            text: format!("{current}\n"),
            verb: "Create",
        },
        Ok(Some((pinned, _))) if pinned == current => {
            Action::Current(format!(".quality-version pins {current}"))
        }
        Ok(Some((pinned, _))) => Action::Conflict(format!(
            ".quality-version pins {pinned}, not this CLI's {current}; change it deliberately"
        )),
        Err(error) => Action::Conflict(format!("{error:#}")),
    }
}

fn describe(action: &Action) -> String {
    match action {
        Action::Write { file, verb, text } if *file == PIN => {
            format!("{} {file} ({})", verb.to_lowercase(), text.trim())
        }
        Action::Write { file, verb, .. } => format!("{} {file}", verb.to_lowercase()),
        Action::Hooks(changes) => changes.join(", "),
        Action::Current(note) => format!("unchanged: {note}"),
        Action::Skipped => "skipped".to_owned(),
        Action::Conflict(reason) => format!("conflict: {reason}"),
    }
}

/// Prints what `quality init --setup` would do. Writes nothing.
pub fn preview(root: &Path, options: &Options) -> Result<()> {
    let steps = plan(root, options)?;
    eprintln!();
    eprintln!("Setup preview (nothing is written; `quality init --setup` applies it):");
    for step in &steps {
        eprintln!("  {:<13}{}", label(step.part), describe(&step.action));
    }
    if steps
        .iter()
        .any(|step| matches!(step.action, Action::Conflict(_)))
    {
        eprintln!(
            "Resolve each conflict or leave its part out with `--skip <part>`; the setup writes nothing while one remains."
        );
    } else {
        eprintln!("Leave parts out with `--skip policy,pin,instructions,hooks`.");
    }
    Ok(())
}

/// Applies the reviewed setup. Every part is planned first, so a conflict writes nothing.
pub fn apply(root: &Path, options: &Options) -> Result<()> {
    let steps = plan(root, options)?;
    let conflicts: Vec<String> = steps
        .iter()
        .filter_map(|step| match &step.action {
            Action::Conflict(reason) => Some(format!("  {}: {reason}", label(step.part))),
            _ => None,
        })
        .collect();
    anyhow::ensure!(
        conflicts.is_empty(),
        "setup stopped before writing anything:\n{}\nResolve each conflict or leave its part out with `--skip <part>`. Preview with `quality init --dry-run`.",
        conflicts.join("\n")
    );
    let mut install = false;
    for step in &steps {
        match &step.action {
            Action::Write { file, text, verb } => {
                crate::atomic::write(&root.join(file), text.as_bytes())?;
                let past = match *verb {
                    "Create" => "Created",
                    "Replace" => "Replaced",
                    _ => "Updated",
                };
                println!("{past} {file}");
            }
            Action::Hooks(_) => install = true,
            Action::Current(note) => println!("Unchanged: {note}"),
            Action::Skipped => println!("Skipped {}", label(step.part)),
            Action::Conflict(_) => unreachable!("conflicts stop the setup above"),
        }
    }
    if install {
        hooks::install(root, &workflow::hooks(root)?)?;
    }
    println!("Review the changes, then run `quality check`.");
    Ok(())
}
