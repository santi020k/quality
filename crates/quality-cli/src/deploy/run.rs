//! Building and deploying the planned targets.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};

use super::github::{GitHub, PRODUCTION};
use super::plan::{DeployPlan, Planner, names};
use super::receipt::Identity;
use super::settings::{DeploySettings, DeployStep};
use super::watch::Watch;
use crate::cli::CiOutputFormat;
use crate::process::AnalyzerProcess;

/// How long to wait for output after a step ends. A process it left behind can keep the
/// pipe open for good.
const OUTPUT_GRACE: Duration = Duration::from_secs(2);

/// Where progress and the output of builds and steps go. A JSON report owns standard
/// output, so everything else moves to standard error.
#[derive(Clone, Copy, Debug)]
pub enum Log {
    Stdout,
    Stderr,
}

impl Log {
    pub fn for_format(format: CiOutputFormat) -> Self {
        match format {
            CiOutputFormat::Pretty => Self::Stdout,
            CiOutputFormat::Json => Self::Stderr,
        }
    }

    pub fn line(self, text: impl std::fmt::Display) {
        match self {
            Self::Stdout => println!("{text}"),
            Self::Stderr => eprintln!("{text}"),
        }
    }

    /// Standard output for a child process.
    fn stdio(self) -> Stdio {
        match self {
            Self::Stdout => Stdio::inherit(),
            Self::Stderr => std::io::stderr().into(),
        }
    }
}

/// Builds every selected package in one Turbo run per task, which shares the packages they
/// have in common and uses all cores.
pub fn build(
    root: &Path,
    settings: &DeploySettings,
    planner: &Planner,
    selected: &BTreeSet<String>,
    log: Log,
    warn_after: Option<Duration>,
) -> Result<bool> {
    let mut tasks: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    let mut builds = BTreeSet::new();
    for id in selected {
        let target = &settings.targets[id];
        if let (Some(task), Some(package)) = (planner.build_task(target), &target.package) {
            tasks.entry(task).or_default().insert(package);
            builds.insert(id.clone());
        } else {
            super::timing::skipped("build", id, "no-build-task");
        }
    }
    let started = Instant::now();
    let watch =
        (!builds.is_empty()).then(|| Watch::start(warn_after, "the build", &names(&builds)));
    let result = (|| -> Result<bool> {
        for (task, packages) in tasks {
            let turbo = program(root, Path::new("turbo"), root)
                .context("Turbo is not installed; install the repository's dependencies first")?;
            let mut args = vec!["run".to_owned(), task];
            args.extend(packages.iter().map(|package| format!("--filter={package}")));
            log.line(format_args!("Building: turbo {}", args.join(" ")));
            let mut command = Command::new(turbo);
            command
                .args(&args)
                .current_dir(root)
                .env("PATH", search_path(root, root)?)
                .stdin(Stdio::null())
                .stdout(log.stdio());
            let status = AnalyzerProcess::spawn(command)
                .context("could not start Turbo")?
                .wait()?;
            if !status.success() {
                eprintln!("The build failed with {status}. Nothing was deployed.");
                return Ok(false);
            }
        }
        Ok(true)
    })();
    drop(watch);
    if !builds.is_empty() {
        super::timing::build(&builds, started.elapsed(), matches!(result, Ok(true)));
    }
    result
}

#[derive(Clone, Debug)]
pub enum Outcome {
    Deployed(Duration),
    Failed(String),
    /// A target it comes after was not deployed.
    Skipped(String),
}

impl Outcome {
    pub fn deployed(&self) -> bool {
        matches!(self, Self::Deployed(_))
    }
}

pub struct Deployment<'a> {
    pub root: &'a Path,
    pub settings: &'a DeploySettings,
    pub plan: &'a DeployPlan,
    /// Records each target as soon as it finishes, so another target's failure does not
    /// make it deploy again.
    pub github: Option<GitHub<'a>>,
    pub jobs: usize,
    pub log: Log,
    /// Where a publication receipt goes after a target's steps succeed. See
    /// `super::receipt` for the wiring.
    pub receipts: Option<Receipts>,
    /// Never runs a step or writes the revision file; only checks and records targets
    /// whose receipts the caller has already accepted.
    pub verify_only: bool,
    /// Reports a publish step or check that is still running after this long.
    pub warn_after: Option<Duration>,
}

pub struct Receipts {
    pub directory: PathBuf,
    pub identity: Identity,
}

#[derive(Default)]
struct Progress {
    outcomes: BTreeMap<String, Outcome>,
    running: usize,
}

