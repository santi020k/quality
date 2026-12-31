//! Deciding which targets need a deployment.
//!
//! Each target is compared with the commit of its own last successful deployment, so a
//! change stays pending until the target that needs it is really deployed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use super::graph::Workspace;
use super::lockfile::Lockfile;
use super::settings::{Build, DeploySettings, Target};
use super::turbo::{CONFIGS, Turbo};
use crate::impact::{changed_paths, resolve_revision};

pub const SCHEMA_VERSION: u8 = 1;
const PNPM_LOCKFILE: &str = "pnpm-lock.yaml";
/// Files that change how every workspace package is installed or built.
const SHARED: [&str; 9] = [
    ".npmrc",
    ".node-version",
    ".nvmrc",
    ".tool-versions",
    ".pnpmfile.cjs",
    "package-lock.json",
    "yarn.lock",
    "bun.lock",
    "bun.lockb",
];
/// Parts of the root manifests that the lockfile already records package by package, or
/// that only decide what an update may install.
const MANIFEST_NOISE: [&str; 5] = [
    "version",
    "dependencies",
    "devDependencies",
    "optionalDependencies",
    "peerDependencies",
];
const WORKSPACE_NOISE: [&str; 5] = [
    "catalog",
    "catalogs",
    "overrides",
    "minimumReleaseAge",
    "minimumReleaseAgeExclude",
];

#[derive(Debug, Serialize)]
pub struct DeployPlan {
    pub schema_version: u8,
    pub environment: String,
    pub head: String,
    pub targets: Vec<PlannedTarget>,
    /// Changed files that are no target's input.
    pub unused: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct PlannedTarget {
    pub id: String,
    pub deploy: bool,
    pub reason: Reason,
    /// The commit this target was compared with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub causes: Vec<Cause>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    Changed,
    Unchanged,
    /// No successful deployment is recorded.
    FirstDeployment,
    /// The last deployed commit no longer exists, for example after a force push.
    BaseMissing,
    /// A newer commit is already deployed.
    Superseded,
    Forced,
}

impl Reason {
    fn deploys(self) -> bool {
        !matches!(self, Self::Unchanged | Self::Superseded)
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Cause {
    /// A file of the target, or of a workspace package it depends on.
    Input { path: String },
    /// A file that affects every target.
    Shared { path: String },
    /// An installed package that was added, removed, or updated.
    Dependency { name: String },
    /// The target's own entry in quality.yml.
    Settings,
}

impl std::fmt::Display for Cause {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Input { path } => formatter.write_str(path),
            Self::Shared { path } => write!(formatter, "{path} (shared)"),
            Self::Dependency { name } => write!(formatter, "{name} (dependency)"),
            Self::Settings => formatter.write_str("quality.yml (this target's settings)"),
        }
    }
}

/// Where the last deployed commits come from.
pub enum Baselines {
    /// Deploy without comparing anything.
    Forced,
    /// One commit for every target, given on the command line.
    Commit(String),
    /// The recorded commit of each target that has one.
    Recorded(BTreeMap<String, String>),
}

pub struct Planner<'a> {
    root: &'a Path,
    settings: &'a DeploySettings,
    pub workspace: Workspace,
    turbo: Option<Turbo>,
    ignore: Patterns,
    shared: Patterns,
    /// Shared only by targets that deploy a workspace package.
    package_shared: Patterns,
}

/// What one target is made from.
struct Inputs {
    /// Directories of its package and of the workspace packages behind it.
    directories: BTreeSet<String>,
    patterns: Patterns,
}

impl<'a> Planner<'a> {
    pub fn new(root: &'a Path, settings: &'a DeploySettings) -> Result<Self> {
        let workspace = Workspace::load(root)?;
        let turbo = Turbo::load(root, &workspace)?;
        let mut package_shared: Vec<String> = SHARED
            .into_iter()
            .chain(CONFIGS)
            .map(str::to_owned)
            .collect();
        if let Some(turbo) = &turbo {
            package_shared.extend(turbo.global_dependencies());
        }
        let planner = Self {
            ignore: Patterns::new(&settings.ignore)?,
            shared: Patterns::new(&settings.shared)?,
            package_shared: Patterns::new(&package_shared)?,
            root,
            settings,
            workspace,
            turbo,
        };
        for (id, target) in &settings.targets {
            planner.check_package(id, target)?;
        }
        Ok(planner)
    }

