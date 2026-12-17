//! The `release` section as written in quality.yml, and what it means for a repository.
//!
//! `workspace` finds packages and gives them defaults, so the file only holds
//! what differs. Every command works on the resolved [`ReleaseConfig`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::de::value::MapAccessDeserializer;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use super::location::validate_path;
use super::workspace::{self, Member};
use super::{DEFAULT_CHANGES, Package, ReleaseConfig, Step, VersionLocation, validate_repository};

const DEFAULT_TAG: &str = "{name}@{version}";

/// The `release` section of quality.yml.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReleaseSettings {
    /// Directory that holds pending change files. Defaults to `.changeset`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes: Option<PathBuf>,
    /// GitHub `owner/name`. Adds links to changelog entries and selects the
    /// repository to publish to when the environment does not name one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// Finds the packages of the npm or pnpm workspace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<Workspace>,
    /// Packages to add, or what differs for the ones that `workspace` finds.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub packages: BTreeMap<String, PackageSettings>,
    /// Groups that always release together with one version.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fixed: Vec<Vec<String>>,
    /// Groups whose released members share one version.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub linked: Vec<Vec<String>>,
    /// Workflows to start on the release pull request's branch.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<String>,
    /// Commands that refresh generated files after versions change.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_version: Option<Vec<Step>>,
    /// Commands that run once, only when something is about to be published.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before_publish: Option<Vec<Step>>,
}

/// `true`, `false`, or settings for the packages it finds.
#[derive(Clone, Debug)]
pub struct Workspace(pub Option<WorkspaceSettings>);

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkspaceSettings {
    /// Names or globs of packages to leave alone.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ignore: Vec<String>,
    /// Also version private packages.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
    /// Set to false to write no changelogs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changelog: Option<bool>,
    /// Tag for every package, or false. Defaults to `{name}@{version}` for public ones.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<TextOrOff>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_release: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub major_tag: Option<bool>,
}

/// What a package sets for itself. Anything absent keeps its default.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PackageSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<VersionLocation>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sync: Vec<VersionLocation>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changelog: Option<TextOrOff>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<TextOrOff>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_release: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub major_tag: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub npm: Option<Vec<PathBuf>>,
}

/// Text, or `false` to turn a default off.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(untagged, expecting = "expected text, or false to turn it off")]
pub enum TextOrOff {
    Off(Off),
    Text(String),
}

/// Only the value `false`.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(try_from = "bool", into = "bool")]
pub struct Off;

impl TryFrom<bool> for Off {
    type Error = &'static str;

    fn try_from(on: bool) -> Result<Self, Self::Error> {
        if on {
            Err("use text or false")
        } else {
            Ok(Self)
        }
    }
}

impl From<Off> for bool {
    fn from(_: Off) -> Self {
        false
    }
}

impl TextOrOff {
    fn from_option(text: Option<&str>) -> Self {
        text.map_or(Self::Off(Off), |text| Self::Text(text.to_owned()))
    }

    fn text(&self) -> Option<&str> {
        match self {
            Self::Off(_) => None,
            Self::Text(text) => Some(text),
        }
    }
}

impl<'de> Deserialize<'de> for Workspace {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl<'de> de::Visitor<'de> for Visitor {
            type Value = Workspace;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("true, false, or workspace settings")
            }

            fn visit_bool<E: de::Error>(self, on: bool) -> Result<Workspace, E> {
                Ok(Workspace(on.then(WorkspaceSettings::default)))
            }

            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Workspace, A::Error> {
                WorkspaceSettings::deserialize(MapAccessDeserializer::new(map))
                    .map(|settings| Workspace(Some(settings)))
            }
        }

        deserializer.deserialize_any(Visitor)
    }
}

impl Serialize for Workspace {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.0 {
            None => serializer.serialize_bool(false),
            Some(settings) if *settings == WorkspaceSettings::default() => {
                serializer.serialize_bool(true)
            }
            Some(settings) => settings.serialize(serializer),
        }
    }
}

