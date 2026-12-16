//! Releases: change files, versions, changelogs, tags, GitHub Releases, and npm.
//!
//! `add`, `status`, `version`, `check`, `sync`, and `notes` work offline on the
//! checkout. `pr`, `publish`, and `promote` use the repository's own `git`, `gh`,
//! and package manager, which hold the credentials. `quality check` never runs
//! any of this.

mod changelog;
mod files;
mod fragments;
mod github;
mod location;
mod migrate;
mod plan;
mod semver;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::cli::{CiOutputFormat, ReleaseCommand};
use files::Files;
use fragments::Change;
use location::{VersionLocation, replace_pointer, validate_path};
use plan::Release;
pub use semver::Level;
use semver::Version;

const REPORT_SCHEMA_VERSION: u8 = 1;
const VERSION_PLACEHOLDER: &str = "{version}";
pub const DEFAULT_CHANGES: &str = ".changeset";

/// The `release` section of quality.yml.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseConfig {
    /// Directory that holds pending change files.
    #[serde(
        default = "default_changes",
        skip_serializing_if = "is_default_changes"
    )]
    changes: PathBuf,
    /// GitHub `owner/name`. Adds links to changelog entries and selects the
    /// repository to publish to when the environment does not name one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repository: Option<String>,
    packages: BTreeMap<String, Package>,
    /// Groups that always release together with one version.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    fixed: Vec<Vec<String>>,
    /// Groups whose released members share one version.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    linked: Vec<Vec<String>>,
    /// Commands that refresh generated files after versions change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    after_version: Vec<Step>,
    /// Commands that run once, only when something is about to be published.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    before_publish: Vec<Step>,
}

/// One independently versioned unit.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Package {
    /// The only source of the released version.
    version: VersionLocation,
    /// Other places that must carry the same version.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sync: Vec<VersionLocation>,
    /// Files and directories the package owns. Defaults to the version file's directory.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    paths: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    changelog: Option<PathBuf>,
    /// Git tag and GitHub Release. Without it the package only gets a version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    /// Set to false to create only the tag, without a GitHub Release.
    #[serde(default = "enabled", skip_serializing_if = "Clone::clone")]
    github_release: bool,
    /// GitHub Release title. Defaults to the tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    /// Also move the major tag, such as `v4`, to the newest stable release.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    major_tag: bool,
    /// Whether releases become GitHub's "latest". Defaults to the only tagged package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    latest: Option<bool>,
    /// Package directories to publish to npm.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    npm: Vec<PathBuf>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Step {
    command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    args: Vec<String>,
}

fn default_changes() -> PathBuf {
    PathBuf::from(DEFAULT_CHANGES)
}

fn enabled() -> bool {
    true
}

fn is_default_changes(path: &Path) -> bool {
    path == Path::new(DEFAULT_CHANGES)
}

impl Step {
    fn run(&self, root: &Path) -> Result<()> {
        let shown = format!("{} {}", self.command, self.args.join(" "));
        eprintln!("Running {}", shown.trim());
        // `which` also finds Windows command shims such as pnpm.cmd.
        let program = which::which(&self.command)
            .with_context(|| format!("could not find `{}`", self.command))?;
        let status = Command::new(program)
            .args(&self.args)
            .current_dir(root)
            // Standard output is reserved for the command's own report.
            .stdout(std::io::stderr())
            .status()
            .with_context(|| format!("could not start `{}`", self.command))?;
        if !status.success() {
            anyhow::bail!("`{}` failed with {status}", shown.trim());
        }
        Ok(())
    }
}

