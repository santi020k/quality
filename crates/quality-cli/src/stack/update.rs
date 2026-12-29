//! `quality stack update`: raises the versions that `quality stack check` calls outdated.
//!
//! Every edit is planned in memory first, so a problem leaves the repository as it was. The
//! recommended versions come from this binary. Only the commit of an Action's release tag,
//! which a binary cannot know, comes from the network.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde::Serialize;
use yaml_serde::Value;

use super::{
    Dependency, Frozen, Repository, StackPolicy, Status, Tool, catalog, catalog_version, classify,
    inspect, matches, numbers, portable, read, readiness,
};
use crate::cli::CiOutputFormat;
use crate::project::Project;
use crate::runner::REPORT_SCHEMA_VERSION;

const WORKSPACE: &str = "pnpm-workspace.yaml";
const PIN: &str = ".quality-version";

pub fn run(root: &Path, only: &[String], dry_run: bool, format: CiOutputFormat) -> Result<bool> {
    let tools = catalog()?;
    if let Some(unknown) = only.iter().find(|id| !tools.iter().any(|t| &t.id == *id)) {
        let known: Vec<_> = tools.iter().map(|tool| tool.id.as_str()).collect();
        bail!("unknown stack tool `{unknown}`; use {}", known.join(", "));
    }
    let repository = Repository::read(root)?;
    // The versions that must stay are in quality.yml.
    if let Some(error) = &repository.config_error {
        bail!("{error}");
    }
    let policy = repository.policy()?;
    // An exception that matches nothing, such as one with a mistyped path, freezes nothing.
    // The check refuses it, and an update would raise the version that it was meant to keep.
    inspect(root, &tools)?;
    let project = Project::discover(root)?;
    let mut plan = Plan::new(root);
    for tool in &tools {
        if (only.is_empty() || only.contains(&tool.id)) && !repository.is_source_of(tool) {
            plan.update(tool, &repository, &policy, &project)?;
        }
    }
    let files = plan.targets()?;
    if !dry_run {
        for (path, text) in files {
            crate::atomic::write(&path, text.as_bytes())?;
        }
    }
    match format {
        CiOutputFormat::Pretty => plan.print(&project, dry_run),
        CiOutputFormat::Json => println!(
            "{}",
            serde_json::to_string_pretty(&plan.report(&project, dry_run))?
        ),
    }
    Ok(plan.by_hand.is_empty())
}

/// `quality stack update --format json`.
#[derive(Serialize)]
struct UpdateReport<'a> {
    schema_version: u8,
    /// False when something is left to change by hand, which also exits with 1.
    ok: bool,
    quality_version: &'static str,
    root: String,
    dry_run: bool,
    /// Every version that changed, or would change in a dry run.
    updates: &'a [Update],
    /// The files those versions are in.
    files: BTreeSet<&'a str>,
    /// Whether a lockfile has to be installed again to follow the manifests.
    install: bool,
    by_hand: &'a [String],
    notes: &'a BTreeSet<String>,
    /// The closing sentence of the readable output.
    message: String,
}

/// One or more places in a file that got a new version.
#[derive(Serialize)]
struct Update {
    #[serde(rename = "tool")]
    name: String,
    from: String,
    to: String,
    file: String,
}

struct Plan<'a> {
    root: &'a Path,
    /// The text of each file that was read: as it is, and as it will be.
    files: BTreeMap<String, (String, String)>,
    updates: Vec<Update>,
    by_hand: Vec<String>,
    notes: BTreeSet<String>,
    /// Whether a lockfile has to follow a manifest.
    install: bool,
}

impl<'a> Plan<'a> {
    fn new(root: &'a Path) -> Self {
        Self {
            root,
            files: BTreeMap::new(),
            updates: Vec::new(),
            by_hand: Vec::new(),
            notes: BTreeSet::new(),
            install: false,
        }
    }

    fn update(
        &mut self,
        tool: &Tool,
        repository: &Repository,
        policy: &StackPolicy,
        project: &Project,
    ) -> Result<()> {
        let packages: Vec<_> = repository
            .dependencies
            .iter()
            .filter(|package| {
                tool.packages
                    .iter()
                    .any(|name| matches(name, &package.name))
            })
            .collect();
        let Some(recommended) = tool.recommended.as_deref() else {
            let names: BTreeSet<_> = packages.iter().map(|p| p.name.as_str()).collect();
            for name in names {
                self.by_hand.push(format!(
                    "{name} is deprecated. Replace it with {}: {}",
                    tool.replaced_by.as_deref().unwrap_or_default(),
                    tool.docs
                ));
            }
            return Ok(());
        };
        if tool.id == "quality" {
            self.update_pin(tool, recommended, repository)?;
            self.update_readiness(tool, recommended, &repository.readiness)?;
        }
        self.update_packages(tool, recommended, &packages, repository, policy)?;
        self.update_workflows(tool, recommended, project)
    }