impl Deployment<'_> {
    pub fn run(&self, selected: &BTreeSet<String>) -> BTreeMap<String, Outcome> {
        let progress = Mutex::new(Progress::default());
        let moved = Condvar::new();
        std::thread::scope(|scope| {
            for id in selected {
                let (progress, moved) = (&progress, &moved);
                scope.spawn(move || {
                    let outcome = match self.wait_turn(id, selected, progress, moved) {
                        Some(failed) => Outcome::Skipped(failed),
                        None => {
                            let outcome = self.deploy(id);
                            lock(progress).running -= 1;
                            outcome
                        }
                    };
                    lock(progress).outcomes.insert(id.clone(), outcome);
                    moved.notify_all();
                });
            }
        });
        progress
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
            .outcomes
    }

    /// Waits for the targets that come first and for a free job. Returns the target that
    /// was not deployed, if there is one.
    fn wait_turn(
        &self,
        id: &str,
        selected: &BTreeSet<String>,
        progress: &Mutex<Progress>,
        moved: &Condvar,
    ) -> Option<String> {
        let first: Vec<&String> = self.settings.targets[id]
            .after
            .iter()
            .filter(|other| selected.contains(*other))
            .collect();
        let mut state = lock(progress);
        loop {
            let finished: Vec<Option<&Outcome>> = first
                .iter()
                .map(|other| state.outcomes.get(*other))
                .collect();
            if let Some(index) = finished
                .iter()
                .position(|outcome| outcome.is_some_and(|outcome| !outcome.deployed()))
            {
                return Some(first[index].clone());
            }
            if finished.iter().all(Option::is_some) && state.running < self.jobs {
                state.running += 1;
                return None;
            }
            state = moved.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn deploy(&self, id: &str) -> Outcome {
        let started = Instant::now();
        if self.verify_only {
            return self.verify_published(id, started);
        }
        let target = &self.settings.targets[id];
        let steps = if target.steps.is_empty() {
            target
                .package
                .iter()
                .map(|package| deploy_script(self.root, package))
                .collect()
        } else {
            target.steps.clone()
        };
        let log = self.log;
        for (number, step) in steps.iter().enumerate() {
            log.line(format_args!("[{id}] > {}", step.label()));
            if let Err(error) =
                super::timing::measure(&format!("publish-{}", number + 1), id, || {
                    // Only the step number, because a label can repeat its arguments.
                    let _watch =
                        Watch::start(self.warn_after, &format!("publish step {}", number + 1), id);
                    if let Some(file) = target
                        .revision_file
                        .as_ref()
                        .filter(|_| target.revision_before_step.unwrap_or(1) == number + 1)
                    {
                        write_revision(self.root, file, &self.plan.head).with_context(|| {
                            format!("could not write revision to {}", file.display())
                        })?;
                    }
                    self.step(id, step)
                })
            {
                log.line(format_args!("[{id}] {error:#}"));
                return Outcome::Failed(format!("{}: {error:#}", step.label()));
            }
        }
        // Written before the check, because a failed check is what a retry finishes.
        if let Some(receipts) = &self.receipts {
            match super::receipt::write(&receipts.directory, &receipts.identity, id) {
                Ok(path) => log.line(format_args!(
                    "[{id}] Wrote the publication receipt {}",
                    path.display()
                )),
                // Publication already happened, so this only means a retry must publish.
                Err(error) => log.line(format_args!(
                    "[{id}] Warning: no publication receipt, so a retry cannot verify without publishing: {error:#}"
                )),
            }
        }
        if let Some(check) = &target.check {
            // The URLs are public production addresses, so they say nothing about another
            // environment.
            if self.plan.environment == PRODUCTION {
                let report = |message: &str| log.line(format_args!("[{id}] {message}"));
                if let Err(error) = super::timing::measure("verify", id, || {
                    let _watch = Watch::start(self.warn_after, "the check", id);
                    super::check::run(check, &self.plan.head, report)
                }) {
                    log.line(format_args!("[{id}] {error:#}"));
                    return Outcome::Failed(format!("deployed, but its check failed: {error:#}"));
                }
            } else {
                log.line(format_args!(
                    "[{id}] Not checked, because `check` is for {PRODUCTION}."
                ));
            }
        }
        if let Some(github) = &self.github
            && let Err(error) =
                super::timing::measure("record", id, || github.record(id, &self.plan.head))
        {
            log.line(format_args!("[{id}] {error:#}"));
            return Outcome::Failed(format!(
                "deployed, but not recorded, so the next run deploys it again: {error:#}"
            ));
        }
        Outcome::Deployed(started.elapsed())
    }

    /// The verify-only half of a deployment: the live check and the record, with no
    /// publication side effects.
    fn verify_published(&self, id: &str, started: Instant) -> Outcome {
        let log = self.log;
        log.line(format_args!(
            "[{id}] Verify-only: an earlier attempt of this run published {}; not publishing again.",
            self.plan.head
        ));
        let Some(check) = self.settings.targets[id]
            .check
            .as_ref()
            .filter(|check| check.revision_url.is_some())
        else {
            return Outcome::Failed(
                "verify-only needs a production `check` with a `revision_url`".to_owned(),
            );
        };
        if self.plan.environment != PRODUCTION {
            return Outcome::Failed(format!("verify-only is only for {PRODUCTION}"));
        }
        let report = |message: &str| log.line(format_args!("[{id}] {message}"));
        if let Err(error) = super::timing::measure("verify", id, || {
            let _watch = Watch::start(self.warn_after, "the check", id);
            super::check::run(check, &self.plan.head, report)
        }) {
            log.line(format_args!("[{id}] {error:#}"));
            return Outcome::Failed(format!("published, but its check failed: {error:#}"));
        }
        if let Some(github) = &self.github {
            let recorded = super::timing::measure("record", id, || {
                if github.recorded_at(id, &self.plan.head)? {
                    log.line(format_args!(
                        "[{id}] Already recorded at {}.",
                        self.plan.head
                    ));
                    return Ok(());
                }
                github.record(id, &self.plan.head)
            });
            if let Err(error) = recorded {
                log.line(format_args!("[{id}] {error:#}"));
                return Outcome::Failed(format!(
                    "published and checked, but not recorded; retry verify-only again: {error:#}"
                ));
            }
        }
        Outcome::Deployed(started.elapsed())
    }

    fn step(&self, id: &str, step: &DeployStep) -> Result<()> {
        let directory = step
            .working_directory
            .as_ref()
            .map_or_else(|| self.root.to_path_buf(), |path| self.root.join(path));
        let mut command = Command::new(program(self.root, Path::new(&step.command), &directory)?);
        command
            .args(&step.args)
            .env("PATH", search_path(self.root, &directory)?)
            .env("QUALITY_DEPLOY_TARGET", id)
            .env("QUALITY_DEPLOY_ENVIRONMENT", &self.plan.environment)
            .env("QUALITY_DEPLOY_REVISION", &self.plan.head)
            .current_dir(directory)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut process = AnalyzerProcess::spawn(command)
            .with_context(|| format!("could not start `{}`", step.command))?;
        let (sender, finished) = mpsc::channel::<()>();
        if let Some(output) = process.take_stdout() {
            stream(id, output, sender.clone(), self.log);
        }
        if let Some(output) = process.take_stderr() {
            stream(id, output, sender.clone(), self.log);
        }
        drop(sender);
        let status = process.wait()?;
        // Both readers hold a sender, so this ends early once they reach the end.
        let _ = finished.recv_timeout(OUTPUT_GRACE);
        ensure!(status.success(), "failed with {status}");
        Ok(())
    }
}

fn lock(progress: &Mutex<Progress>) -> MutexGuard<'_, Progress> {
    progress.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Prints output as it arrives, marked with its target, because targets run together.
fn stream(id: &str, output: impl Read + Send + 'static, finished: mpsc::Sender<()>, log: Log) {
    let id = id.to_owned();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(output);
        let mut line = Vec::new();
        while reader
            .read_until(b'\n', &mut line)
            .is_ok_and(|read| read > 0)
        {
            let text = String::from_utf8_lossy(&line);
            let text = text.trim_end_matches(['\n', '\r']);
            // GitHub reads workflow commands, such as masking a secret, only at the start
            // of a line.
            if text.starts_with("::") {
                log.line(text);
            } else {
                log.line(format_args!("[{id}] {text}"));
            }
            line.clear();
        }
        drop(finished);
    });
}

