//! A committed CI gate can own source validation. A local pass never authorizes CI
//! or deployment. Explicit local CI, security checks and opaque hooks stay local.
use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

use crate::config::{HookConfig, HookStepConfig};
use crate::git;
use crate::github_workflow::{DEFAULT_PULL_REQUEST_COMMAND, DEFAULT_SHARED_COMMAND};

fn local_check(step: &HookStepConfig) -> Option<String> {
    if step.pass_hook_args || !step.env.is_empty() || step.working_directory.is_some() {
        return None;
    }
    let program = step.command.to_str()?;
    let args = step.args.iter().map(String::as_str).collect::<Vec<_>>();
    match (program, args.as_slice()) {
        ("quality", ["check"] | ["check", "--full"]) => {
            Some(format!("quality {}", step.args.join(" ")))
        }
        ("pnpm" | "npm" | "yarn" | "bun", [check] | ["run", check])
            if matches!(*check, "test" | "lint" | "typecheck" | "type-check") =>
        {
            Some(format!("{program} {}", step.args.join(" ")))
        }
        _ => None,
    }
}

fn unconditional(value: &Value) -> bool {
    [
        "if",
        "continue-on-error",
        "env",
        "working-directory",
        "shell",
        "defaults",
    ]
    .iter()
    .all(|key| value.get(key).is_none())
}

fn checks(workflow: &Value, branch: &str, owned: &mut BTreeSet<String>) {
    let events = &workflow["on"];
    // Accept unconditional pushes, or the generated PR + main + merge queue gate.
    // A PR-only or path-filtered workflow cannot take over arbitrary push checks.
    let all_pushes = events == "push"
        || events
            .as_array()
            .is_some_and(|events| events.iter().any(|event| event == "push"))
        || events.get("push").is_some_and(Value::is_null);
    let managed = branch == "main"
        && events.get("pull_request").is_some_and(Value::is_null)
        && events.get("merge_group").is_some_and(Value::is_null)
        && events["push"] == serde_json::json!({"branches":["main"]});
    if !(all_pushes || managed) || !unconditional(workflow) {
        return;
    }
    for job in workflow["jobs"]
        .as_object()
        .into_iter()
        .flat_map(|jobs| jobs.values())
    {
        if !unconditional(job) || job.get("needs").is_some() || job.get("strategy").is_some() {
            continue;
        }
        let inputs = &job["with"];
        if job["uses"]
            .as_str()
            .and_then(|reference| {
                reference.strip_prefix("santi020k/quality/.github/workflows/reusable-pnpm-ci.yml@")
            })
            .is_some_and(|reference| {
                !reference.is_empty()
                    && (inputs["command"] == DEFAULT_SHARED_COMMAND
                        || (inputs.get("command").is_none()
                            && (reference == "v6" || reference.starts_with("v6."))))
            })
            && (inputs.get("pull-request-command").is_none()
                || inputs["pull-request-command"] == DEFAULT_PULL_REQUEST_COMMAND)
            && inputs.get("working-directory").is_none()
        {
            owned.insert("quality check --full".into());
        }
        // Only steps after one verified checkout of the pushed revision can own a check.
        let mut checked_out = false;
        for step in job["steps"].as_array().into_iter().flatten() {
            if step["uses"]
                .as_str()
                .is_some_and(|action| action.trim().starts_with("actions/checkout"))
            {
                if checked_out || !pushed_checkout(step) {
                    break;
                }
                checked_out = true;
                continue;
            }
            let Some(run) = step["run"].as_str().map(str::trim) else {
                continue;
            };
            if !checked_out {
                continue;
            }
            if replaces_source(run) {
                break;
            }
            // Match the generated two-branch command exactly, including both checks.
            if managed
                && step["env"] == serde_json::json!({"BASE_REF":"${{ github.base_ref }}"})
                && step.get("if").is_none()
                && step.get("continue-on-error").is_none()
                && step.get("working-directory").is_none()
                && step.get("shell").is_none()
                && generated_gate(run)
            {
                owned.insert("quality check --full".into());
            } else if all_pushes && unconditional(step) && !run.contains('\n') {
                owned.insert(
                    run.strip_suffix(" --require-checks")
                        .unwrap_or(run)
                        .to_owned(),
                );
            }
        }
    }
}