impl WorkspaceSettings {
    fn includes(&self, member: &Member) -> Result<bool> {
        let ignored = workspace::globs(&self.ignore)?;
        Ok((member.public || self.private)
            && !ignored.iter().any(|glob| glob.is_match(&member.name)))
    }

    /// The defaults for one package that the workspace holds.
    pub(super) fn package(&self, member: &Member) -> Package {
        let expand = |text: &str| {
            let directory = member.directory.file_name().map_or_else(
                || member.name.rsplit('/').next().unwrap_or_default().into(),
                |name| name.to_string_lossy(),
            );
            text.replace("{name}", &member.name)
                .replace("{directory}", &directory)
        };
        let tag = match &self.tag {
            Some(tag) => tag.text().map(expand),
            None => member.public.then(|| expand(DEFAULT_TAG)),
        };
        Package {
            version: VersionLocation::json(member.file("package.json")),
            sync: Vec::new(),
            paths: Vec::new(),
            changelog: self
                .changelog
                .unwrap_or(true)
                .then(|| member.file("CHANGELOG.md")),
            github_release: tag.is_none() || self.github_release.unwrap_or(true),
            title: self.title.as_deref().filter(|_| tag.is_some()).map(expand),
            major_tag: tag.is_some() && self.major_tag.unwrap_or(false),
            latest: None,
            npm: if member.public {
                vec![member.npm_directory()]
            } else {
                Vec::new()
            },
            tag,
        }
    }
}

impl PackageSettings {
    /// Applies these settings to a package that the workspace found, if any.
    fn apply(&self, name: &str, found: Option<Package>) -> Result<Package> {
        let mut package = match (found, &self.version) {
            (Some(package), _) => package,
            (None, Some(version)) => Package::new(version.clone()),
            (None, None) => anyhow::bail!(
                "release package `{name}` needs a `version`, because it is not a workspace package"
            ),
        };
        if let Some(version) = &self.version {
            package.version = version.clone();
        }
        if !self.sync.is_empty() {
            package.sync.clone_from(&self.sync);
        }
        if !self.paths.is_empty() {
            package.paths.clone_from(&self.paths);
        }
        if let Some(changelog) = &self.changelog {
            package.changelog = changelog.text().map(PathBuf::from);
        }
        if let Some(tag) = &self.tag {
            package.tag = tag.text().map(str::to_owned);
            if package.tag.is_none() {
                package.title = None;
                package.major_tag = false;
                package.github_release = true;
            }
        }
        if let Some(github_release) = self.github_release {
            package.github_release = github_release;
        }
        if self.title.is_some() {
            package.title.clone_from(&self.title);
        }
        if let Some(major_tag) = self.major_tag {
            package.major_tag = major_tag;
        }
        if self.latest.is_some() {
            package.latest = self.latest;
        }
        if let Some(npm) = &self.npm {
            package.npm.clone_from(npm);
        }
        Ok(package)
    }

    /// What `quality release init` must write for `package` to differ from `found`.
    pub(super) fn difference(found: Option<&Package>, package: &Package) -> Option<Self> {
        let default = Package::new(package.version.clone());
        let base = found.unwrap_or(&default);
        if found == Some(package) {
            return None;
        }
        let changelog = package
            .changelog
            .as_ref()
            .map(|path| path.to_string_lossy());
        Some(Self {
            version: (found.is_none() || base.version != package.version)
                .then(|| package.version.clone()),
            sync: package.sync.clone(),
            paths: package.paths.clone(),
            changelog: (base.changelog != package.changelog)
                .then(|| TextOrOff::from_option(changelog.as_deref())),
            tag: (base.tag != package.tag).then(|| TextOrOff::from_option(package.tag.as_deref())),
            github_release: (base.github_release != package.github_release)
                .then_some(package.github_release),
            title: package
                .title
                .clone()
                .filter(|_| base.title != package.title),
            major_tag: (base.major_tag != package.major_tag).then_some(package.major_tag),
            latest: package.latest,
            npm: (base.npm != package.npm).then(|| package.npm.clone()),
        })
    }
}