fn write_revision(root: &Path, file: &Path, head: &str) -> Result<()> {
    let path = root.join(file);
    let parent = path
        .parent()
        .context("missing revision directory")?
        .canonicalize()?;
    ensure!(
        parent.starts_with(root.canonicalize()?) && !path.is_symlink(),
        "revision file must stay inside the repository and cannot be a symbolic link"
    );
    let mut json = serde_json::to_vec(&serde_json::json!({ "revision": head }))?;
    json.push(b'\n');
    crate::atomic::write(&path, &json)
}

fn deploy_script(root: &Path, package: &str) -> DeployStep {
    let manager = crate::release::package_manager(root);
    let args: &[&str] = match manager {
        "pnpm" => &["--filter", package, "run", "deploy"],
        "yarn" => &["workspace", package, "run", "deploy"],
        "bun" => &["run", "--filter", package, "deploy"],
        _ => &["run", "deploy", "--workspace", package],
    };
    DeployStep {
        name: None,
        command: manager.to_owned(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        working_directory: None,
    }
}

/// The repository's own tools come before anything installed globally.
fn search_path(root: &Path, directory: &Path) -> Result<OsString> {
    let local = [directory, root].map(|path| path.join("node_modules").join(".bin"));
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(local.into_iter().chain(std::env::split_paths(&inherited)))
        .context("PATH has an invalid entry")
}

fn program(root: &Path, command: &Path, directory: &Path) -> Result<PathBuf> {
    which::which_in(command, Some(search_path(root, directory)?), directory)
        .with_context(|| format!("could not find `{}`", command.display()))
}

pub fn print_outcomes(outcomes: &BTreeMap<String, Outcome>) {
    println!();
    for (id, outcome) in outcomes {
        match outcome {
            Outcome::Deployed(time) => println!("{id}: deployed in {:.1}s", time.as_secs_f64()),
            Outcome::Failed(reason) => println!("{id}: failed ({reason})"),
            Outcome::Skipped(other) => println!("{id}: skipped, because {other} was not deployed"),
        }
    }
    let pending: Vec<&String> = outcomes
        .iter()
        .filter(|(_, outcome)| !outcome.deployed())
        .map(|(id, _)| id)
        .collect();
    if !pending.is_empty() {
        println!(
            "Still to deploy: {}. The next run includes them.",
            names(pending)
        );
    }
}
