//! Deployments: which targets changed since they were last deployed, one build for all of
//! them, and each target's own commands.
//!
//! Quality decides what to deploy and in which order. The commands, credentials, and
//! rollback stay in the repository. `quality check` never runs any of this.

mod artifact;
pub(crate) mod audit;
mod check;
mod github;
mod graph;
mod history;
mod lockfile;
pub mod migrate;
mod plan;
mod policy;
mod receipt;
mod report;
mod run;
mod settings;
mod timing;
mod turbo;
mod watch;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

use crate::cli::{CiOutputFormat, DeployCommand, DeploySelection};
use crate::config::Config;
use github::GitHub;
use graph::Workspace;
use plan::{Baselines, DeployPlan, Planner, Reason};
pub use settings::DeploySettings;

const SHOWN_CAUSES: usize = 3;
const SHOWN_UNUSED: usize = 5;

fn digest_hex(bytes: &[u8]) -> Result<String> {
    use std::fmt::Write as _;

    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(hex, "{byte:02x}")?;
    }
    Ok(hex)
}

/// Returns whether everything that was asked for succeeded.
pub fn run(root: &Path, config: &Config, command: DeployCommand) -> Result<bool> {
    if let DeployCommand::Audit { format } = command {
        return audit::report(root, config, format);
    }
    if let DeployCommand::CacheKey {
        importer,
        dependency,
    } = command
    {
        println!("{}", lockfile::cache::key(root, &importer, &dependency)?);
        return Ok(true);
    }
    if let DeployCommand::History {
        files,
        repository,
        workflow,
        limit,
        latest,
        format,
    } = command
    {
        return history::run(
            root,
            &files,
            &history::Source {
                repositories: &repository,
                workflows: &workflow,
                limit,
                latest,
            },
            format,
        );
    }
    if let DeployCommand::Artifact {
        operation,
        directory,
        require,
    } = command
    {
        return artifact::run(root, operation, &directory, &require);
    }
    let Some(settings) = &config.deploy else {
        bail!(missing_section(root));
    };
    let repository = config
        .release
        .as_ref()
        .and_then(|release| release.repository.as_deref());
    match command {
        DeployCommand::Audit { .. }
        | DeployCommand::CacheKey { .. }
        | DeployCommand::Artifact { .. }
        | DeployCommand::History { .. }
        | DeployCommand::Migrate { .. } => unreachable!(),
        DeployCommand::Plan {
            selection,
            head,
            github_output,
            format,
        } => {
            let (_, plan) = make_plan(root, settings, repository, &selection, head.as_deref())?;
            if head.is_none() && uncommitted(root)? {
                eprintln!("Warning: uncommitted changes are not part of this plan.");
            }
            match format {
                CiOutputFormat::Json => println!("{}", serde_json::to_string_pretty(&plan)?),
                CiOutputFormat::Pretty => print_plan(&plan),
            }
            if github_output {
                write_github_output(&plan)?;
            }
            Ok(true)
        }
        DeployCommand::Build { selection, format } => {
            require_commit(root)?;
            let (planner, plan) = make_plan(root, settings, repository, &selection, None)?;
            let json = matches!(format, CiOutputFormat::Json);
            if !json {
                print_plan(&plan);
            }
            let selected = selected(&plan);
            let built = run::build(
                root,
                settings,
                &planner,
                &selected,
                run::Log::for_format(format),
                None,
            )?;
            if json {
                report::print(&report::BuildReport {
                    schema_version: plan::SCHEMA_VERSION,
                    ok: built,
                    operation: report::Operation::Build,
                    environment: &plan.environment,
                    head: &plan.head,
                    selected: &selected,
                    plan: &plan,
                })?;
            }
            Ok(built)
        }
        DeployCommand::Run {
            selection,
            skip_build,
            require_revision_check,
            verify_only,
            no_record,
            jobs,
            warn_after,
            format,
        } => {
            let warn_after = warn_after.map(std::time::Duration::from_secs);
            // Prebuilt deployments must also match the checkout.
            require_commit(root)?;
            let (planner, plan) = make_plan(root, settings, repository, &selection, None)?;
            let json = matches!(format, CiOutputFormat::Json);
            let log = run::Log::for_format(format);
            if !json {
                print_plan(&plan);
            }
            let selected = selected(&plan);
            let finish = |build, outcomes: &BTreeMap<String, run::Outcome>| -> Result<()> {
                if json {
                    report::print(&report::RunReport::new(
                        &plan, &selected, build, !no_record, outcomes,
                    ))?;
                }
                Ok(())
            };
            if selected.is_empty() {
                finish(report::BuildState::None, &BTreeMap::new())?;
                return Ok(true);
            }
            if require_revision_check {
                for id in &selected {
                    ensure!(
                        selection.environment == "production"
                            && settings.targets[id]
                                .check
                                .as_ref()
                                .is_some_and(|c| c.revision_url.is_some()),
                        "deploy target `{id}` needs a production revision_url for --require-revision-check"
                    );
                }
            }
            let verified = artifact::reuse_site(root, settings, &selected, &plan.head)?;
            if verified {
                log.line(format_args!(
                    "Verified the site build for {}. Reusing it.",
                    plan.head
                ));
            }
            // Opt-in publication receipts; see `receipt.rs` for the workflow wiring.
            let skip_build = verified || skip_build || verify_only;
            // Find out before the first deployment that it could not be recorded.
            let github = (!no_record)
                .then(|| GitHub::new(root, repository, &selection.environment))
                .transpose()?;
            let receipts = receipts(
                root,
                settings,
                repository,
                &plan,
                verified,
                verify_only,
                log,
            )?;
            if skip_build {
                for id in &selected {
                    timing::skipped("build", id, "prebuilt");
                }
            }
            if !skip_build && !run::build(root, settings, &planner, &selected, log, warn_after)? {
                finish(report::BuildState::Failed, &BTreeMap::new())?;
                return Ok(false);
            }
            let outcomes = run::Deployment {
                root,
                settings,
                plan: &plan,
                github,
                jobs: jobs.map_or_else(default_jobs, usize::from),
                log,
                receipts,
                verify_only,
                warn_after,
            }
            .run(&selected);
            if json {
                let build = if skip_build {
                    report::BuildState::Prebuilt
                } else {
                    report::BuildState::Passed
                };
                finish(build, &outcomes)?;
            } else {
                run::print_outcomes(&outcomes);
            }
            Ok(outcomes.values().all(run::Outcome::deployed))
        }
        DeployCommand::Record {
            target,
            revision,
            environment,
            format,
        } => {
            validate_environment(&environment)?;
            for id in &target {
                ensure!(
                    settings.targets.contains_key(id),
                    "`{id}` is not a deploy target. Targets: {}",
                    plan::names(settings.targets.keys())
                );
            }
            let revision = revision.as_deref().unwrap_or("HEAD");
            let head = crate::impact::resolve_revision(root, revision).with_context(|| {
                format!("`{revision}` is not a commit in this checkout; fetch it first")
            })?;
            let github = GitHub::new(root, repository, &environment)?;
            let log = run::Log::for_format(format);
            for id in &target {
                timing::measure("record", id, || github.record(id, &head))?;
                log.line(format_args!("Recorded {id} at {head}."));
            }
            if matches!(format, CiOutputFormat::Json) {
                report::print(&report::RecordReport {
                    schema_version: plan::SCHEMA_VERSION,
                    ok: true,
                    operation: report::Operation::Record,
                    environment: &environment,
                    revision: &head,
                    targets: &target,
                })?;
            }
            Ok(true)
        }
    }
}

