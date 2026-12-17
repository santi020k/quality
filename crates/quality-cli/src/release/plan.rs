//! Turning pending change files into the next version of each package.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use serde::Deserialize;

use super::ReleaseConfig;
use super::files::Files;
use super::fragments::Change;
use super::semver::{Level, Version};

/// Dependency fields of package.json, and whether a consumer installs them.
const DEPENDENCY_FIELDS: [(&str, bool); 4] = [
    ("dependencies", true),
    ("optionalDependencies", true),
    ("peerDependencies", true),
    ("devDependencies", false),
];

#[derive(Debug)]
pub struct Release {
    pub name: String,
    pub level: Level,
    pub current: Version,
    pub next: Version,
    /// Indexes into the pending changes that name this package.
    pub changes: Vec<usize>,
    /// Released packages that this one installs.
    pub dependencies: Vec<(String, Version)>,
}

/// One package.json entry that points at another package in the configuration.
#[derive(Debug)]
pub struct Dependency {
    pub field: &'static str,
    pub installed: bool,
    /// Name in the configuration.
    pub package: String,
    /// Name in package.json.
    pub key: String,
    range: Range,
    /// Whether the range uses the `workspace:` protocol.
    local: bool,
}

impl Dependency {
    /// The range text for a new version, when the manifest spells one out.
    pub fn rewrite(&self, next: &Version) -> Option<String> {
        let range = self.range.rewrite(next)?;
        Some(if self.local {
            format!("workspace:{range}")
        } else {
            range
        })
    }
}

#[derive(Debug, Eq, PartialEq)]
enum Range {
    /// `workspace:*` or an exact version: publishing pins the current version.
    Exact(Option<Version>),
    /// `^1.2.3`, or `workspace:^` for the current version.
    Caret(Option<Version>),
    Tilde(Option<Version>),
    /// Anything wider is a deliberate choice and is never rewritten.
    Custom,
}

impl Range {
    fn parse(text: &str) -> Self {
        let local = text.strip_prefix("workspace:");
        match local.unwrap_or(text) {
            "*" if local.is_some() => return Self::Exact(None),
            "^" if local.is_some() => return Self::Caret(None),
            "~" if local.is_some() => return Self::Tilde(None),
            _ => {}
        }
        let text = local.unwrap_or(text);
        let parse = |text: &str| Version::parse(text).ok();
        if let Some(version) = text.strip_prefix('^').and_then(parse) {
            Self::Caret(Some(version))
        } else if let Some(version) = text.strip_prefix('~').and_then(parse) {
            Self::Tilde(Some(version))
        } else if let Some(version) = parse(text) {
            Self::Exact(Some(version))
        } else {
            Self::Custom
        }
    }

    fn accepts(&self, current: &Version, next: &Version) -> bool {
        match self {
            Self::Exact(_) => false,
            Self::Caret(base) => base.as_ref().unwrap_or(current).caret_accepts(next),
            Self::Tilde(base) => base.as_ref().unwrap_or(current).tilde_accepts(next),
            Self::Custom => true,
        }
    }

    /// Whether the range follows the package in this repository. One that already
    /// excludes its version, such as `^1.0.0` beside 2.0.0, points at the registry.
    fn follows(&self, current: &Version) -> bool {
        match self {
            Self::Exact(Some(base)) => base == current,
            Self::Caret(Some(base)) | Self::Tilde(Some(base)) => {
                let same_prerelease = base.is_prerelease()
                    && (base.major, base.minor, base.patch)
                        == (current.major, current.minor, current.patch)
                    && current >= base;
                same_prerelease || base == current || self.accepts(current, current)
            }
            _ => true,
        }
    }