    fn update_pin(
        &mut self,
        tool: &Tool,
        recommended: &str,
        repository: &Repository,
    ) -> Result<()> {
        let Some(pin) = &repository.quality_pin else {
            return Ok(());
        };
        ensure!(
            classify(tool, pin) != Status::Newer,
            "this project pins quality {pin} in {PIN}, which recommends newer versions than \
             quality {recommended}; run `quality stack update` with quality {pin}"
        );
        if is_outdated(tool, pin) {
            let text = self.text(PIN)?.replacen(pin.as_str(), recommended, 1);
            self.change(PIN, text, &tool.name, pin, recommended);
        }
        Ok(())
    }

    /// Raises the exact Quality versions that `quality-readiness.json` compares with CI.
    fn update_readiness(
        &mut self,
        tool: &Tool,
        recommended: &str,
        readiness: &readiness::Readiness,
    ) -> Result<()> {
        let file = readiness::FILE;
        if let Some(problem) = &readiness.problem {
            self.by_hand.push(format!(
                "{problem}. Check its exact Quality versions against {recommended}."
            ));
            return Ok(());
        }
        // Every pin is checked before any is planned, so a newer one changes nothing.
        for pin in &readiness.pins {
            let version = &pin.version;
            ensure!(
                classify(tool, &readiness::exact(version)) != Status::Newer,
                "{file} requires quality {version}, which recommends newer versions than \
                 quality {recommended}; run `quality stack update` with quality {version}"
            );
        }
        for pin in &readiness.pins {
            let version = &pin.version;
            if !is_outdated(tool, &readiness::exact(version)) {
                continue;
            }
            let next = same_prefix(version, recommended);
            let Some(text) = readiness::set(&self.text(file)?, pin, &next) else {
                let pointer = &pin.pointer;
                self.by_hand
                    .push(format!("Set quality to `{next}` at `{pointer}` in {file}."));
                continue;
            };
            self.note_major(tool, base(version), recommended);
            self.change(file, text, &tool.name, base(version), recommended);
        }
        Ok(())
    }

    fn update_packages(
        &mut self,
        tool: &Tool,
        recommended: &str,
        packages: &[&Dependency],
        repository: &Repository,
        policy: &StackPolicy,
    ) -> Result<()> {
        // Manifests that stay on another version of the tool, which has its own requirements.
        let mut held: BTreeSet<&str> = packages
            .iter()
            .filter(|package| {
                frozen(policy, package).is_some()
                    || matches!(
                        classify(tool, base(&package.version)),
                        Status::Newer | Status::Unknown
                    )
            })
            .map(|package| package.manifest.as_str())
            .collect();
        let mut replaced = BTreeSet::new();
        for uses in by_place(packages.iter().copied()) {
            let left = self.by_hand.len();
            let stale: Vec<_> = uses
                .iter()
                .filter(|package| {
                    is_outdated(tool, &package.version) && frozen(policy, package).is_none()
                })
                .collect();
            let package = uses[0];
            let Dependency {
                name,
                declared,
                source,
                ..
            } = package;
            if stale.is_empty() {
                continue;
            }
            // A short range such as `^1` also accepts the old version of the lockfile.
            let is_complete = numbers(base(declared)).is_some_and(|(parts, _)| parts.len() == 3);
            let is_ahead = classify(tool, base(declared)) == Status::Newer;
            if is_ahead {
                held.extend(uses.iter().map(|package| package.manifest.as_str()));
            }
            if is_ahead || is_complete && !is_outdated(tool, declared) {
                // The manifest is right, and only the lockfile is behind it.
                self.install = true;
                continue;
            }
            if let Some(pin) = uses.iter().find_map(|package| frozen(policy, package)) {
                self.by_hand.push(format!(
                    "{name} in {source} also serves {}, which quality.yml keeps at {}. Give that \
                     project its own catalog.",
                    pin.path, pin.version
                ));
                held.extend(uses.iter().map(|package| package.manifest.as_str()));
                continue;
            }
            let Some(next) = raise(declared, recommended) else {
                self.by_hand.push(format!(
                    "{name} {} comes from `{declared}` in {source}. Choose a range that starts at \
                     {recommended}.",
                    stale[0].version
                ));
                held.extend(uses.iter().map(|package| package.manifest.as_str()));
                continue;
            };
            replaced.insert(base(declared).to_owned());
            replaced.extend(stale.iter().map(|package| package.version.clone()));
            self.note_major(tool, base(declared), recommended);
            self.set_package(&tool.name, package, &next)?;
            if self.by_hand.len() > left {
                held.extend(uses.iter().map(|package| package.manifest.as_str()));
            }
        }
        let kept = versions_in(packages.iter().copied(), &held);
        self.update_release_ages(&tool.name, &replaced, &kept, recommended, |name| {
            is_family(tool, name)
        })?;
        // The tool needs exact versions of other packages only at its recommended version.
        if packages
            .iter()
            .any(|package| !held.contains(package.manifest.as_str()))
        {
            for (name, version) in &tool.requires {
                self.set_requirement(tool, name, version, repository, &held)?;
            }
        }
        Ok(())
    }