/// Prepares publication receipts for `deploy run`.
///
/// - Normal run with `QUALITY_DEPLOY_RECEIPT_DIR`: returns where to write a receipt
///   after each target publishes (production with a verified artifact only).
/// - `--verify-only`: accepts every selected target's receipt before
///   anything runs, or fails with nothing published, checked or recorded. Returns `None`,
///   because a verify-only run writes no receipts.
fn receipts(
    root: &Path,
    settings: &DeploySettings,
    repository: Option<&str>,
    plan: &DeployPlan,
    verified: bool,
    verify_only: bool,
    log: run::Log,
) -> Result<Option<run::Receipts>> {
    let directory = receipt::directory(root);
    if !verify_only {
        let Some(directory) = directory else {
            return Ok(None);
        };
        if plan.environment != github::PRODUCTION || !verified {
            log.line(format_args!(
                "No publication receipts: they need {} and a site verified against QUALITY_ARTIFACT_DIGEST.",
                github::PRODUCTION
            ));
            return Ok(None);
        }
        let github = GitHub::new(root, repository, &plan.environment)?;
        let identity =
            receipt::Identity::from_env(github.repository(), &plan.environment, &plan.head)
                .context("cannot write publication receipts")?;
        return Ok(Some(run::Receipts {
            directory,
            identity,
        }));
    }
    let directory = directory.with_context(|| {
        format!(
            "--verify-only needs {} with this run's receipts",
            receipt::RECEIPT_DIR_VARIABLE
        )
    })?;
    ensure!(
        plan.environment == github::PRODUCTION,
        "--verify-only is only for {}",
        github::PRODUCTION
    );
    ensure!(
        verified,
        "--verify-only needs the restored site verified against QUALITY_ARTIFACT_DIGEST"
    );
    let selected = selected(plan);
    for id in &selected {
        ensure!(
            settings.targets[id]
                .check
                .as_ref()
                .is_some_and(|check| check.revision_url.is_some()),
            "deploy target `{id}` needs a production revision_url to verify without publishing"
        );
    }
    let github = GitHub::new(root, repository, &plan.environment)?;
    let current = receipt::Identity::from_env(github.repository(), &plan.environment, &plan.head)
        .context("cannot verify publication receipts")?;
    let main_tip = github.branch_tip(receipt::MAIN)?;
    for id in &selected {
        let receipt = receipt::load(&directory, id)?;
        receipt::accept(&receipt, &current, id, &main_tip)
            .context("nothing was published, checked or recorded")?;
        log.line(format_args!(
            "Accepted the publication receipt for {id} from attempt {}.",
            receipt.run_attempt
        ));
    }
    Ok(None)
}

