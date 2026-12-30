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
mod output;
mod plan;
mod prompt;
mod semver;
mod settings;
pub(crate) mod workspace;

use std::collections::{BTreeMap, BTreeSet};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::cli::{CiOutputFormat, ReleaseCommand, StatusFormat};
use files::Files;
use fragments::Change;
pub(crate) use location::replace_pointer;
use location::{VersionLocation, validate_path};
use plan::Release;
pub use semver::Level;
pub(crate) use semver::Version;
pub use settings::ReleaseSettings;
pub use workspace::{globs, manifests as workspace_manifests, package_manager};

/// The version of release reports whose contract did not change in Quality 5: `version`,
/// `sync`, `notes`, and `init`.
const REPORT_SCHEMA_VERSION: u8 = 1;
/// The version of release reports that Quality 5 changed to require `ok`: `check`, `status`,
/// and `publish`.
const OK_REPORT_SCHEMA_VERSION: u8 = 2;
const VERSION_PLACEHOLDER: &str = "{version}";
const DEFAULT_CHANGES: &str = ".changeset";

/// Everything `quality release` needs, with workspace packages and defaults applied.
#[derive(Clone, Debug)]
pub struct ReleaseConfig {
    changes: PathBuf,
    repository: Option<String>,
    packages: BTreeMap<String, Package>,
    /// Groups that always release together with one version.
    fixed: Vec<Vec<String>>,
    /// Groups whose released members share one version.
    linked: Vec<Vec<String>>,
    /// Workflows to start on the release pull request's branch.
    checks: Vec<String>,
    /// Commands that refresh generated files after versions change.
    after_version: Vec<Step>,
    /// Commands that run once, only when something is about to be published.
    before_publish: Vec<Step>,
}

/// One independently versioned unit.
#[derive(Clone, Debug, PartialEq)]
struct Package {
    /// The only source of the released version.
    version: VersionLocation,
    /// Other places that must carry the same version.
    sync: Vec<VersionLocation>,
    /// Files and directories the package owns. Defaults to the version file's directory.
    paths: Vec<PathBuf>,
    changelog: Option<PathBuf>,
    /// Git tag and GitHub Release. Without it the package only gets a version.
    tag: Option<String>,
    /// False creates only the tag, without a GitHub Release.
    github_release: bool,
    /// GitHub Release title. Defaults to the tag.
    title: Option<String>,
    /// Also move the major tag, such as `v4`, to the newest stable release.
    major_tag: bool,
    /// Whether releases become GitHub's "latest". Defaults to the only release.
    latest: Option<bool>,
    /// Package directories to publish to npm.
    npm: Vec<PathBuf>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub(crate) command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) args: Vec<String>,
}