    fn check_package(&self, id: &str, target: &Target) -> Result<()> {
        let Some(package) = &target.package else {
            return Ok(());
        };
        let member = self.workspace.members.get(package).with_context(|| {
            format!("deploy target `{id}` names `{package}`, which is not a workspace package")
        })?;
        ensure!(
            member.has_deploy_script || !target.steps.is_empty(),
            "deploy target `{id}` has no `steps`, and `{package}` has no `deploy` script"
        );
        if let Some(Build::Task(task)) = &target.build {
            ensure!(
                self.turbo
                    .as_ref()
                    .is_some_and(|turbo| turbo.defines(package, task)),
                "deploy target `{id}` builds with `{task}`, which turbo.json does not define"
            );
        }
        Ok(())
    }

    /// The Turbo task that builds a target's package before its steps run.
    pub fn build_task(&self, target: &Target) -> Option<String> {
        let package = target.package.as_ref()?;
        let turbo = self.turbo.as_ref()?;
        match &target.build {
            Some(Build::Enabled(false)) => None,
            Some(Build::Task(task)) => Some(task.clone()),
            None | Some(Build::Enabled(true)) => {
                turbo.defines(package, "build").then(|| "build".to_owned())
            }
        }
    }

    fn inputs(&self, target: &Target) -> Result<Inputs> {
        let mut packages: BTreeSet<String> = target.package.iter().cloned().collect();
        let mut patterns = target.inputs.clone();
        if let (Some(package), Some(turbo)) = (&target.package, &self.turbo) {
            // Steps that build on their own usually run the same task.
            let task = match &target.build {
                Some(Build::Task(task)) => task.as_str(),
                _ => "build",
            };
            let found = turbo.inputs(&self.workspace, package, task);
            packages.extend(found.packages);
            patterns.extend(found.patterns);
        }
        Ok(Inputs {
            directories: self
                .workspace
                .closure(packages)
                .iter()
                .map(|name| self.workspace.members[name].directory.clone())
                .collect(),
            patterns: Patterns::new(&patterns)?,
        })
    }

    pub fn plan(
        &self,
        environment: &str,
        only: &[String],
        baselines: &Baselines,
        head: &str,
    ) -> Result<DeployPlan> {
        for id in only {
            ensure!(
                self.settings.targets.contains_key(id),
                "`{id}` is not a deploy target. Targets: {}",
                names(self.settings.targets.keys())
            );
        }
        let head = resolve_revision(self.root, head).with_context(|| {
            if head == "HEAD" {
                "a deployment needs a commit".to_owned()
            } else {
                format!("`{head}` is not a commit in this checkout; fetch it first")
            }
        })?;
        let mut comparisons: BTreeMap<String, Comparison> = BTreeMap::new();
        let mut changed = BTreeSet::new();
        let mut used = BTreeSet::new();
        let mut targets = Vec::new();
        for (id, target) in &self.settings.targets {
            if !only.is_empty() && !only.contains(id) {
                continue;
            }
            let (reason, base) = self.compare_with(id, &head, baselines)?;
            let mut planned = PlannedTarget {
                id: id.clone(),
                deploy: reason.deploys(),
                reason,
                base,
                causes: Vec::new(),
            };
            if let (Reason::Changed, Some(base)) = (reason, &planned.base) {
                if !comparisons.contains_key(base) {
                    let comparison = Comparison::new(self.root, base, &head)?;
                    comparisons.insert(base.clone(), comparison);
                }
                let comparison = &comparisons[base];
                planned.causes = self.causes(id, target, comparison)?;
                changed.extend(comparison.paths.iter().cloned());
                if planned.causes.is_empty() {
                    planned.reason = Reason::Unchanged;
                    planned.deploy = false;
                }
                used.extend(planned.causes.iter().filter_map(|cause| match cause {
                    Cause::Input { path } | Cause::Shared { path } => Some(path.clone()),
                    Cause::Dependency { .. } | Cause::Settings => None,
                }));
            }
            targets.push(planned);
        }
        let unused = changed
            .difference(&used)
            .filter(|path| !self.ignore.matches(path) && !is_compared(path))
            .cloned()
            .collect();
        Ok(DeployPlan {
            schema_version: SCHEMA_VERSION,
            environment: environment.to_owned(),
            head,
            targets,
            unused,
        })
    }