    fn set_requirement(
        &mut self,
        tool: &Tool,
        name: &str,
        version: &str,
        repository: &Repository,
        held: &BTreeSet<&str>,
    ) -> Result<()> {
        let all = repository
            .dependencies
            .iter()
            .filter(|package| package.name == name);
        let is_held = |package: &Dependency| held.contains(package.manifest.as_str());
        let mut replaced = BTreeSet::new();
        for uses in by_place(all.clone()) {
            if uses
                .iter()
                .all(|package| is_held(package) || package.version == version)
            {
                continue;
            }
            if uses[0].declared == version {
                self.install = true;
                continue;
            }
            if let Some(other) = uses.iter().find(|package| is_held(package)) {
                self.by_hand.push(format!(
                    "{name} in {} also serves {}, which stays on another {}. Give that project \
                     its own catalog.",
                    other.source, other.manifest, tool.name
                ));
                continue;
            }
            replaced.insert(base(&uses[0].declared).to_owned());
            replaced.extend(uses.iter().map(|package| package.version.clone()));
            self.set_package(name, uses[0], version)?;
        }
        let kept = versions_in(all, held);
        self.update_release_ages(name, &replaced, &kept, version, |entry| entry == name)
    }

    /// Writes a package's version where a manifest or a pnpm catalog declares it.
    fn set_package(&mut self, label: &str, package: &Dependency, next: &str) -> Result<()> {
        let Dependency {
            name,
            declared,
            source,
            group,
            ..
        } = package;
        let text = self.text(source)?;
        let updated = if source == WORKSPACE {
            set_catalog_version(&text, group, name, declared, next)
        } else {
            let key = name.replace('~', "~0").replace('/', "~1");
            Some(crate::release::replace_pointer(
                &text,
                &format!("/{group}/{key}"),
                next,
            )?)
        };
        match updated {
            Some(text) => {
                self.install = true;
                self.change(source, text, label, base(declared), base(next));
            }
            None => self
                .by_hand
                .push(format!("Set {name} to `{next}` in {source}.")),
        }
        Ok(())
    }

    /// Moves the `minimumReleaseAgeExclude` entries of replaced versions to the new one, so
    /// that pnpm installs a release from today. An entry also keeps a version still in use.
    fn update_release_ages(
        &mut self,
        label: &str,
        replaced: &BTreeSet<String>,
        kept: &BTreeSet<&str>,
        next: &str,
        applies: impl Fn(&str) -> bool,
    ) -> Result<()> {
        if replaced.is_empty() || read(&self.root.join(WORKSPACE))?.is_none() {
            return Ok(());
        }
        let text = self.text(WORKSPACE)?;
        let mut inside = false;
        let mut updated = String::with_capacity(text.len());
        let mut changed = Vec::new();
        for line in text.split_inclusive('\n') {
            if let Some(key) = top_level_key(line) {
                inside = key == "minimumReleaseAgeExclude";
            }
            let entry = inside.then(|| release_age_entry().captures(line)).flatten();
            let Some(entry) = entry else {
                updated.push_str(line);
                continue;
            };
            let name = &entry["name"];
            let mut versions: Vec<&str> = Vec::new();
            for version in entry["versions"].split("||").map(str::trim) {
                let is_replaced = replaced.contains(version) && applies(name);
                if is_replaced && version != next {
                    changed.push(version.to_owned());
                }
                let stays = !is_replaced || kept.contains(version);
                for version in [stays.then_some(version), is_replaced.then_some(next)]
                    .into_iter()
                    .flatten()
                {
                    if !versions.contains(&version) {
                        versions.push(version);
                    }
                }
            }
            let range = entry.name("versions").expect("a named group").range();
            updated.push_str(&line[..range.start]);
            updated.push_str(&versions.join(" || "));
            updated.push_str(&line[range.end..]);
        }
        for version in changed {
            self.change(WORKSPACE, updated.clone(), label, &version, next);
        }
        Ok(())
    }