impl ReleaseSettings {
    fn workspace(&self) -> Option<&WorkspaceSettings> {
        self.workspace.as_ref()?.0.as_ref()
    }

    /// Everything that can be verified without reading the repository.
    pub fn validate(&self) -> Result<()> {
        if let Some(changes) = &self.changes {
            validate_path(changes)?;
        }
        if let Some(repository) = &self.repository {
            validate_repository(repository)?;
        }
        for workflow in &self.checks {
            let valid = [".yml", ".yaml"].iter().any(|end| workflow.ends_with(end))
                && !workflow.starts_with(['.', '-'])
                && workflow.chars().all(|character| {
                    character.is_ascii_alphanumeric() || "._-".contains(character)
                });
            if !valid {
                anyhow::bail!(
                    "release.checks needs workflow file names such as ci.yml, not `{workflow}`"
                );
            }
        }
        match self.workspace() {
            Some(workspace) => workspace::globs(&workspace.ignore).map(|_| ()),
            None => self.resolve_members(Path::new(""), &[]).map(|_| ()),
        }
    }

    /// Reads the workspace and applies every default.
    pub fn resolve(&self, root: &Path) -> Result<ReleaseConfig> {
        let members = if self.workspace().is_some() {
            workspace::discover(root)?.members
        } else {
            Vec::new()
        };
        self.resolve_members(root, &members)
    }

    pub fn resolve_members(&self, root: &Path, members: &[Member]) -> Result<ReleaseConfig> {
        let mut packages = BTreeMap::new();
        if let Some(workspace) = self.workspace() {
            for member in members {
                if self.packages.contains_key(&member.name) || workspace.includes(member)? {
                    packages.insert(member.name.clone(), workspace.package(member));
                }
            }
        }
        for (name, settings) in &self.packages {
            let found = packages.remove(name);
            packages.insert(name.clone(), settings.apply(name, found)?);
        }
        if packages.is_empty() {
            anyhow::bail!(if self.workspace().is_some() {
                "release.workspace found no versioned package to release"
            } else {
                "release needs `workspace: true`, or at least one package in `packages`"
            });
        }
        // The workspace also implies the commands that keep it consistent.
        let implied = self.workspace().is_some();
        let cargo = packages.values().any(Package::uses_cargo);
        let npm = packages.values().any(|package| !package.npm.is_empty());
        let config = ReleaseConfig {
            // Git reports paths without a leading `./`, and the two are compared.
            changes: match self.changes.as_deref() {
                Some(changes) => changes.strip_prefix(".").unwrap_or(changes).to_owned(),
                None => PathBuf::from(DEFAULT_CHANGES),
            },
            repository: self.repository.clone(),
            fixed: expand_groups(&self.fixed, &packages)?,
            linked: expand_groups(&self.linked, &packages)?,
            checks: self.checks.clone(),
            after_version: self.after_version.clone().unwrap_or_else(|| {
                if implied {
                    workspace::lockfile_steps(root, cargo)
                } else {
                    Vec::new()
                }
            }),
            before_publish: self.before_publish.clone().unwrap_or_else(|| {
                (implied && npm)
                    .then(|| workspace::build_step(root))
                    .flatten()
                    .into_iter()
                    .collect()
            }),
            packages,
        };
        config.validate()?;
        Ok(config)
    }
}

/// Replaces globs such as `@scope/*` with the packages they match.
fn expand_groups(
    groups: &[Vec<String>],
    packages: &BTreeMap<String, Package>,
) -> Result<Vec<Vec<String>>> {
    groups
        .iter()
        .map(|group| {
            let mut members = BTreeSet::new();
            for pattern in group {
                let globs = workspace::globs(std::slice::from_ref(pattern))?;
                let matched: Vec<&String> = packages
                    .keys()
                    .filter(|name| globs.iter().any(|glob| glob.is_match(name)))
                    .collect();
                if matched.is_empty() {
                    anyhow::bail!(
                        "release group names `{pattern}`, which is not a release package"
                    );
                }
                members.extend(matched.into_iter().cloned());
            }
            Ok(members.into_iter().collect())
        })
        .collect()
}