impl ReleaseConfig {
    pub fn validate(&self) -> Result<()> {
        validate_path(&self.changes)?;
        if self.packages.is_empty() {
            anyhow::bail!("release.packages must name at least one package");
        }
        if let Some(repository) = &self.repository {
            validate_repository(repository)?;
        }
        let mut tags = BTreeMap::new();
        for (name, package) in &self.packages {
            package
                .validate()
                .with_context(|| format!("invalid release package `{name}`"))?;
            if let Some(tag) = &package.tag {
                if let Some(other) = tags.insert(tag, name) {
                    anyhow::bail!("release packages `{other}` and `{name}` both use tag `{tag}`");
                }
            }
        }
        let mut grouped = BTreeSet::new();
        for name in self.fixed.iter().chain(&self.linked).flatten() {
            if !self.packages.contains_key(name) {
                anyhow::bail!("release group names `{name}`, which is not in release.packages");
            }
            if !grouped.insert(name) {
                anyhow::bail!("release package `{name}` is in more than one group");
            }
        }
        for step in self.after_version.iter().chain(&self.before_publish) {
            if step.command.trim().is_empty() {
                anyhow::bail!("release steps need a command");
            }
        }
        Ok(())
    }

    fn group_of(&self, name: &str) -> Option<&[String]> {
        self.fixed
            .iter()
            .chain(&self.linked)
            .find(|group| group.iter().any(|member| member == name))
            .map(Vec::as_slice)
    }

    fn package(&self, name: &str) -> Result<&Package> {
        self.packages.get(name).with_context(|| {
            format!(
                "`{name}` is not in release.packages; use one of: {}",
                self.packages.keys().cloned().collect::<Vec<_>>().join(", ")
            )
        })
    }

    /// The named package, or the only one.
    fn select(&self, name: Option<&str>) -> Result<(&str, &Package)> {
        let name = match name {
            Some(name) => name,
            None if self.packages.len() == 1 => self.packages.keys().next().expect("one package"),
            None => anyhow::bail!(
                "choose a package with --package: {}",
                self.packages.keys().cloned().collect::<Vec<_>>().join(", ")
            ),
        };
        let package = self.package(name)?;
        let (name, _) = self.packages.get_key_value(name).expect("known package");
        Ok((name, package))
    }

    /// Only one package can own GitHub's "latest" marker by default.
    fn owns_latest(&self, package: &Package) -> bool {
        package.has_release()
            && package.latest.unwrap_or_else(|| {
                self.packages
                    .values()
                    .filter(|package| package.has_release())
                    .count()
                    == 1
            })
    }
}

impl Package {
    fn validate(&self) -> Result<()> {
        self.version.validate()?;
        for location in &self.sync {
            location.validate()?;
        }
        for path in self.changelog.iter().chain(&self.paths).chain(&self.npm) {
            validate_path(path)?;
        }
        if let Some(tag) = &self.tag {
            let characters = tag.replacen(VERSION_PLACEHOLDER, "", 1);
            if tag.matches(VERSION_PLACEHOLDER).count() != 1
                || !tag.ends_with(VERSION_PLACEHOLDER)
                || tag.starts_with('-')
                || characters.contains("..")
                || characters.chars().any(|character| {
                    character.is_whitespace()
                        || character.is_control()
                        || "~^:?*[]{}\\".contains(character)
                })
            {
                anyhow::bail!(
                    "tag `{tag}` must be a valid Git tag that ends with `{VERSION_PLACEHOLDER}`"
                );
            }
        } else if self.major_tag
            || self.title.is_some()
            || self.latest.is_some()
            || !self.github_release
        {
            anyhow::bail!("`title`, `major_tag`, `latest`, and `github_release` need a `tag`");
        }
        if self.has_release() && self.changelog.is_none() {
            anyhow::bail!("a GitHub Release needs a `changelog` for its notes");
        }
        if !self.github_release && self.latest == Some(true) {
            anyhow::bail!("`latest` needs a GitHub Release");
        }
        Ok(())
    }

    fn has_release(&self) -> bool {
        self.tag.is_some() && self.github_release
    }

    fn tag_for(&self, version: &str) -> Option<String> {
        self.tag
            .as_ref()
            .map(|tag| tag.replace(VERSION_PLACEHOLDER, version))
    }

    /// The version inside one of this package's tags.
    fn version_in(&self, tag: &str) -> Option<Version> {
        let prefix = self.tag.as_ref()?.strip_suffix(VERSION_PLACEHOLDER)?;
        Version::parse(tag.strip_prefix(prefix)?).ok()
    }