    fn update_workflows(
        &mut self,
        tool: &Tool,
        recommended: &str,
        project: &Project,
    ) -> Result<()> {
        let mut commit = None;
        for path in project.relative_paths().map(portable) {
            let is_yaml = path.ends_with(".yml") || path.ends_with(".yaml");
            // A local Action pins the same Actions as the workflows that call it.
            if is_yaml
                && (path.starts_with(".github/workflows/") || path.starts_with(".github/actions/"))
            {
                self.update_workflow(tool, recommended, &path, &mut commit)?;
            }
        }
        Ok(())
    }

    fn update_workflow(
        &mut self,
        tool: &Tool,
        recommended: &str,
        path: &str,
        commit: &mut Option<String>,
    ) -> Result<()> {
        let text = self.text(path)?;
        let has_installer =
            tool.id == "quality" && text.contains("//quality.santi020k.com/install");
        if !text.contains(&tool.repository) && !has_installer {
            return Ok(());
        }
        let mut updated = String::with_capacity(text.len());
        let mut changed = Vec::new();
        let mut installers = BTreeSet::new();
        // Whether the last installer was Quality's, whose version can follow on another line.
        let mut is_quality_installer = false;
        // The column of the last `uses` of this tool, and the path of its Action.
        let mut step: Option<(usize, String)> = None;
        for line in text.split_inclusive('\n') {
            let content = line.trim_start();
            let column = line.len() - content.len();
            if content.is_empty() || content.starts_with('#') {
                updated.push_str(line);
                continue;
            }
            if step.as_ref().is_some_and(|(start, _)| column < *start) {
                step = None;
            }
            if let Some(uses) = uses_line().captures(line) {
                let part = |name| uses.name(name).map(|part| part.as_str());
                step = (part("action") == Some(&tool.repository)).then(|| {
                    let start = uses.name("key").expect("a named group").start();
                    (start, part("path").unwrap_or_default().to_owned())
                });
                if step.is_some() {
                    let reference = &uses["ref"];
                    let comment = part("comment").filter(|text| is_outdated(tool, text));
                    let next = if is_outdated(tool, reference) {
                        Some(same_precision(reference, recommended))
                    } else if comment.is_some() && is_commit(reference) {
                        if commit.is_none() {
                            *commit = Some(release_commit(self.root, tool, recommended)?);
                        }
                        commit.clone()
                    } else {
                        if let Some(comment) = comment.filter(|_| numbers(reference).is_none()) {
                            self.by_hand.push(format!(
                                "{path} follows `{reference}` of {}, marked {comment}. Pin it to \
                                 {recommended}, or correct the comment.",
                                tool.repository
                            ));
                        }
                        None
                    };
                    if let Some(next) = next {
                        let from = comment.unwrap_or(reference);
                        changed.push(from.trim_start_matches('v').to_owned());
                        let mut line = line.to_owned();
                        // The later part first, so that the earlier range stays valid.
                        if let Some(comment) = comment {
                            let range = uses.name("comment").expect("a named group").range();
                            line.replace_range(range, &same_prefix(comment, recommended));
                        }
                        let range = uses.name("ref").expect("a named group").range();
                        line.replace_range(range, &next);
                        updated.push_str(&line);
                        continue;
                    }
                }
            } else if let Some((_, action)) = &step {
                // The version that the Action installs, when a workflow names it.
                let input = version_input().captures(line).filter(|input| {
                    names_version(tool, action, &input["key"])
                        && is_outdated(tool, &input["version"])
                });
                if let Some(input) = input {
                    let version = input.name("version").expect("a named group");
                    changed.push(version.as_str().trim_start_matches('v').to_owned());
                    updated.push_str(&line[..version.start()]);
                    updated.push_str(&same_precision(version.as_str(), recommended));
                    updated.push_str(&line[version.end()..]);
                    continue;
                }
            }
            if line.contains("/install.") {
                is_quality_installer = line.contains("//quality.santi020k.com/install.");
            }
            // An installer's address and its argument have to change together.
            installers.extend(
                installer_line()
                    .captures_iter(line)
                    .filter(|installer| match installer.name("repository") {
                        Some(repository) => repository.as_str() == tool.repository,
                        None => {
                            has_installer
                                && (is_quality_installer || installer.name("piped").is_none())
                        }
                    })
                    .filter_map(|installer| {
                        let version = installer.name("version").or(installer.name("argument"))?;
                        Some(version.as_str().to_owned())
                    })
                    .filter(|version| is_outdated(tool, version)),
            );
            updated.push_str(line);
        }
        // YAML can also give the inputs on one line, or before `uses`.
        let mut inputs = BTreeSet::new();
        if let Ok(workflow) = yaml_serde::from_str(&updated) {
            old_inputs(tool, &workflow, &mut inputs);
        }
        for (key, version) in inputs {
            self.by_hand.push(format!(
                "{path} asks for {} {version} in `{key}`. Change it to {recommended}.",
                tool.name
            ));
        }
        for version in installers {
            self.by_hand.push(format!(
                "{path} installs {} {version}. Change it to {recommended}.",
                tool.name
            ));
        }
        for version in changed {
            self.note_major(tool, &version, recommended);
            self.change(path, updated.clone(), &tool.name, &version, recommended);
        }
        Ok(())
    }