fn default_jobs() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

fn make_plan<'a>(
    root: &'a Path,
    settings: &'a DeploySettings,
    repository: Option<&str>,
    selection: &DeploySelection,
    head: Option<&str>,
) -> Result<(Planner<'a>, DeployPlan)> {
    let started = std::time::Instant::now();
    validate_environment(&selection.environment)?;
    let planner = Planner::new(root, settings)?;
    let baselines = if selection.force {
        Baselines::Forced
    } else if let Some(base) = &selection.base {
        Baselines::Commit(base.clone())
    } else {
        let targets = settings
            .targets
            .keys()
            .filter(|id| selection.target.is_empty() || selection.target.contains(id));
        Baselines::Recorded(
            GitHub::new(root, repository, &selection.environment)?.deployed(targets)?,
        )
    };
    let plan = planner.plan(
        &selection.environment,
        &selection.target,
        &baselines,
        head.unwrap_or("HEAD"),
    )?;
    timing::plan(&plan, started.elapsed());
    Ok((planner, plan))
}

fn validate_environment(environment: &str) -> Result<()> {
    ensure!(
        !environment.is_empty()
            && environment
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || "-_.".contains(character)),
        "`{environment}` is not a valid environment; use letters, numbers, hyphens, underscores, or dots"
    );
    Ok(())
}