    /// How specifically this package owns a file, or `None` when it does not.
    fn owns(&self, file: &Path) -> Option<usize> {
        let default = self.version.file.parent().unwrap_or_else(|| Path::new(""));
        let paths = if self.paths.is_empty() {
            vec![default]
        } else {
            self.paths.iter().map(PathBuf::as_path).collect()
        };
        paths
            .into_iter()
            // `.` is the repository root, which every relative path is inside.
            .map(|path| path.strip_prefix(".").unwrap_or(path))
            .filter(|path| file.starts_with(path))
            .map(|path| path.components().count())
            .max()
    }

    fn version(&self, files: &mut Files) -> Result<String> {
        self.version.read(files.read(&self.version.file)?)
    }

    fn notes(&self, files: &mut Files, version: &str) -> Result<String> {
        let changelog = self
            .changelog
            .as_deref()
            .context("set this package's `changelog` in quality.yml to read release notes")?;
        match changelog::sections_for(files.read(changelog)?, version).as_slice() {
            [notes] if !notes.is_empty() => Ok(format!("{notes}\n")),
            sections => anyhow::bail!(
                "{} needs one non-empty `## {version}` section, but has {}",
                changelog.display(),
                if sections.len() == 1 {
                    "an empty one".to_owned()
                } else {
                    sections.len().to_string()
                }
            ),
        }
    }
}

fn validate_repository(repository: &str) -> Result<()> {
    let valid = repository.split('/').count() == 2
        && repository.split('/').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || "._-".contains(character))
        });
    if !valid {
        anyhow::bail!("`{repository}` is not a GitHub `owner/name` repository");
    }
    Ok(())
}

#[derive(Debug, Serialize)]
struct CheckReport {
    schema_version: u8,
    passed: bool,
    packages: Vec<CheckedPackage>,
    findings: Vec<Finding>,
}

#[derive(Debug, Serialize)]
struct CheckedPackage {
    name: String,
    version: String,
    tag: Option<String>,
    prerelease: bool,
}