    /// The text of a file with the changes planned so far.
    fn text(&mut self, path: &str) -> Result<String> {
        if let Some((_, planned)) = self.files.get(path) {
            return Ok(planned.clone());
        }
        let text = read(&self.root.join(path))?.with_context(|| format!("{path} is gone"))?;
        self.files
            .insert(path.to_owned(), (text.clone(), text.clone()));
        Ok(text)
    }

    fn change(&mut self, path: &str, text: String, name: &str, from: &str, to: &str) {
        if let Some((_, planned)) = self.files.get_mut(path) {
            *planned = text;
        }
        self.updates.push(Update {
            name: name.to_owned(),
            from: from.to_owned(),
            to: to.to_owned(),
            file: path.to_owned(),
        });
    }

    fn note_major(&mut self, tool: &Tool, from: &str, to: &str) {
        let major = |version| numbers(version).and_then(|(parts, _)| parts.first().copied());
        if let (Some(old), Some(new)) = (major(from), major(to))
            && old < new
        {
            self.notes.insert(format!(
                "{} {new} is a major version. Read what changed: {}",
                tool.name, tool.docs
            ));
        }
    }

    /// The files to write, and their text.
    fn targets(&self) -> Result<Vec<(PathBuf, &str)>> {
        let root = resolve(self.root)?;
        let mut files = Vec::new();
        for (path, (current, planned)) in &self.files {
            if current != planned {
                // Writing to a symlink would replace the link and leave its target as it was.
                let target = resolve(&self.root.join(path))?;
                ensure!(
                    target.starts_with(&root),
                    "{path} is a link to a file outside this repository; no file was changed"
                );
                files.push((target, planned.as_str()));
            }
        }
        Ok(files)
    }

    fn print(&self, project: &Project, dry_run: bool) {
        const SHOWN: usize = 6;
        let term = crate::term::terminal();
        let (style, symbols) = (term.style, term.symbols);
        println!("Stack: {}", self.root.display());
        println!();
        let mut names: Vec<&str> = Vec::new();
        for update in &self.updates {
            if !names.contains(&update.name.as_str()) {
                names.push(&update.name);
            }
        }
        for name in names {
            let updates = self.updates.iter().filter(|update| update.name == name);
            let mut from = BTreeSet::new();
            let mut files: BTreeMap<&str, usize> = BTreeMap::new();
            let mut to = "";
            for update in updates {
                from.insert(update.from.as_str());
                *files.entry(&update.file).or_default() += 1;
                to = &update.to;
            }
            let from: Vec<_> = from.into_iter().collect();
            println!(
                "  {} {} {} {} {to}",
                style.accent(symbols.tick),
                style.bold(name),
                from.join(", "),
                symbols.arrow
            );
            let files: Vec<_> = files
                .iter()
                .map(|(file, count)| format!("{file} ({count})"))
                .collect();
            let files: Vec<_> = files.iter().map(String::as_str).collect();
            println!("      {}", style.dim(&crate::term::sample(&files, SHOWN)));
        }
        for line in &self.by_hand {
            println!("  {} {line}", style.yellow(symbols.warning));
        }
        for line in &self.notes {
            println!("  {} {line}", symbols.info);
        }
        if !self.updates.is_empty() || !self.by_hand.is_empty() {
            println!();
        }
        println!("{}", self.outcome(project, dry_run));
    }

    fn report(&self, project: &Project, dry_run: bool) -> UpdateReport<'_> {
        UpdateReport {
            schema_version: REPORT_SCHEMA_VERSION,
            ok: self.by_hand.is_empty(),
            quality_version: env!("CARGO_PKG_VERSION"),
            root: self.root.display().to_string(),
            dry_run,
            updates: &self.updates,
            files: self
                .updates
                .iter()
                .map(|update| update.file.as_str())
                .collect(),
            install: self.install,
            by_hand: &self.by_hand,
            notes: &self.notes,
            message: self.outcome(project, dry_run),
        }
    }

    fn outcome(&self, project: &Project, dry_run: bool) -> String {
        let install = format!(
            "`{} install`",
            crate::config::project_package_manager(project)
        );
        if self.updates.is_empty() {
            return if self.install {
                format!("The manifests are current. Run {install} to update the lockfile.")
            } else if self.by_hand.is_empty() {
                "Nothing to update.".to_owned()
            } else {
                "Nothing to update automatically.".to_owned()
            };
        }
        let files: BTreeSet<_> = self.updates.iter().map(|update| &update.file).collect();
        let count = format!(
            "{} in {}",
            crate::term::plural(self.updates.len(), "version"),
            crate::term::plural(files.len(), "file")
        );
        if dry_run {
            return format!("Would update {count}.");
        }
        let next = if self.install {
            format!("{install} and then `quality stack check`")
        } else {
            "`quality stack check`".to_owned()
        };
        format!("Updated {count}. Run {next}.")
    }
}