    fn rewrite(&self, next: &Version) -> Option<String> {
        match self {
            Self::Exact(Some(_)) => Some(next.to_string()),
            Self::Caret(Some(_)) => Some(format!("^{next}")),
            Self::Tilde(Some(_)) => Some(format!("~{next}")),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct Manifest {
    name: Option<String>,
    #[serde(flatten)]
    fields: BTreeMap<String, serde_json::Value>,
}

/// Everything the plan needs to know about the configured packages.
pub struct Packages {
    pub versions: BTreeMap<String, Version>,
    pub dependencies: BTreeMap<String, Vec<Dependency>>,
}

pub fn read_packages(files: &mut Files, config: &ReleaseConfig) -> Result<Packages> {
    let mut versions = BTreeMap::new();
    let mut manifests = BTreeMap::new();
    for (name, package) in &config.packages {
        let text = files.read(&package.version.file)?;
        let version = package.version.read(text)?;
        let version = Version::parse(&version).with_context(|| {
            format!(
                "package `{name}` has an invalid version in {}",
                package.version.file.display()
            )
        })?;
        versions.insert(name.clone(), version);
        if package.version.file.ends_with("package.json") {
            let manifest: Manifest = serde_json::from_str(text.trim_start_matches('\u{feff}'))
                .with_context(|| format!("could not parse {}", package.version.file.display()))?;
            manifests.insert(name.clone(), manifest);
        }
    }
    let mut names: BTreeMap<String, String> = manifests
        .iter()
        .filter_map(|(name, manifest)| Some((manifest.name.clone()?, name.clone())))
        .collect();
    names.extend(
        config
            .packages
            .keys()
            .map(|name| (name.clone(), name.clone())),
    );
    let dependencies = manifests
        .iter()
        .map(|(name, manifest)| {
            let mut found = Vec::new();
            for (field, installed) in DEPENDENCY_FIELDS {
                let entries = manifest
                    .fields
                    .get(field)
                    .and_then(serde_json::Value::as_object);
                for (key, range) in entries.into_iter().flatten() {
                    let (Some(package), Some(range)) = (names.get(key), range.as_str()) else {
                        continue;
                    };
                    let parsed = Range::parse(range);
                    if package != name && parsed.follows(&versions[package]) {
                        found.push(Dependency {
                            field,
                            installed,
                            package: package.clone(),
                            key: key.clone(),
                            range: parsed,
                            local: range.starts_with("workspace:"),
                        });
                    }
                }
            }
            (name.clone(), found)
        })
        .collect();
    Ok(Packages {
        versions,
        dependencies,
    })
}

/// Computes the releases that the pending changes ask for, in name order.
pub fn releases(
    config: &ReleaseConfig,
    packages: &Packages,
    changes: &[Change],
    prerelease: Option<&str>,
) -> Result<Vec<Release>> {
    let mut levels: BTreeMap<&str, Level> = BTreeMap::new();
    for change in changes {
        for (name, level) in &change.packages {
            let Some((name, _)) = config.packages.get_key_value(name) else {
                anyhow::bail!(
                    "{} names `{name}`, which is not in release.packages",
                    change.file.display()
                );
            };
            if *level > Level::None {
                let entry = levels.entry(name).or_default();
                *entry = (*level).max(*entry);
            }
        }
    }

    let next = |name: &str, levels: &BTreeMap<&str, Level>| -> Option<Version> {
        let level = *levels.get(name)?;
        let current = config
            .group_of(name)
            .unwrap_or_default()
            .iter()
            .filter_map(|member| packages.versions.get(member))
            .chain(packages.versions.get(name))
            .max()?;
        Some(match prerelease {
            Some(channel) => current.bump_prerelease(level, channel),
            None => current.bump(level),
        })
    };

    // Levels only rise and are bounded, so this settles.
    loop {
        let before = levels.clone();
        for group in &config.fixed {
            let level = group.iter().filter_map(|name| levels.get(name.as_str()));
            if let Some(level) = level.max().copied() {
                levels.extend(group.iter().map(|name| (name.as_str(), level)));
            }
        }
        for group in &config.linked {
            let members: Vec<&str> = group
                .iter()
                .map(String::as_str)
                .filter(|name| levels.contains_key(name))
                .collect();
            if let Some(level) = members.iter().map(|name| levels[name]).max() {
                levels.extend(members.into_iter().map(|name| (name, level)));
            }
        }
        for (name, dependencies) in &packages.dependencies {
            let outdated = dependencies.iter().any(|dependency| {
                let current = &packages.versions[&dependency.package];
                dependency.installed
                    && next(&dependency.package, &levels).is_some_and(|next| {
                        // Both got a prerelease together, so both become stable together.
                        let stabilizes = prerelease.is_none()
                            && current.is_prerelease()
                            && packages.versions[name].is_prerelease();
                        stabilizes || !dependency.range.accepts(current, &next)
                    })
            });
            if outdated {
                let level = levels.entry(name).or_default();
                *level = (*level).max(Level::Patch);
            }
        }
        if levels == before {
            break;
        }
    }

    levels
        .iter()
        .map(|(name, level)| {
            let next_version =
                next(name, &levels).with_context(|| format!("package `{name}` has no version"))?;
            let mut seen = BTreeSet::new();
            let dependencies = packages
                .dependencies
                .get(*name)
                .into_iter()
                .flatten()
                .filter(|dependency| dependency.installed && seen.insert(&dependency.package))
                .filter_map(|dependency| {
                    Some((
                        dependency.package.clone(),
                        next(&dependency.package, &levels)?,
                    ))
                })
                .collect();
            Ok(Release {
                name: (*name).to_owned(),
                level: *level,
                current: packages.versions[*name].clone(),
                next: next_version,
                changes: changes
                    .iter()
                    .enumerate()
                    .filter(|(_, change)| {
                        change
                            .packages
                            .get(*name)
                            .is_some_and(|level| *level > Level::None)
                    })
                    .map(|(index, _)| index)
                    .collect(),
                dependencies,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_dependency_ranges() {
        let version = |text: &str| Version::parse(text).unwrap();
        for (text, range) in [
            ("workspace:*", Range::Exact(None)),
            ("workspace:^", Range::Caret(None)),
            ("workspace:~", Range::Tilde(None)),
            ("workspace:^1.0.0", Range::Caret(Some(version("1.0.0")))),
            ("^1.0.0", Range::Caret(Some(version("1.0.0")))),
            ("1.0.0", Range::Exact(Some(version("1.0.0")))),
            ("*", Range::Custom),
            (">=1.0.0", Range::Custom),
            ("^1.0.0 || ^2.0.0", Range::Custom),
        ] {
            assert_eq!(Range::parse(text), range, "{text}");
        }
        assert_eq!(
            Range::parse("^1.0.0").rewrite(&version("2.0.0")).as_deref(),
            Some("^2.0.0")
        );
        assert_eq!(Range::parse("workspace:^").rewrite(&version("2.0.0")), None);
        for (range, current, follows) in [
            ("^1.0.0", "1.4.0", true),
            ("^1.0.0", "2.0.0", false),
            ("~1.0.0", "1.1.0", false),
            ("1.0.0", "1.0.0", true),
            ("1.0.0", "1.0.1", false),
            ("^2.0.0-rc.0", "2.0.0-rc.1", true),
            ("workspace:^", "2.0.0", true),
        ] {
            assert_eq!(
                Range::parse(range).follows(&version(current)),
                follows,
                "{range} {current}"
            );
        }
    }
}