#[derive(Debug, Serialize)]
struct Finding {
    rule: Rule,
    package: Option<String>,
    file: PathBuf,
    message: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Rule {
    InvalidVersion,
    VersionMismatch,
    MissingNotes,
    DuplicateNotes,
    EmptyNotes,
    PendingChange,
    TagMismatch,
}

/// Verifies that the checkout is ready to be released as it is.
fn check(
    root: &Path,
    config: &ReleaseConfig,
    requested_tag: Option<&str>,
    only: &[String],
) -> Result<CheckReport> {
    let mut files = Files::new(root);
    let mut findings = Vec::new();
    let mut packages = Vec::new();
    for name in only {
        config.package(name)?;
    }
    for (name, package) in &config.packages {
        if !only.is_empty() && !only.contains(name) {
            continue;
        }
        let mut report = |rule, file: &Path, message| {
            findings.push(Finding {
                rule,
                package: Some(name.clone()),
                file: file.to_owned(),
                message,
            });
        };
        let version = package.version(&mut files)?;
        let parsed = Version::parse(&version);
        if parsed.is_err() {
            report(
                Rule::InvalidVersion,
                &package.version.file,
                format!("`{version}` is not a semantic version"),
            );
        }
        for location in &package.sync {
            if let Some(found) = location.mismatch(files.read(&location.file)?, &version)? {
                report(
                    Rule::VersionMismatch,
                    &location.file,
                    format!(
                        "version is `{found}`, expected `{version}`; run `quality release sync`"
                    ),
                );
            }
        }
        // Only a GitHub Release publishes the notes, so only it needs them.
        if let (Some(changelog), true) = (&package.changelog, package.has_release()) {
            let sections =
                changelog::sections_for(files.read_optional(changelog)?.unwrap_or(""), &version);
            match sections.as_slice() {
                [] => report(
                    Rule::MissingNotes,
                    changelog,
                    format!("no `## {version}` section"),
                ),
                [""] => report(
                    Rule::EmptyNotes,
                    changelog,
                    format!("the `## {version}` section is empty"),
                ),
                [_] => {}
                repeated => report(
                    Rule::DuplicateNotes,
                    changelog,
                    format!("{} sections describe `{version}`", repeated.len()),
                ),
            }
        }
        packages.push(CheckedPackage {
            name: name.clone(),
            tag: package.tag_for(&version),
            prerelease: parsed.is_ok_and(|version| version.is_prerelease()),
            version,
        });
    }
    if let Some(requested) = requested_tag {
        let tags: Vec<&str> = packages
            .iter()
            .filter_map(|package| package.tag.as_deref())
            .collect();
        if !tags.contains(&requested) {
            findings.push(Finding {
                rule: Rule::TagMismatch,
                package: None,
                file: PathBuf::from("quality.yml"),
                message: format!(
                    "tag `{requested}` does not match {}",
                    if tags.is_empty() {
                        "any package, because none has a `tag`".to_owned()
                    } else {
                        format!("`{}`", tags.join("`, `"))
                    }
                ),
            });
        }
    }
    // A prerelease keeps its change files until the stable version consumes them.
    for change in fragments::read(root, &config.changes)? {
        let unreleased = packages.iter().any(|package| {
            !package.prerelease
                && change
                    .packages
                    .get(&package.name)
                    .is_some_and(|level| *level > Level::None)
        });
        if unreleased {
            findings.push(Finding {
                rule: Rule::PendingChange,
                package: None,
                file: change.file,
                message: "this change is not part of a version; run `quality release version`"
                    .to_owned(),
            });
        }
    }
    Ok(CheckReport {
        schema_version: REPORT_SCHEMA_VERSION,
        passed: findings.is_empty(),
        packages,
        findings,
    })
}

fn print_check(report: &CheckReport, format: CiOutputFormat) -> Result<()> {
    match format {
        CiOutputFormat::Json => println!("{}", serde_json::to_string_pretty(report)?),
        CiOutputFormat::Pretty => {
            for package in &report.packages {
                println!(
                    "{} {}{}",
                    package.name,
                    package.version,
                    package
                        .tag
                        .as_ref()
                        .map_or(String::new(), |tag| format!(" ({tag})"))
                );
            }
            if report.passed {
                println!("Ready to release.");
            } else {
                println!("Not ready to release:");
                for finding in &report.findings {
                    println!("  {}: {}", finding.file.display(), finding.message);
                }
            }
        }
    }
    Ok(())
}

/// Copies each package's version into its `sync` entries.
fn sync(root: &Path, config: &ReleaseConfig, check_only: bool) -> Result<bool> {
    let mut files = Files::new(root);
    for (name, package) in &config.packages {
        let version = package.version(&mut files)?;
        Version::parse(&version)
            .with_context(|| format!("package `{name}` in {}", package.version.file.display()))?;
        sync_package(&mut files, package, &version)?;
    }
    let changed = files.changed();
    if changed.is_empty() {
        println!("Every version file already agrees.");
        return Ok(true);
    }
    for path in &changed {
        println!(
            "{} {}",
            if check_only {
                "Out of date:"
            } else {
                "Updated"
            },
            path.display()
        );
    }
    if check_only {
        println!("Run `quality release sync` to update them.");
        return Ok(false);
    }
    files.save()?;
    Ok(true)
}

fn sync_package(files: &mut Files, package: &Package, version: &str) -> Result<()> {
    for location in &package.sync {
        let updated = location.replace(files.read(&location.file)?, version)?;
        files.write(&location.file, updated)?;
    }
    Ok(())
}

/// Reads the pending changes and what they release.
fn pending(
    root: &Path,
    config: &ReleaseConfig,
    files: &mut Files,
    prerelease: Option<&str>,
) -> Result<(Vec<Change>, plan::Packages, Vec<Release>)> {
    let changes = fragments::read(root, &config.changes)?;
    let packages = plan::read_packages(files, config)?;
    let releases = plan::releases(config, &packages, &changes, prerelease)?;
    Ok((changes, packages, releases))
}

#[derive(Serialize)]
struct StatusReport<'a> {
    schema_version: u8,
    changes: Vec<&'a Path>,
    releases: Vec<PlannedRelease<'a>>,
}