fn resolve(path: &Path) -> Result<PathBuf> {
    path.canonicalize()
        .with_context(|| format!("could not resolve {}", path.display()))
}

/// Dependencies that one line declares, such as every use of a catalog entry.
fn by_place<'a>(packages: impl Iterator<Item = &'a Dependency>) -> Vec<Vec<&'a Dependency>> {
    let mut places: BTreeMap<_, Vec<&Dependency>> = BTreeMap::new();
    for package in packages {
        places
            .entry((&package.source, &package.group, &package.name))
            .or_default()
            .push(package);
    }
    places.into_values().collect()
}

/// The versions of the packages in some manifests.
fn versions_in<'a>(
    packages: impl Iterator<Item = &'a Dependency>,
    manifests: &BTreeSet<&str>,
) -> BTreeSet<&'a str> {
    packages
        .filter(|package| manifests.contains(package.manifest.as_str()))
        .map(|package| package.version.as_str())
        .collect()
}

fn frozen<'a>(policy: &'a StackPolicy, package: &Dependency) -> Option<&'a Frozen> {
    policy.exceptions.iter().find(|pin| {
        pin.path == package.manifest
            && pin.package == package.name
            && pin.version == package.version
    })
}

/// Packages that are released together, such as the binaries of each platform.
fn is_family(tool: &Tool, name: &str) -> bool {
    tool.packages.iter().any(|package| matches(package, name))
        || tool.packages.first().is_some_and(|main| {
            name.strip_prefix(main.as_str())
                .is_some_and(|rest| rest.starts_with('-'))
        })
}

fn is_outdated(tool: &Tool, version: &str) -> bool {
    matches!(
        classify(tool, base(version)),
        Status::Outdated | Status::Incompatible
    )
}

/// A version without its range operator.
fn base(version: &str) -> &str {
    version.trim_start_matches(['^', '~', '=', 'v'])
}

/// `^6.1.0` becomes `^7.0.0`. A range such as `>=6 <8` was somebody's decision, so it is `None`.
fn raise(declared: &str, recommended: &str) -> Option<String> {
    let version = base(declared);
    numbers(version)?;
    let operator = &declared[..declared.len() - version.len()];
    Some(format!("{operator}{recommended}"))
}

fn same_prefix(version: &str, recommended: &str) -> String {
    let prefix = if version.starts_with('v') { "v" } else { "" };
    format!("{prefix}{recommended}")
}

/// A moving tag stays one: `v4` becomes `v5`, not `v5.0.0`.
fn same_precision(reference: &str, recommended: &str) -> String {
    let parts = numbers(reference).map_or(3, |(parts, _)| parts.len());
    if parts == 3 {
        return same_prefix(reference, recommended);
    }
    let short: Vec<_> = recommended.split('.').take(parts).collect();
    same_prefix(reference, &short.join("."))
}

/// Whether an input of one of the tool's Actions is the version that the Action installs.
fn names_version(tool: &Tool, action: &str, input: &str) -> bool {
    match input {
        "version" => matches!(
            action,
            "" | "/actions/setup-quality"
                | "/actions/check-pr-title"
                | "/.github/workflows/reusable-pnpm-ci.yml"
                | "/.github/workflows/reusable-pr-title.yml"
        ),
        "quality-version" | "quality-range" => tool.id == "quality",
        _ => false,
    }
}

/// The outdated versions that a workflow still gives to the tool's Actions.
fn old_inputs(tool: &Tool, value: &Value, found: &mut BTreeSet<(String, String)>) {
    for item in value.as_sequence().into_iter().flatten() {
        old_inputs(tool, item, found);
    }
    let Some(mapping) = value.as_mapping() else {
        return;
    };
    for item in mapping.values() {
        old_inputs(tool, item, found);
    }
    let action = value
        .get("uses")
        .and_then(Value::as_str)
        .and_then(|uses| uses.split('@').next())
        .and_then(|uses| uses.strip_prefix(tool.repository.as_str()))
        .filter(|path| path.is_empty() || path.starts_with('/'));
    let inputs = value.get("with").and_then(Value::as_mapping);
    let (Some(action), Some(inputs)) = (action, inputs) else {
        return;
    };
    for (key, version) in inputs {
        if let (Some(key), Some(version)) = (key.as_str(), version.as_str())
            && names_version(tool, action, key)
            && is_outdated(tool, version)
        {
            found.insert((key.to_owned(), version.to_owned()));
        }
    }
}

