//! Resolve defaults in memory. Commands which edit YAML must always see the original policy.
mod ownership;

pub(crate) use ownership::ci_steps;
use std::path::Path;

use anyhow::Result;

use crate::cli::PresetProfile::{self, Minimal, Recommended};
use crate::config::{self, Config, HookConfig, HookStepConfig};
use crate::{automatic, git, project::Project, tools};

pub(crate) fn resolve(project: &Project, quick: bool) -> Result<Config> {
    Ok(resolve_with_ids(project, quick)?.0)
}

pub(crate) fn resolve_with_ids(project: &Project, quick: bool) -> Result<(Config, Vec<String>)> {
    let mut config = Config::load_or_default(&project.root)?;
    if !project.root.join("quality.yml").exists() {
        config.profile = Some(Recommended);
    }
    let added = expand(project, &mut config, quick)?;
    Ok((config, added))
}

fn expand(project: &Project, config: &mut Config, quick: bool) -> Result<Vec<String>> {
    let mut added = Vec::new();
    if let Some(profile) = config.profile {
        if profile != Minimal && !quick {
            added = automatic::discover(project, config);
        }
        if tools::detects_pawl(project)
            && !config.tasks.contains_key("pawl")
            && !config::tasks_run_pawl(project, &config.tasks)
        {
            config.tasks.insert(
                "pawl".into(),
                config::pawl_task(config::project_package_manager(project)),
            );
            added.push("pawl".into());
        }
        config.validate()?;
    }
    Ok(added)
}

pub(crate) fn preview(project: &Project, mut config: Config) -> Result<()> {
    for id in expand(project, &mut config, false)? {
        let task = &config.tasks[&id];
        eprintln!(
            "Automatic check {id}: {} {}",
            task.command.display(),
            task.args.join(" ")
        );
    }
    Ok(())
}

pub(crate) fn hooks(root: &Path) -> Result<Config> {
    with_repository_hooks(root, Config::load_or_default(root)?)
}

pub(crate) fn with_repository_hooks(root: &Path, mut config: Config) -> Result<Config> {
    if config.profile.is_none()
        && !root.join("quality.yml").exists()
        && root.join(".github/workflows/quality.yml").is_file()
    {
        config.profile = Some(Recommended);
    }
    if config.profile.is_some() {
        for (event, hook) in config::detect_repository_hooks(&Project::discover(root)?) {
            config.hooks.entry(event).or_insert(hook);
        }
        for (event, args) in [
            ("pre-commit", &["check", "--quick"][..]),
            ("pre-push", &["check", "--full"]),
        ] {
            config
                .hooks
                .entry(event.into())
                .or_insert_with(|| HookConfig {
                    expose_push_range: false,
                    steps: vec![HookStepConfig {
                        name: Some(format!("Quality {event}")),
                        command: "quality".into(),
                        args: args.iter().map(|s| s.to_string()).collect(),
                        working_directory: None,
                        env: Default::default(),
                        pass_hook_args: false,
                        covers: Vec::new(),
                        parser: Default::default(),
                    }],
                });
        }
    }
    Ok(config)
}

pub(crate) fn recommendations(project: &Project, config: &Config) -> Vec<String> {
    let mut hints = vec![];
    if config.profile.is_none() {
        let mut preview = config.clone();
        let tasks = automatic::discover(project, &mut preview);
        if !tasks.is_empty() {
            hints.push(format!(
                "Preview automatic checks for {} with `quality init --upgrade`.",
                tasks.join(", ")
            ));
        }
    }
    if let Some(profile) = config.profile
        && !project.root.join(".quality-preset.json").exists()
        && !crate::presets::detect_ecosystems(project).is_empty()
    {
        hints.push(format!("Preview analyzer configuration and dependencies with `quality preset apply {profile} --dry-run`."));
    }
    if !project.root.join("AGENTS.md").exists() && config.profile.is_some() {
        hints.push("Preview instructions for coding agents with `quality instructions`.".into());
    }
    hints
}

// An upstream can point at the feature branch itself. Only infer a comparison
// from a local remote-default ref. Never fetch or guess a branch name.
pub(crate) fn base(
    root: &Path,
    profile: Option<PresetProfile>,
    quick: bool,
) -> Option<&'static str> {
    if quick {
        return Some("HEAD");
    }
    if profile != Some(Recommended) || std::env::var_os("CI").is_some() {
        return None;
    }
    let branch = git::output(root, &["symbolic-ref", "--short", "-q", "HEAD"]).ok()?;
    let branch = std::str::from_utf8(&branch.stdout).ok()?.trim();
    if branch.is_empty() || branch.starts_with("release/") {
        return None;
    }
    let default = git::output(
        root,
        &["symbolic-ref", "--short", "-q", "refs/remotes/origin/HEAD"],
    )
    .ok()?;
    let default = std::str::from_utf8(&default.stdout)
        .ok()?
        .trim()
        .strip_prefix("origin/")?;
    (branch != default).then_some("refs/remotes/origin/HEAD")
}

pub(crate) fn upgrade(root: &Path, profile: Option<PresetProfile>, write: bool) -> Result<()> {
    let path = root.join("quality.yml");
    anyhow::ensure!(
        !path.is_symlink(),
        "refusing to upgrade a linked quality.yml"
    );
    let source = std::fs::read_to_string(&path)?;
    let current = Config::from_text(&source, &path)?;
    let selected = profile.or(current.profile).unwrap_or(Recommended);
    let text = if let Some(existing) = current.profile {
        anyhow::ensure!(
            selected == existing,
            "edit the existing profile in quality.yml to change it"
        );
        source.clone()
    } else {
        let newline = if source.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let separator = if source.ends_with('\n') { "" } else { newline };
        format!("{source}{separator}profile: {selected}{newline}")
    };
    let policy = Config::from_text(&text, &path)?;
    anyhow::ensure!(
        policy.profile == Some(selected),
        "add profile: {selected} to the root of quality.yml"
    );
    preview(&Project::discover(root)?, policy)?;
    if write {
        if text != source {
            crate::atomic::write(&path, text.as_bytes())?;
        }
        println!("Automatic checks enabled. Preview commands with `quality check --dry-run`.");
    } else {
        print!("{text}");
        eprintln!(
            "Preview only. Run `quality init --upgrade --profile {selected} --write` to save."
        );
    }
    Ok(())
}

// A strict run still checks the whole repository. Only the additional scripts
// use this comparison, which includes committed work on a local task branch.
pub(crate) fn conditional_base(root: &Path) -> Option<String> {
    if std::env::var_os("CI").is_some() {
        return None;
    }
    let branch = git::output(root, &["symbolic-ref", "--short", "-q", "HEAD"]).ok()?;
    if !branch.status.success() {
        return None;
    }
    let branch = std::str::from_utf8(&branch.stdout).ok()?.trim();
    let key = format!("branch.{branch}.taskstart");
    let start = git::output(root, &["config", "--get", &key]).ok()?;
    if start.status.success() {
        return Some(std::str::from_utf8(&start.stdout).ok()?.trim().to_owned());
    }
    Some(
        base(root, Some(Recommended), false)
            .unwrap_or("HEAD")
            .into(),
    )
}