fn selected(plan: &DeployPlan) -> BTreeSet<String> {
    plan.targets
        .iter()
        .filter(|target| target.deploy)
        .map(|target| target.id.clone())
        .collect()
}

fn uncommitted(root: &Path) -> Result<bool> {
    let output = crate::git::output(root, &["status", "--porcelain", "--untracked-files=no"])?;
    ensure!(
        output.status.success(),
        "run this command inside a Git repository"
    );
    Ok(!output.stdout.is_empty())
}

/// The deployed commit is the next baseline, so it has to be what was deployed.
fn require_commit(root: &Path) -> Result<()> {
    ensure!(
        !uncommitted(root)?,
        "commit or stash your changes first; a deployment is recorded by its commit"
    );
    Ok(())
}

fn missing_section(root: &Path) -> String {
    let packages: Vec<String> = Workspace::load(root)
        .map(|workspace| workspace.members)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, member)| member.has_deploy_script)
        .map(|(name, _)| name)
        .collect();
    let mut message = "quality.yml has no `deploy` section".to_owned();
    if packages.is_empty() {
        message.push_str("; add one with at least one target");
        return message;
    }
    message.push_str(
        ". These packages have a `deploy` script, so you can start with:\n\ndeploy:\n  targets:",
    );
    for package in packages {
        let id = target_id(&package);
        message.push_str(&format!("\n    {id}:\n      package: \"{package}\""));
    }
    message
}

fn target_id(package: &str) -> String {
    package
        .rsplit('/')
        .next()
        .unwrap_or(package)
        .to_ascii_lowercase()
        .replace('.', "-")
}

fn print_plan(plan: &DeployPlan) {
    for target in &plan.targets {
        let action = if target.deploy { "deploy" } else { "skip  " };
        let since = target
            .base
            .as_ref()
            .map(|base| base.chars().take(12).collect::<String>())
            .unwrap_or_default();
        let reason = match target.reason {
            Reason::Changed => format!("changed since {since}"),
            Reason::Unchanged => format!("no changes since {since}"),
            Reason::FirstDeployment => {
                "no recorded deployment, so this is its first deployment".to_owned()
            }
            Reason::BaseMissing => format!("the last deployed commit {since} no longer exists"),
            Reason::Superseded => format!("newer commit {since} is already deployed"),
            Reason::Forced => "forced".to_owned(),
        };
        println!("{action}  {}: {reason}", target.id);
        for cause in target.causes.iter().take(SHOWN_CAUSES) {
            println!("          {cause}");
        }
        if target.causes.len() > SHOWN_CAUSES {
            println!("          and {} more", target.causes.len() - SHOWN_CAUSES);
        }
    }
    if !plan.unused.is_empty() {
        let shown: Vec<&String> = plan.unused.iter().take(SHOWN_UNUSED).collect();
        let more = plan.unused.len() - shown.len();
        let suffix = if more > 0 {
            format!(", and {more} more")
        } else {
            String::new()
        };
        println!(
            "Changed files that no target uses: {}{suffix}",
            plan::names(shown)
        );
    }
    if plan.targets.iter().all(|target| !target.deploy) {
        println!("Nothing to deploy to {}.", plan.environment);
    }
}

/// `any`, the selected `targets` as JSON, and one true or false per target.
fn write_github_output(plan: &DeployPlan) -> Result<()> {
    let path = std::env::var_os("GITHUB_OUTPUT")
        .filter(|path| !path.is_empty())
        .context("--github-output needs GITHUB_OUTPUT, which GitHub Actions sets")?;
    let selected = selected(plan);
    let mut text = format!(
        "any={}\ntargets={}\n",
        !selected.is_empty(),
        serde_json::to_string(&selected)?
    );
    for target in &plan.targets {
        text.push_str(&format!("{}={}\n", target.id, target.deploy));
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .context("could not write GITHUB_OUTPUT")
}