fn is_commit(reference: &str) -> bool {
    matches!(reference.len(), 40 | 64) && reference.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The commit of a tool's release tag on GitHub.
fn release_commit(root: &Path, tool: &Tool, version: &str) -> Result<String> {
    let tag = format!("refs/tags/v{version}");
    let peeled = format!("{tag}^{{}}");
    let output = crate::git::command(root)
        .args(["ls-remote", "--"])
        .arg(format!("https://github.com/{}", tool.repository))
        .args([&tag, &peeled])
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .context("could not run Git; is it installed?")?;
    let advice = format!(
        "no file was changed; to update the other tools, name them, such as \
         `quality stack update {}`",
        if tool.id == "pawl" { "lumen" } else { "pawl" }
    );
    ensure!(
        output.status.success(),
        "could not look up {} v{version}: {}\n{advice}",
        tool.repository,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let text = String::from_utf8_lossy(&output.stdout);
    let find = |name: &str| {
        text.lines()
            .filter_map(|line| line.split_once('\t'))
            .find(|(commit, reference)| *reference == name && is_commit(commit))
            .map(|(commit, _)| commit.to_owned())
    };
    // An annotated tag has an object of its own, and the peeled name is its commit.
    find(&peeled).or_else(|| find(&tag)).with_context(|| {
        format!(
            "{} has no v{version} release, and its Actions are pinned by commit\n{advice}",
            tool.repository
        )
    })
}

/// Replaces one version in a pnpm catalog and keeps the rest of the file, comments included.
/// `None` when the entry is not on a line of its own.
fn set_catalog_version(
    text: &str,
    catalog: &str,
    name: &str,
    from: &str,
    to: &str,
) -> Option<String> {
    let entry = Regex::new(&format!(
        r#"^\s+['"]?{}['"]?\s*:\s*['"]?(?P<version>{})['"]?\s*(?:#.*)?\s*$"#,
        regex::escape(name),
        regex::escape(from)
    ))
    .expect("valid catalog entry regular expression");
    let named = Regex::new(r#"^\s+['"]?(?P<name>[^'"\s:]+)['"]?\s*:\s*(?:#.*)?\s*$"#)
        .expect("valid catalog name regular expression");
    let mut section = String::new();
    let mut current = String::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if let Some(key) = top_level_key(line) {
            section = key.to_owned();
            current.clear();
        } else if let Some(key) = named.captures(line) {
            current = key["name"].to_owned();
        }
        let here = match section.as_str() {
            "catalog" => catalog == "default",
            "catalogs" => current == catalog,
            _ => false,
        };
        if let Some(found) = entry.captures(line).filter(|_| here) {
            let range = found.name("version").expect("a named group").range();
            let mut updated = text.to_owned();
            updated.replace_range(offset + range.start..offset + range.end, to);
            let parsed: Value = yaml_serde::from_str(&updated).ok()?;
            return (catalog_version(&parsed, catalog, name) == Some(to)).then_some(updated);
        }
        offset += line.len();
    }
    None
}

/// The key of a YAML line that starts at the first column.
fn top_level_key(line: &str) -> Option<&str> {
    if line.starts_with([' ', '\t', '#', '-', '\r', '\n']) {
        return None;
    }
    line.split_once(':')
        .map(|(key, _)| key.trim_matches(['"', '\'']))
}

fn release_age_entry() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r##"^\s*-\s*['"]?(?P<name>@?[^@'"\s]+)@(?P<versions>\d[^'"#]*?)['"]?\s*(?:#.*)?\s*$"##,
        )
        .expect("valid release age entry regular expression")
    })
}

fn uses_line() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r##"^\s*(?:-\s*)?(?P<key>uses):\s*['"]?(?P<action>[\w.-]+/[\w.-]+)(?P<path>/[^@\s'"]*)?@(?P<ref>[^\s'"#]+)['"]?(?:[ \t]+#[ \t]*(?P<comment>\S+))?"##,
        )
        .expect("valid workflow reference regular expression")
    })
}

fn version_input() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r##"^\s*(?P<key>quality-version|quality-range|version):\s*['"]?(?P<version>v?\d[^\s'"#]*)"##)
            .expect("valid version input regular expression")
    })
}