    /// The commit to compare a target with. `Changed` means that the files decide.
    fn compare_with(
        &self,
        id: &str,
        head: &str,
        baselines: &Baselines,
    ) -> Result<(Reason, Option<String>)> {
        let recorded = match baselines {
            Baselines::Forced => return Ok((Reason::Forced, None)),
            Baselines::Commit(base) => {
                let base = resolve_revision(self.root, base).with_context(|| {
                    format!("`{base}` is not a commit in this checkout; fetch it first")
                })?;
                return Ok((Reason::Changed, Some(base)));
            }
            Baselines::Recorded(commits) => commits.get(id),
        };
        let Some(recorded) = recorded else {
            return Ok((Reason::FirstDeployment, None));
        };
        let Ok(base) = resolve_revision(self.root, recorded) else {
            // Guessing here would redeploy everything on each run, and could put an old
            // commit back in production.
            if git_says(self.root, &["rev-parse", "--is-shallow-repository"])? {
                bail!(
                    "`{id}` was last deployed from {recorded}, which this shallow checkout does not have; set `fetch-depth: 0` on actions/checkout, or run `git fetch --unshallow`"
                );
            }
            return Ok((Reason::BaseMissing, Some(recorded.clone())));
        };
        let reason = if base != head && is_ancestor(self.root, head, &base)? {
            Reason::Superseded
        } else {
            Reason::Changed
        };
        Ok((reason, Some(base)))
    }

    fn causes(&self, id: &str, target: &Target, comparison: &Comparison) -> Result<Vec<Cause>> {
        let inputs = self.inputs(target)?;
        let mut causes = BTreeSet::new();
        if comparison.target_settings_changed(id) {
            causes.insert(Cause::Settings);
        }
        for path in &comparison.paths {
            if self.ignore.matches(path) {
                continue;
            }
            let shared = self.shared.matches(path)
                || (target.package.is_some()
                    && (self.package_shared.matches(path)
                        || comparison.shared_manifests.contains(path)));
            let owned = inputs.patterns.matches(path)
                || inputs.directories.iter().any(|directory| {
                    // A repository with a single package owns every file.
                    directory.is_empty()
                        || path
                            .strip_prefix(directory.as_str())
                            .is_some_and(|rest| rest.starts_with('/'))
                });
            if shared {
                causes.insert(Cause::Shared { path: path.clone() });
            } else if owned {
                causes.insert(Cause::Input { path: path.clone() });
            }
        }
        if let (Some(_), Some((before, after))) = (&target.package, &comparison.lockfiles) {
            // Root packages hold the build tools that every package uses.
            for directory in inputs.directories.iter().map(String::as_str).chain([""]) {
                let directory = if directory.is_empty() { "." } else { directory };
                let (before, after) = (before.installed(directory), after.installed(directory));
                let names = before.keys().chain(after.keys());
                causes.extend(
                    names
                        .filter(|name| before.get(*name) != after.get(*name))
                        .map(|name| Cause::Dependency { name: name.clone() }),
                );
            }
        }
        Ok(causes.into_iter().collect())
    }
}

/// Manifests whose content is compared, so a change without effect is not "unused".
fn is_compared(path: &str) -> bool {
    [
        PNPM_LOCKFILE,
        "package.json",
        "pnpm-workspace.yaml",
        "quality.yml",
    ]
    .contains(&path)
}