impl Step {
    fn new(command: &str, args: &[&str]) -> Self {
        Self {
            command: command.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        }
    }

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
    fn validate(&self) -> Result<()> {
        for (name, package) in &self.packages {
            package
                .validate()
                .with_context(|| format!("invalid release package `{name}`"))?;
            for (other, shared) in self.sharing_tag(name) {
                if other == name {
                    continue;
                }
                let together = self.fixed.iter().any(|group| {
                    group.contains(name) && group.iter().any(|member| member == other)
                });
                if !together {
                    anyhow::bail!(
                        "release packages `{name}` and `{other}` both use tag `{}`; put them in one `fixed` group to release them together",
                        package.tag.as_deref().unwrap_or_default()
                    );
                }
                if package.changelog.is_some() && package.changelog == shared.changelog {
                    anyhow::bail!(
                        "release packages `{name}` and `{other}` share a tag, so each one needs its own `changelog`"
                    );
                }
                if (
                    &package.title,
                    package.github_release,
                    package.major_tag,
                    package.latest,
                ) != (
                    &shared.title,
                    shared.github_release,
                    shared.major_tag,
                    shared.latest,
                ) {
                    anyhow::bail!(
                        "release packages `{name}` and `{other}` share a tag, so they need the same `title`, `github_release`, `major_tag`, and `latest`"
                    );
                }
            }
        }
        let mut grouped = BTreeSet::new();
        for name in self.fixed.iter().chain(&self.linked).flatten() {
            if !self.packages.contains_key(name) {
                anyhow::bail!("release group names `{name}`, which is not a release package");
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

    /// The packages that one Git tag and GitHub Release announce, including this
    /// one, in name order. Empty without a tag.
    fn sharing_tag(&self, name: &str) -> Vec<(&str, &Package)> {
        let Some(tag) = self
            .packages
            .get(name)
            .and_then(|package| package.tag.as_ref())
        else {
            return Vec::new();
        };
        self.packages
            .iter()
            .filter(|(_, package)| package.tag.as_ref() == Some(tag))
            .map(|(name, package)| (name.as_str(), package))
            .collect()
    }

    /// A package that shares this one's tag but not its version. Their release would
    /// announce a version that one of them does not have.
    fn unaligned(&self, files: &mut Files, name: &str) -> Result<Option<(&str, String)>> {
        let version = self.package(name)?.version(files)?;
        for (other, package) in self.sharing_tag(name) {
            let found = package.version(files)?;
            if found != version {
                return Ok(Some((other, found)));
            }
        }
        Ok(None)
    }

    /// Whether this package comes first among those that share its tag.
    fn leads_tag(&self, name: &str) -> bool {
        self.sharing_tag(name)
            .first()
            .is_some_and(|(leader, _)| *leader == name)
    }

    /// Release notes for a tag: one section per announced package when several can
    /// share it.
    fn release_notes(&self, files: &mut Files, names: &[&str], version: &str) -> Result<String> {
        let mut sections = Vec::new();
        for name in names {
            let notes = self.package(name)?.notes(files, version)?;
            if self.sharing_tag(name).len() < 2 {
                return Ok(notes);
            }
            sections.push(format!("## {name}@{version}\n\n{notes}"));
        }
        Ok(sections.join("\n"))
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
                "`{name}` is not a release package; use one of: {}",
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

    /// Only one release can own GitHub's "latest" marker by default.
    fn owns_latest(&self, package: &Package) -> bool {
        package.has_release()
            && package.latest.unwrap_or_else(|| {
                let tags: BTreeSet<_> = self
                    .packages
                    .values()
                    .filter(|package| package.has_release())
                    .map(|package| &package.tag)
                    .collect();
                tags.len() == 1
            })
    }
}

impl Package {
    fn new(version: VersionLocation) -> Self {
        Self {
            version,
            sync: Vec::new(),
            paths: Vec::new(),
            changelog: None,
            tag: None,
            github_release: true,
            title: None,
            major_tag: false,
            latest: None,
            npm: Vec::new(),
        }
    }

    fn uses_cargo(&self) -> bool {
        std::iter::once(&self.version)
            .chain(&self.sync)
            .any(|location| location.file.ends_with("Cargo.toml"))
    }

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

/// The repository from the environment, the configuration, or the `origin` remote.
pub fn github_repository(root: &Path, configured: Option<&str>) -> Result<String> {
    let repository = std::env::var("GITHUB_REPOSITORY")
        .ok()
        .filter(|repository| !repository.is_empty())
        .or_else(|| configured.map(str::to_owned))
        .or_else(|| github::origin_repository(root))
        .context("set release.repository in quality.yml to the GitHub `owner/name`")?;
    validate_repository(&repository)?;
    Ok(repository)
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

/// Reports packages that share a tag at different versions. `publish` decides by
/// itself which of them can go out, so only `quality release check` asks for this.
fn check_alignment(
    root: &Path,
    config: &ReleaseConfig,
    only: &[String],
    report: &mut CheckReport,
) -> Result<()> {
    let mut files = Files::new(root);
    for (name, package) in &config.packages {
        if !only.is_empty() && !only.contains(name) {
            continue;
        }
        let Some((other, found)) = config.unaligned(&mut files, name)? else {
            continue;
        };
        let version = package.version(&mut files)?;
        report.findings.push(Finding {
            rule: Rule::VersionMismatch,
            package: Some(name.clone()),
            file: package.version.file.clone(),
            message: format!(
                "`{name}` is {version} but shares its tag with `{other}` {found}; the next `quality release version` that releases one of them aligns both"
            ),
        });
        report.passed = false;
    }
    Ok(())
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
        schema_version: OK_REPORT_SCHEMA_VERSION,
        passed: findings.is_empty(),
        packages,
        findings,
    })
}

fn print_check(report: &CheckReport, format: CiOutputFormat) -> Result<()> {
    match format {
        // `ok` repeats `passed`, which stays for existing readers.
        CiOutputFormat::Json => println!(
            "{}",
            serde_json::to_string_pretty(&crate::output::Outcome::new(report.passed, report))?
        ),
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
fn sync(
    root: &Path,
    config: &ReleaseConfig,
    check_only: bool,
    format: CiOutputFormat,
) -> Result<bool> {
    let mut files = Files::new(root);
    for (name, package) in &config.packages {
        let version = package.version(&mut files)?;
        Version::parse(&version)
            .with_context(|| format!("package `{name}` in {}", package.version.file.display()))?;
        sync_package(&mut files, package, &version)?;
    }
    if matches!(format, CiOutputFormat::Json) {
        let changed: Vec<String> = files.changed().into_iter().map(output::portable).collect();
        let ok = !check_only || changed.is_empty();
        let updated = !check_only && !changed.is_empty();
        if updated {
            files.save()?;
        }
        output::print(&output::SyncReport {
            schema_version: REPORT_SCHEMA_VERSION,
            ok,
            check: check_only,
            files: changed,
            updated,
        })?;
        return Ok(ok);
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
    /// False when work since `--since` has no change file; the command then exits with status 1.
    ok: bool,
    changes: Vec<&'a Path>,
    releases: Vec<PlannedRelease<'a>>,
    /// Versions that the work since `--since` already prepared.
    prepared: &'a [Prepared],
    /// Packages that changed since `--since` without a change file.
    missing: &'a [String],
}

/// A version that differs from the one at the base revision.
#[derive(Debug, Serialize)]
struct Prepared {
    name: String,
    current: String,
    next: String,
    tag: Option<String>,
}

/// What the work since a base revision means for releases.
#[derive(Debug, Default)]
struct Since {
    prepared: Vec<Prepared>,
    missing: Vec<String>,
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
    since: &Since,
    format: StatusFormat,
) -> Result<()> {
    match format {
        StatusFormat::Pretty => {}
        StatusFormat::Markdown => {
            print!("{}", render_preview(config, releases, since));
            return Ok(());
        }
        StatusFormat::Json => {
            let report = StatusReport {
                schema_version: OK_REPORT_SCHEMA_VERSION,
                ok: since.missing.is_empty(),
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
                prepared: &since.prepared,
                missing: &since.missing,
            };
            println!("{}", serde_json::to_string_pretty(&report)?);
            return Ok(());
        }
    }
    for prepared in &since.prepared {
        println!(
            "{} {} -> {} (prepared)",
            prepared.name, prepared.current, prepared.next
        );
    }
    if !since.prepared.is_empty() && releases.is_empty() {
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

/// A pull request summary: what merging releases, or what the next release holds.
fn render_preview(config: &ReleaseConfig, releases: &[Release], since: &Since) -> String {
    let row = |name: &str, current: &str, next: &str, reason: &str| {
        let package = &config.packages[name];
        let mut targets = Vec::new();
        if !package.npm.is_empty() {
            targets.push("npm".to_owned());
        }
        if let Some(tag) = package.tag_for(next) {
            targets.push(format!("`{tag}`"));
        }
        format!(
            "| `{name}` | {current} → **{next}** | {reason} | {} |\n",
            targets.join(", ")
        )
    };
    let mut text = "### Release preview\n\n".to_owned();
    let header = "| Package | Version | Change | Publishes |\n| --- | --- | --- | --- |\n";
    if !since.prepared.is_empty() {
        text.push_str("Merging this pull request publishes:\n\n");
        text.push_str(header);
        for prepared in &since.prepared {
            text.push_str(&row(
                &prepared.name,
                &prepared.current,
                &prepared.next,
                "prepared",
            ));
        }
        text.push('\n');
    }
    if !releases.is_empty() {
        text.push_str("After this merges, the next release contains:\n\n");
        text.push_str(header);
        for release in releases {
            let reason = if release.changes.is_empty() {
                "follows another package".to_owned()
            } else {
                format!("{:?}", release.level).to_lowercase()
            };
            text.push_str(&row(
                &release.name,
                &release.current.to_string(),
                &release.next.to_string(),
                &reason,
            ));
        }
        text.push('\n');
    }
    if !since.missing.is_empty() {
        let names: Vec<String> = since
            .missing
            .iter()
            .map(|name| format!("`{name}`"))
            .collect();
        text.push_str(&format!(
            "**Missing change file.** This changes {}. Run `quality release add`, or `quality release add --empty` when nothing needs a release.\n",
            names.join(", ")
        ));
    } else if since.prepared.is_empty() && releases.is_empty() {
        text.push_str("Nothing to release.\n");
    }
    text
}

/// Finds prepared versions, and packages that changed without any new change file.
fn since(root: &Path, config: &ReleaseConfig, base: &str) -> Result<Since> {
    let changes = crate::changes::discover(root, base)?;
    let prepared = prepared_versions(root, config, &changes.resolved_base)?;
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
        return Ok(Since {
            prepared,
            missing: Vec::new(),
        });
    }
    // Preparing a release consumes the change files that described the work.
    let missing = if prepared.is_empty() {
        touched_packages(config, &changes).into_iter().collect()
    } else {
        Vec::new()
    };
    Ok(Since { prepared, missing })
}

/// Packages whose version differs from the one where this work started.
fn prepared_versions(root: &Path, config: &ReleaseConfig, base: &str) -> Result<Vec<Prepared>> {
    let output = crate::git::output(root, &["merge-base", base, "HEAD"])?;
    let start = if output.status.success() {
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    } else {
        base.to_owned()
    };
    let mut files = Files::new(root);
    let mut prepared = Vec::new();
    for (name, package) in &config.packages {
        let file = package.version.file.to_string_lossy().replace('\\', "/");
        let file = file.trim_start_matches("./");
        let output = crate::git::output(root, &["show", &format!("{start}:./{file}")])?;
        // A package that is new here has no earlier version.
        if !output.status.success() {
            continue;
        }
        let Ok(current) = package
            .version
            .read(&String::from_utf8_lossy(&output.stdout))
        else {
            continue;
        };
        let next = package.version(&mut files)?;
        if current != next {
            prepared.push(Prepared {
                name: name.clone(),
                tag: package.tag_for(&next),
                current,
                next,
            });
        }
    }
    Ok(prepared)
}

/// Packages that own a changed file other than a change file.
fn touched_packages(
    config: &ReleaseConfig,
    changes: &crate::changes::ChangeSet,
) -> BTreeSet<String> {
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
    touched
}

/// Packages changed on this branch, as a suggestion. Without a base there is none.
fn changed_here(root: &Path, config: &ReleaseConfig) -> BTreeSet<String> {
    ["origin/HEAD", "origin/main", "main"]
        .iter()
        .find(|base| {
            let commit = format!("{base}^{{commit}}");
            crate::git::output(root, &["rev-parse", "--verify", "--quiet", &commit])
                .is_ok_and(|output| output.status.success())
        })
        .and_then(|base| crate::changes::discover(root, base).ok())
        .map(|changes| touched_packages(config, &changes))
        .unwrap_or_default()
}

fn add(
    root: &Path,
    config: &ReleaseConfig,
    level: Option<Level>,
    empty: bool,
    packages: Vec<String>,
    message: Option<String>,
) -> Result<()> {
    for name in &packages {
        config.package(name)?;
    }
    let mut answers = prompt::Answers {
        level,
        packages,
        message: message.unwrap_or_default().trim().to_owned(),
    };
    let complete =
        answers.level.is_some() && !answers.packages.is_empty() && !answers.message.is_empty();
    if !empty && !complete {
        let names: Vec<&str> = config.packages.keys().map(String::as_str).collect();
        let changed = changed_here(root, config);
        if std::io::stdin().is_terminal() && std::io::stderr().is_terminal() {
            answers = prompt::Prompt {
                input: std::io::stdin().lock(),
                output: std::io::stderr(),
            }
            .complete(answers, &names, &changed)?;
        } else {
            if answers.level.is_none() {
                anyhow::bail!("choose patch, minor, or major, or use --empty");
            }
            if answers.message.is_empty() {
                anyhow::bail!("describe the change with --message");
            }
            if answers.packages.is_empty() {
                answers.packages = match names.as_slice() {
                    [only] => vec![(*only).to_owned()],
                    _ => changed.into_iter().collect(),
                };
            }
            if answers.packages.is_empty() {
                anyhow::bail!("choose a package with --package: {}", names.join(", "));
            }
        }
    }
    let mut named = BTreeMap::new();
    if let Some(level) = answers.level.filter(|level| *level > Level::None) {
        named.extend(answers.packages.into_iter().map(|name| (name, level)));
    }
    let file = fragments::file_name(root, &config.changes, &answers.message);
    crate::atomic::write(
        &root.join(&file),
        Change::render(&named, &answers.message)?.as_bytes(),
    )?;
    let file = file.display().to_string().replace('\\', "/");
    if named.is_empty() {
        println!("Created {file}");
    } else {
        let names: Vec<String> = named.into_keys().collect();
        println!("Created {file} for {}", names.join(", "));
    }
    Ok(())
}

/// A link to the pull request or commit that introduced a change file.
fn change_link(root: &Path, repository: &str, file: &Path) -> Option<String> {
    let file = &file.to_str()?.replace('\\', "/");
    let output = crate::git::output(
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
        None if only_local(root, commit) => return None,
        None => format!(
            "([{}](https://github.com/{repository}/commit/{commit}))",
            commit.get(..7)?
        ),
    })
}

/// Whether the repository tracks remote branches and none of them has `commit`.
/// A squash merge discards such a commit, so a link to it would break.
fn only_local(root: &Path, commit: &str) -> bool {
    let branches = |arguments: &[&str]| {
        crate::git::output(root, arguments)
            .ok()
            .filter(|output| output.status.success())
            .is_some_and(|output| !output.stdout.trim_ascii().is_empty())
    };
    branches(&["branch", "--remotes", "--format=%(refname)"])
        && !branches(&[
            "branch",
            "--remotes",
            "--format=%(refname)",
            "--contains",
            commit,
        ])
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
                let mut lines: Vec<String> =
                    changes[*index].summary.lines().map(str::to_owned).collect();
                if lines.is_empty() {
                    lines.push(String::new());
                }
                // The link closes the first paragraph, which a wrapped summary spreads
                // over several lines.
                let paragraph_end = lines
                    .iter()
                    .position(|line| line.trim().is_empty())
                    .unwrap_or(lines.len())
                    .max(1);
                if let Some(link) = &links[*index] {
                    let line = &mut lines[paragraph_end - 1];
                    line.push(' ');
                    line.push_str(link);
                }
                let mut entry = format!("- {}", lines[0]);
                for line in &lines[1..] {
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

/// What `quality release version` did, or would do in a dry run.
struct Versioned {
    changes: Vec<Change>,
    releases: Vec<Release>,
    /// Files that were updated, or would be.
    files: Vec<PathBuf>,
    /// Change files that were removed, or would be.
    removed: Vec<PathBuf>,
}

/// Applies the pending changes, prints the result, and returns what was released.
fn version(
    root: &Path,
    config: &ReleaseConfig,
    prerelease: Option<&str>,
    dry_run: bool,
) -> Result<Vec<Release>> {
    apply_version(root, config, prerelease, dry_run, true).map(|versioned| versioned.releases)
}

/// Applies the pending changes. `pretty` prints the progress for a person; without it,
/// nothing but the steps' own output, which goes to standard error, is printed.
fn apply_version(
    root: &Path,
    config: &ReleaseConfig,
    prerelease: Option<&str>,
    dry_run: bool,
    pretty: bool,
) -> Result<Versioned> {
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
        crate::git::output(root, &["rev-parse", "--is-shallow-repository"])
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

    if pretty {
        print_status(
            config,
            &changes,
            &releases,
            &Since::default(),
            StatusFormat::Pretty,
        )?;
    }
    let changed: Vec<PathBuf> = files.changed().into_iter().map(Path::to_path_buf).collect();
    // A prerelease keeps its change files for the stable version.
    let removed: Vec<PathBuf> = if prerelease.is_none() {
        changes.iter().map(|change| change.file.clone()).collect()
    } else {
        Vec::new()
    };
    if dry_run {
        if pretty {
            for path in &changed {
                println!("Would update {}", path.display());
            }
        }
        return Ok(Versioned {
            changes,
            releases,
            files: changed,
            removed,
        });
    }
    files.save()?;
    if pretty {
        for path in &changed {
            println!("Updated {}", path.display());
        }
    }
    for file in &removed {
        std::fs::remove_file(root.join(file))
            .with_context(|| format!("could not remove {}", file.display()))?;
    }
    if !releases.is_empty() {
        for step in &config.after_version {
            step.run(root)?;
        }
    }
    Ok(Versioned {
        changes,
        releases,
        files: changed,
        removed,
    })
}

/// The release notes of the current version, and what they describe.
struct Notes {
    /// The packages that the notes describe, in name order.
    packages: Vec<String>,
    version: String,
    text: String,
}

fn notes(root: &Path, config: &ReleaseConfig, package: Option<&str>) -> Result<Notes> {
    let mut files = Files::new(root);
    if package.is_none() {
        // One tag for every package is one release, with one text.
        let (name, first) = config.packages.iter().next().expect("one package");
        if config.sharing_tag(name).len() == config.packages.len() {
            let version = first.version(&mut files)?;
            let names: Vec<&str> = config
                .sharing_tag(name)
                .into_iter()
                .map(|(name, _)| name)
                .collect();
            let text = config.release_notes(&mut files, &names, &version)?;
            return Ok(Notes {
                packages: names.into_iter().map(str::to_owned).collect(),
                version,
                text,
            });
        }
    }
    let (name, package) = config.select(package)?;
    let version = package.version(&mut files)?;
    let text = package.notes(&mut files, &version)?;
    Ok(Notes {
        packages: vec![name.to_owned()],
        version,
        text,
    })
}

/// Returns whether the command succeeded; a failed check is not an error.
pub fn run(
    root: &Path,
    settings: Option<&ReleaseSettings>,
    command: ReleaseCommand,
) -> Result<bool> {
    if let ReleaseCommand::Validate(args) = command {
        return crate::impact::validation::run(root, args);
    }
    if let ReleaseCommand::Doctor(args) = command {
        return crate::readiness_cli::report(root, args, true);
    }
    if let ReleaseCommand::Init { dry_run, format } = command {
        migrate::run(root, settings.is_some(), dry_run, format)?;
        return Ok(true);
    }
    let config = &settings
        .context("no `release` section in quality.yml; run `quality release init` to add one")?
        .resolve(root)?;
    match command {
        ReleaseCommand::Validate(_) | ReleaseCommand::Doctor(_) | ReleaseCommand::Init { .. } => {
            unreachable!("these commands do not need release settings")
        }
        ReleaseCommand::Add {
            level,
            empty,
            package,
            message,
        } => {
            add(root, config, level, empty, package, message)?;
            Ok(true)
        }
        ReleaseCommand::Status {
            since: base,
            format,
        } => {
            let mut files = Files::new(root);
            let (changes, _, releases) = pending(root, config, &mut files, None)?;
            let since = match base.as_deref() {
                Some(base) => since(root, config, base)?,
                None => Since::default(),
            };
            print_status(config, &changes, &releases, &since, format)?;
            if let (Some(base), false) = (base, since.missing.is_empty()) {
                eprintln!(
                    "No change file describes the work since {base} in: {}.\nRun `quality release add`, or `quality release add --empty` when nothing needs a release.",
                    since.missing.join(", ")
                );
            }
            Ok(since.missing.is_empty())
        }
        ReleaseCommand::Version {
            prerelease,
            dry_run,
            format,
        } => {
            let pretty = matches!(format, CiOutputFormat::Pretty);
            let versioned = apply_version(root, config, prerelease.as_deref(), dry_run, pretty)?;
            if !pretty {
                output::print(&output::VersionReport {
                    schema_version: REPORT_SCHEMA_VERSION,
                    ok: true,
                    dry_run,
                    prerelease: prerelease.as_deref(),
                    releases: output::planned(config, &versioned.changes, &versioned.releases),
                    files: versioned
                        .files
                        .iter()
                        .map(|path| output::portable(path))
                        .collect(),
                    removed_changes: versioned
                        .removed
                        .iter()
                        .map(|path| output::portable(path))
                        .collect(),
                })?;
            }
            Ok(true)
        }
        ReleaseCommand::Check {
            tag,
            package,
            format,
        } => {
            let mut report = check(root, config, tag.as_deref(), &package)?;
            check_alignment(root, config, &package, &mut report)?;
            print_check(&report, format)?;
            Ok(report.passed)
        }
        ReleaseCommand::Sync { check, format } => sync(root, config, check, format),
        ReleaseCommand::Notes {
            package,
            output: path,
            format,
        } => {
            let notes = notes(root, config, package.as_deref())?;
            if let Some(path) = &path {
                crate::atomic::write(&root.join(path), notes.text.as_bytes())?;
            }
            match format {
                CiOutputFormat::Json => output::print(&output::NotesReport {
                    schema_version: REPORT_SCHEMA_VERSION,
                    ok: true,
                    packages: &notes.packages,
                    version: &notes.version,
                    notes: &notes.text,
                    output: path.as_deref().map(output::portable),
                })?,
                CiOutputFormat::Pretty if path.is_none() => print!("{}", notes.text),
                CiOutputFormat::Pretty => {}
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