fn installer_line() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r#"(?:^|[\s/"'])(?P<repository>[\w.-]+/[\w.-]+)[/\s]+v(?P<version>\d[^/\s"']*)|(?:(?P<piped>-s\s+--)|QUALITY_VERSION\s*[:=]|//quality\.santi020k\.com/install\.(?:sh|ps1)\b[^&;]*?)\s*["']?v(?P<argument>\d[^\s"';]*)"#,
        )
        .expect("valid installer regular expression")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quality(recommended: &str) -> Tool {
        let mut tool = catalog()
            .unwrap()
            .into_iter()
            .find(|tool| tool.id == "quality")
            .unwrap();
        tool.recommended = Some(recommended.to_owned());
        tool
    }

    #[test]
    fn exact_readiness_pins_follow_the_recommendation() {
        let directory = tempfile::tempdir().unwrap();
        let text = "[\n  { \"tools\": [{ \"name\": \"quality\", \"compare\": \"exact\", \"version\": \"v5.1\" }] },\n  { \"note\": \"5.1\", \"tools\": [{ \"name\": \"quality\", \"compare\": \"exact\", \"version\": \"5.2.0\" }] }\n]\n";
        std::fs::write(directory.path().join(readiness::FILE), text).unwrap();
        let tool = quality("5.2.0");
        let mut plan = Plan::new(directory.path());
        plan.update_readiness(&tool, "5.2.0", &readiness::Readiness::parse(Some(text)))
            .unwrap();
        assert!(plan.by_hand.is_empty(), "{:?}", plan.by_hand);
        assert_eq!(
            plan.files[readiness::FILE].1,
            text.replacen("\"v5.1\"", "\"v5.2.0\"", 1)
        );
        assert_eq!(plan.updates.len(), 1);
        assert_eq!(plan.updates[0].from, "5.1");
    }

    #[test]
    fn a_newer_or_unclear_readiness_file_changes_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let tool = quality("5.2.0");
        let newer = readiness::Readiness::parse(Some(
            r#"{ "tools": [{ "name": "quality", "compare": "exact", "version": "5.3" }] }"#,
        ));
        let mut plan = Plan::new(directory.path());
        assert!(plan.update_readiness(&tool, "5.2.0", &newer).is_err());
        assert!(plan.files.is_empty() && plan.updates.is_empty());
        let broken = readiness::Readiness::parse(Some("{"));
        let mut plan = Plan::new(directory.path());
        plan.update_readiness(&tool, "5.2.0", &broken).unwrap();
        assert_eq!(plan.by_hand.len(), 1);
        assert!(plan.files.is_empty() && plan.updates.is_empty());
    }

    #[test]
    fn a_range_keeps_its_operator_and_an_open_range_is_left_alone() {
        for (declared, expected) in [
            ("6.1.0", Some("7.0.0")),
            ("^6.1.0", Some("^7.0.0")),
            ("~6.1", Some("~7.0.0")),
            ("v6", Some("v7.0.0")),
            (">=6 <8", None),
            ("6.x", None),
            ("latest", None),
            ("catalog:", None),
        ] {
            assert_eq!(raise(declared, "7.0.0").as_deref(), expected, "{declared}");
        }
    }

    #[test]
    fn a_moving_tag_stays_a_moving_tag() {
        assert_eq!(same_precision("v4", "5.1.2"), "v5");
        assert_eq!(same_precision("v4.9", "5.1.2"), "v5.1");
        assert_eq!(same_precision("v4.9.0", "5.1.2-rc.1"), "v5.1.2-rc.1");
        assert_eq!(same_precision("4.9.0", "5.1.2"), "5.1.2");
    }

    #[test]
    fn a_catalog_entry_changes_in_place() {
        let text = "# shared\r\ncatalog:\r\n  # keep\r\n  '@a/b': \"1.0.0\" # why\r\n  '@a/b-c': 1.0.0\r\ncatalogs:\r\n  old:\r\n    '@a/b': 1.0.0\r\n  older:\r\n    '@a/b': 1.0.0\r\noverrides:\r\n  '@a/b': 1.0.0\r\n";
        let changed = |catalog| set_catalog_version(text, catalog, "@a/b", "1.0.0", "2.0.0");
        assert_eq!(
            changed("default").unwrap(),
            text.replacen("\"1.0.0\"", "\"2.0.0\"", 1)
        );
        assert_eq!(
            changed("older").unwrap(),
            text.replace("older:\r\n    '@a/b': 1.0.0", "older:\r\n    '@a/b': 2.0.0")
        );
        assert_eq!(changed("missing"), None);
        // An entry that shares its line with others is for a person to change.
        let flow = "catalog: { '@a/b': 1.0.0 }\n";
        assert_eq!(
            set_catalog_version(flow, "default", "@a/b", "1.0.0", "2.0.0"),
            None
        );
    }
}