#[derive(Serialize)]
struct PlannedRelease<'a> {
    name: &'a str,
    bump: Level,
    current: String,
    next: String,
    tag: Option<String>,
    changes: Vec<&'a Path>,
}

fn print_status(
    config: &ReleaseConfig,
    changes: &[Change],
    releases: &[Release],
    format: CiOutputFormat,
) -> Result<()> {
    if matches!(format, CiOutputFormat::Json) {
        let report = StatusReport {
            schema_version: REPORT_SCHEMA_VERSION,
            changes: changes.iter().map(|change| change.file.as_path()).collect(),
            releases: releases
                .iter()
                .map(|release| PlannedRelease {
                    name: &release.name,
                    bump: release.level,
                    current: release.current.to_string(),
                    next: release.next.to_string(),
                    tag: config.packages[&release.name].tag_for(&release.next.to_string()),
                    changes: release
                        .changes
                        .iter()
                        .map(|index| changes[*index].file.as_path())
                        .collect(),
                })
                .collect(),
        };
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    if releases.is_empty() {
        println!("Nothing to release.");
    }
    for release in releases {
        println!(
            "{} {} -> {} ({})",
            release.name,
            release.current,
            release.next,
            if release.changes.is_empty() {
                "follows another package".to_owned()
            } else {
                format!(
                    "{} from {} change{}",
                    format!("{:?}", release.level).to_lowercase(),
                    release.changes.len(),
                    if release.changes.len() == 1 { "" } else { "s" }
                )
            }
        );
    }
    Ok(())
}

/// Packages that changed since a revision without any new change file.
fn missing_changes(root: &Path, config: &ReleaseConfig, base: &str) -> Result<Vec<String>> {
    let changes = crate::changes::discover(root, base)?;
    let is_change_file = |path: &Path| {
        path.parent() == Some(config.changes.as_path())
            && path.extension().is_some_and(|extension| extension == "md")
            && !path
                .file_stem()
                .is_some_and(|stem| stem.eq_ignore_ascii_case("readme"))
    };
    if changes
        .files
        .iter()
        .any(|path| is_change_file(path) && !changes.deleted.contains(path))
    {
        return Ok(Vec::new());
    }
    let mut touched = BTreeSet::new();
    for path in changes.selection_paths() {
        if path.starts_with(&config.changes) {
            continue;
        }
        // The most specific path owns the file.
        let owner = config
            .packages
            .iter()
            .filter_map(|(name, package)| Some((package.owns(path)?, name)))
            .max_by_key(|(depth, _)| *depth);
        if let Some((_, name)) = owner {
            touched.insert(name.clone());
        }
    }
    Ok(touched.into_iter().collect())
}

fn add(
    root: &Path,
    config: &ReleaseConfig,
    level: Option<Level>,
    packages: Vec<String>,
    message: Option<String>,
) -> Result<()> {
    let summary = message.unwrap_or_default().trim().to_owned();
    let mut named = BTreeMap::new();
    if let Some(level) = level {
        if summary.is_empty() {
            anyhow::bail!("describe the change with --message");
        }
        if packages.is_empty() {
            named.insert(config.select(None)?.0.to_owned(), level);
        }
        for name in packages {
            config.package(&name)?;
            named.insert(name, level);
        }
    }
    let file = fragments::file_name(root, &config.changes, &summary);
    crate::atomic::write(
        &root.join(&file),
        Change::render(&named, &summary)?.as_bytes(),
    )?;
    println!("Created {}", file.display().to_string().replace('\\', "/"));
    Ok(())
}

/// A link to the pull request or commit that introduced a change file.
fn change_link(root: &Path, repository: &str, file: &Path) -> Option<String> {
    let file = &file.to_str()?.replace('\\', "/");
    let output = crate::changes::git(
        root,
        &[
            "log",
            "--diff-filter=A",
            "-1",
            "--format=%H%x09%s",
            "--",
            file,
        ],
    )
    .ok()
    .filter(|output| output.status.success())?;
    let line = String::from_utf8(output.stdout).ok()?;
    let (commit, subject) = line.trim().split_once('\t')?;
    let pull_request = subject
        .strip_suffix(')')
        .and_then(|subject| subject.rsplit_once("(#"))
        .map(|(_, number)| number)
        .filter(|number| !number.is_empty() && number.chars().all(|digit| digit.is_ascii_digit()));
    Some(match pull_request {
        Some(number) => {
            format!("([#{number}](https://github.com/{repository}/pull/{number}))")
        }
        None => format!(
            "([{}](https://github.com/{repository}/commit/{commit}))",
            commit.get(..7)?
        ),
    })
}

/// One changelog entry per change, grouped by level, highest first.
fn render_notes(release: &Release, changes: &[Change], links: &[Option<String>]) -> String {
    let mut sections = Vec::new();
    for (level, title) in [
        (Level::Major, "Major Changes"),
        (Level::Minor, "Minor Changes"),
        (Level::Patch, "Patch Changes"),
    ] {
        let mut entries: Vec<String> = release
            .changes
            .iter()
            .filter(|index| changes[**index].packages.get(&release.name) == Some(&level))
            .map(|index| {
                let mut lines = changes[*index].summary.lines();
                let mut entry = format!("- {}", lines.next().unwrap_or_default());
                if let Some(link) = &links[*index] {
                    entry.push(' ');
                    entry.push_str(link);
                }
                for line in lines {
                    entry.push('\n');
                    if !line.trim().is_empty() {
                        entry.push_str("  ");
                        entry.push_str(line);
                    }
                }
                entry
            })
            .collect();
        if level == Level::Patch {
            entries.extend(
                release
                    .dependencies
                    .iter()
                    .map(|(name, version)| format!("- Updated dependency: {name}@{version}")),
            );
        }
        if !entries.is_empty() {
            sections.push(format!("### {title}\n\n{}", entries.join("\n\n")));
        }
    }
    if sections.is_empty() {
        return "- Released with its version group.".to_owned();
    }
    sections.join("\n\n")
}

/// Applies the pending changes and returns what was released.
fn version(
    root: &Path,
    config: &ReleaseConfig,
    prerelease: Option<&str>,
    dry_run: bool,
) -> Result<Vec<Release>> {
    if let Some(channel) = prerelease {
        Version::parse(&format!("0.0.0-{channel}.0"))
            .ok()
            .filter(|_| !channel.contains('.'))
            .with_context(|| format!("`{channel}` is not a prerelease name such as rc"))?;
    }
    let mut files = Files::new(root);
    let (changes, packages, releases) = pending(root, config, &mut files, prerelease)?;
    // A shallow clone attributes every file to its oldest commit.
    let repository = config.repository.as_deref().filter(|_| {
        crate::changes::git(root, &["rev-parse", "--is-shallow-repository"])
            .is_ok_and(|output| output.stdout.starts_with(b"false"))
    });
    let links: Vec<Option<String>> = changes
        .iter()
        .map(|change| change_link(root, repository?, &change.file))
        .collect();
    let next: BTreeMap<&str, &Version> = releases
        .iter()
        .map(|release| (release.name.as_str(), &release.next))
        .collect();
    for release in &releases {
        let package = &config.packages[&release.name];
        let version = release.next.to_string();
        let updated = package
            .version
            .replace(files.read(&package.version.file)?, &version)?;
        files.write(&package.version.file, updated)?;
        sync_package(&mut files, package, &version)?;
        if let Some(changelog) = &package.changelog {
            let current = files.read_optional(changelog)?.unwrap_or("").to_owned();
            if !changelog::sections_for(&current, &version).is_empty() {
                anyhow::bail!(
                    "{} already describes {version}; remove that section or the pending changes",
                    changelog.display()
                );
            }
            let notes = render_notes(release, &changes, &links);
            let updated = changelog::insert(&current, &release.name, &version, &notes);
            files.write(changelog, updated)?;
        }
    }
    // Written ranges follow every released package, including development ones.
    for (name, dependencies) in &packages.dependencies {
        let file = &config.packages[name].version.file;
        for dependency in dependencies {
            let range = next
                .get(dependency.package.as_str())
                .and_then(|version| dependency.rewrite(version));
            if let Some(range) = range {
                let key = dependency.key.replace('~', "~0").replace('/', "~1");
                let pointer = format!("/{}/{key}", dependency.field);
                let updated = replace_pointer(files.read(file)?, &pointer, &range)?;
                files.write(file, updated)?;
            }
        }
    }

    print_status(config, &changes, &releases, CiOutputFormat::Pretty)?;
    if dry_run {
        for path in files.changed() {
            println!("Would update {}", path.display());
        }
        return Ok(releases);
    }
    files.save()?;
    for path in files.changed() {
        println!("Updated {}", path.display());
    }
    if prerelease.is_none() {
        for change in &changes {
            std::fs::remove_file(root.join(&change.file))
                .with_context(|| format!("could not remove {}", change.file.display()))?;
        }
    }
    if !releases.is_empty() {
        for step in &config.after_version {
            step.run(root)?;
        }
    }
    Ok(releases)
}

fn notes(root: &Path, config: &ReleaseConfig, package: Option<&str>) -> Result<String> {
    let (_, package) = config.select(package)?;
    let mut files = Files::new(root);
    let version = package.version(&mut files)?;
    package.notes(&mut files, &version)
}

/// Returns whether the command succeeded; a failed check is not an error.
pub fn run(root: &Path, config: Option<&ReleaseConfig>, command: ReleaseCommand) -> Result<bool> {
    if let ReleaseCommand::Init { dry_run } = command {
        migrate::run(root, config.is_some(), dry_run)?;
        return Ok(true);
    }
    let config = config
        .context("no `release` section in quality.yml; run `quality release init` to add one")?;
    match command {
        ReleaseCommand::Init { .. } => unreachable!("init returns before the configuration"),
        ReleaseCommand::Add {
            level,
            empty: _,
            package,
            message,
        } => {
            add(root, config, level, package, message)?;
            Ok(true)
        }
        ReleaseCommand::Status { since, format } => {
            let mut files = Files::new(root);
            let (changes, _, releases) = pending(root, config, &mut files, None)?;
            print_status(config, &changes, &releases, format)?;
            let Some(base) = since else {
                return Ok(true);
            };
            let missing = missing_changes(root, config, &base)?;
            if !missing.is_empty() {
                eprintln!(
                    "No change file describes the work since {base} in: {}.\nRun `quality release add`, or `quality release add --empty` when nothing needs a release.",
                    missing.join(", ")
                );
            }
            Ok(missing.is_empty())
        }
        ReleaseCommand::Version {
            prerelease,
            dry_run,
        } => {
            version(root, config, prerelease.as_deref(), dry_run)?;
            Ok(true)
        }
        ReleaseCommand::Check {
            tag,
            package,
            format,
        } => {
            let report = check(root, config, tag.as_deref(), &package)?;
            print_check(&report, format)?;
            Ok(report.passed)
        }
        ReleaseCommand::Sync { check } => sync(root, config, check),
        ReleaseCommand::Notes { package, output } => {
            let notes = notes(root, config, package.as_deref())?;
            match output {
                Some(path) => crate::atomic::write(&root.join(path), notes.as_bytes())?,
                None => print!("{notes}"),
            }
            Ok(true)
        }
        ReleaseCommand::Workflow { install, force } => {
            migrate::workflow(root, config, install.as_deref(), force)?;
            Ok(true)
        }
        ReleaseCommand::Pr {
            base,
            branch,
            dry_run,
        } => {
            github::pull_request(root, config, &base, &branch, dry_run)?;
            Ok(true)
        }
        ReleaseCommand::Publish {
            package,
            assets,
            no_promote,
            dry_run,
            format,
        } => {
            github::publish(
                root,
                config,
                &github::PublishOptions {
                    only: package,
                    assets,
                    promote: !no_promote,
                    dry_run,
                    format,
                },
            )?;
            Ok(true)
        }
        ReleaseCommand::Promote { package } => {
            github::promote(root, config, &package)?;
            Ok(true)
        }
    }
}