pub fn names<'a>(names: impl IntoIterator<Item = &'a String>) -> String {
    names
        .into_iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Everything that differs between a deployed commit and the checkout.
struct Comparison {
    paths: Vec<String>,
    /// Root manifests that changed in a way that affects every package.
    shared_manifests: BTreeSet<String>,
    /// Both sides of a changed lockfile that can be compared package by package.
    lockfiles: Option<(Lockfile, Lockfile)>,
    settings: Option<(Value, Value)>,
}

impl Comparison {
    fn new(root: &Path, base: &str, head: &str) -> Result<Self> {
        let paths = changed_paths(root, base, head)
            .with_context(|| format!("could not compare {base} with {head}"))?;
        let both = |path: &str| -> Result<Option<(Option<String>, Option<String>)>> {
            if !paths.iter().any(|changed| changed == path) {
                return Ok(None);
            }
            Ok(Some((show(root, base, path)?, show(root, head, path)?)))
        };
        let mut shared_manifests = BTreeSet::new();
        for (path, noise) in [
            ("package.json", MANIFEST_NOISE),
            ("pnpm-workspace.yaml", WORKSPACE_NOISE),
        ] {
            if let Some((before, after)) = both(path)? {
                let (before, after) = (without(before, &noise), without(after, &noise));
                if before.is_none() || before != after {
                    shared_manifests.insert(path.to_owned());
                }
            }
        }
        let mut lockfiles = None;
        if let Some((before, after)) = both(PNPM_LOCKFILE)? {
            let parse = |text: Option<String>| Lockfile::parse(&text?);
            lockfiles = parse(before)
                .zip(parse(after))
                .filter(|(before, after)| before.same_settings(after));
            if lockfiles.is_none() {
                shared_manifests.insert(PNPM_LOCKFILE.to_owned());
            }
        }
        // The root file may be unchanged while its local preset changed.
        let settings = if paths
            .iter()
            .any(|path| path.ends_with(".yml") || path.ends_with(".yaml"))
        {
            Some((targets_at(root, base)?, targets_at(root, head)?))
        } else {
            None
        };
        Ok(Self {
            paths,
            shared_manifests,
            lockfiles,
            settings,
        })
    }

    fn target_settings_changed(&self, id: &str) -> bool {
        self.settings
            .as_ref()
            .is_some_and(|(before, after)| before[id] != after[id])
    }
}

/// A manifest without the given top-level fields, or `None` when it cannot be read.
fn without(text: Option<String>, fields: &[&str]) -> Option<Value> {
    let mut value: Value = yaml_serde::from_str(&text?).ok()?;
    let object = value.as_object_mut()?;
    for field in fields {
        object.remove(*field);
    }
    Some(value)
}

/// Compare each revision with its own preset, never with the working copy.
fn targets_at(root: &Path, revision: &str) -> Result<Value> {
    let Some(text) = show(root, revision, "quality.yml")? else {
        return Ok(Value::Null);
    };
    let mut policy: yaml_serde::Value = yaml_serde::from_str(&text)?;
    crate::compact::expand(&mut policy)?;
    if let Some(reference) = crate::extends::reference(&policy)? {
        let mut base = match reference.as_str() {
            // Installed presets cannot define deploy settings. Never consult today's
            // node_modules when reading a historical revision.
            name if crate::extends::package(name)?.is_some() => yaml_serde::Value::Null,
            // History may predate `quality migrate`. Read old Way aliases silently; the
            // current file is still validated at runtime.
            name if crate::extends::is_bundled(name) => {
                crate::extends::load_with(root, &reference, crate::config::Legacy::Accept)?.base
            }
            _ => {
                let path = crate::extends::locate(&reference)?;
                let name = path.to_string_lossy().replace('\\', "/");
                let text = show(root, revision, &name)?
                    .with_context(|| format!("missing preset {name} at {revision}"))?;
                yaml_serde::from_str(&text)?
            }
        };
        crate::compact::expand(&mut base)?;
        crate::extends::merge(&mut base, policy);
        policy = base;
    }
    Ok(serde_json::to_value(&policy["deploy"]["targets"])?)
}

/// A file at a commit, or `None` when that commit does not have it.
fn show(root: &Path, revision: &str, path: &str) -> Result<Option<String>> {
    let output = crate::git::output(root, &["show", &format!("{revision}:./{path}")])?;
    Ok(output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned()))
}

fn git_says(root: &Path, args: &[&str]) -> Result<bool> {
    let output = crate::git::output(root, args)?;
    ensure!(output.status.success(), "git {} failed", args.join(" "));
    Ok(output.stdout.trim_ascii() == b"true")
}

fn is_ancestor(root: &Path, ancestor: &str, commit: &str) -> Result<bool> {
    let output = crate::git::output(root, &["merge-base", "--is-ancestor", ancestor, commit])?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!("Git could not compare {ancestor} with {commit}"),
    }
}

/// Files, directories, and glob patterns. A pattern also covers everything below a match.
struct Patterns(Vec<Regex>);

impl Patterns {
    fn new(patterns: &[String]) -> Result<Self> {
        let expanded: Vec<String> = patterns
            .iter()
            .flat_map(|pattern| {
                let pattern = pattern.trim_start_matches("./").trim_end_matches('/');
                [pattern.to_owned(), format!("{pattern}/**")]
            })
            .collect();
        crate::release::globs(&expanded).map(Self)
    }

    fn matches(&self, path: &str) -> bool {
        self.0.iter().any(|pattern| pattern.is_match(path))
    }
}