/// An unconditional `actions/checkout` of this repository at the pushed SHA into the workspace.
/// Inputs that pick another repository, ref, path or a partial tree are not proof.
fn pushed_checkout(step: &Value) -> bool {
    let pinned = step["uses"]
        .as_str()
        .and_then(|action| action.strip_prefix("actions/checkout@"))
        .is_some_and(|reference| !reference.is_empty());
    let inputs = match step.get("with") {
        None => Some(Vec::new()),
        Some(inputs) => inputs.as_object().map(|inputs| inputs.iter().collect()),
    };
    pinned
        && unconditional(step)
        && inputs.is_some_and(|inputs| {
            inputs.into_iter().all(|(key, value)| match key.as_str() {
                "ref" => value.as_str().is_some_and(|value| {
                    value.split_whitespace().collect::<String>() == "${{github.sha}}"
                }),
                "fetch-depth"
                | "fetch-tags"
                | "persist-credentials"
                | "lfs"
                | "submodules"
                | "show-progress"
                | "clean"
                | "set-safe-directory" => true,
                _ => false,
            })
        })
}

/// A command that may move the workspace away from the checked-out revision.
fn replaces_source(run: &str) -> bool {
    let words = run
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')' | '`'))
        .collect::<Vec<_>>();
    words.iter().any(|word| matches!(*word, "git" | "gh"))
        && words.iter().any(|word| {
            matches!(
                *word,
                "checkout"
                    | "switch"
                    | "reset"
                    | "restore"
                    | "pull"
                    | "merge"
                    | "rebase"
                    | "cherry-pick"
                    | "revert"
                    | "am"
                    | "apply"
                    | "stash"
                    | "clean"
                    | "worktree"
                    | "read-tree"
                    | "checkout-index"
                    | "sparse-checkout"
                    | "update-index"
            )
        })
}

fn generated_gate(run: &str) -> bool {
    let template = include_str!("../../templates/github-actions.yml");
    let Some((_, gate)) = template.split_once("        run: |\n") else {
        return false;
    };
    let Some((gate, _)) = gate.split_once("\n\n") else {
        return false;
    };
    run.lines().map(str::trim).eq(gate.lines().map(str::trim))
}

// Read from HEAD. An untracked or locally edited workflow is never evidence of CI coverage.
fn committed_checks(root: &Path, branch: &str) -> BTreeSet<String> {
    let mut owned = BTreeSet::new();
    let Ok(files) = git::output(
        root,
        &["ls-tree", "-z", "--name-only", "HEAD:.github/workflows"],
    ) else {
        return owned;
    };
    if !files.status.success() {
        return owned;
    }
    for file in files
        .stdout
        .split(|b| *b == 0)
        .filter_map(|s| std::str::from_utf8(s).ok())
    {
        if !file.ends_with(".yml") && !file.ends_with(".yaml") {
            continue;
        }
        let path = format!(".github/workflows/{file}");
        let Ok(blob) = git::output(root, &["show", &format!("HEAD:{path}")]) else {
            continue;
        };
        if blob.status.success()
            && root
                .join(&path)
                .symlink_metadata()
                .is_ok_and(|meta| meta.is_file())
            && std::fs::read(root.join(&path)).is_ok_and(|data| data == blob.stdout)
            && let Ok(workflow) = yaml_serde::from_slice(&blob.stdout)
        {
            checks(&workflow, branch, &mut owned);
        }
    }
    owned
}

/// Keep original positions so a rerun always addresses the same configured step.
pub(crate) fn ci_steps(root: &Path, hook: &HookConfig, branch: &str) -> BTreeSet<usize> {
    let mut owned = None;
    hook.steps
        .iter()
        .enumerate()
        .filter_map(|(index, step)| {
            let check = local_check(step)?;
            let commands = owned.get_or_insert_with(|| committed_checks(root, branch));
            (commands.contains(&check)
                || (check == "quality check" && commands.contains("quality check --full")))
            .then_some(index)
        })
        .collect()
}
