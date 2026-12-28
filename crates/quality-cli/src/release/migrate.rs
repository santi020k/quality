//! Adopting releases: the `release` section, from Changesets when present, and the workflow.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::settings::{Off, PackageSettings, TextOrOff, Workspace, WorkspaceSettings};
use super::workspace::{self, Member};
use super::{
    DEFAULT_CHANGES, Package, ReleaseConfig, ReleaseSettings, VERSION_PLACEHOLDER, VersionLocation,
    semver,
};
use crate::cli::CiOutputFormat;
use crate::project::Project;

const CARGO_VERSION: &str = r#"^version *= *"{version}"$"#;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Changesets {
    changelog: Value,
    fixed: Vec<Vec<String>>,
    linked: Vec<Vec<String>>,
    ignore: Vec<String>,
    private_packages: Value,
}

#[derive(Deserialize, Serialize)]
struct Section {
    release: ReleaseSettings,
}

pub fn run(root: &Path, configured: bool, dry_run: bool, format: CiOutputFormat) -> Result<()> {
    if configured {
        anyhow::bail!("quality.yml already has a `release` section");
    }
    let config_path = root.join("quality.yml");
    if !dry_run && !config_path.is_file() {
        anyhow::bail!("create quality.yml first with `quality init`");
    }
    let pretty = matches!(format, CiOutputFormat::Pretty);
    let changesets = read_changesets(root)?;
    let (settings, mut notes) = propose(root, changesets.as_ref())?;
    settings.validate()?;
    let config = settings.resolve(root)?;
    let section = yaml_serde::to_string(&Section { release: settings })?;
    if dry_run {
        if pretty {
            print!("{section}");
        }
    } else {
        let current =
            std::fs::read_to_string(&config_path).context("could not read quality.yml")?;
        let updated = format!("{}\n{section}", current.trim_end());
        // Appending cannot help a file that ends inside another document or block.
        crate::config::Config::parse_yaml(&updated)
            .context("quality.yml cannot take a `release` section at its end")?;
        crate::atomic::write(&config_path, updated.as_bytes())?;
        if pretty {
            println!(
                "Added `release` to quality.yml. Review it, then run `quality release status`."
            );
        }
    }
    if changesets.is_some() {
        notes.push(format!(
            "pending change files keep working. Remove {DEFAULT_CHANGES}/config.json, @changesets/cli, and its scripts and workflow once `quality release` replaces them."
        ));
    }
    if !pretty {
        return super::output::print(&super::output::InitReport::new(
            &config, section, dry_run, notes,
        ));
    }
    describe(&config);
    for note in notes {
        eprintln!("note: {note}");
    }
    Ok(())
}

fn read_changesets(root: &Path) -> Result<Option<Changesets>> {
    let path = root.join(DEFAULT_CHANGES).join("config.json");
    if !path.is_file() {
        return Ok(None);
    }
    if root.join(DEFAULT_CHANGES).join("pre.json").is_file() {
        anyhow::bail!("leave Changesets prerelease mode first, with `changeset pre exit`");
    }
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("could not read {DEFAULT_CHANGES}/config.json"))?;
    serde_json::from_str(&text)
        .map(Some)
        .with_context(|| format!("could not parse {DEFAULT_CHANGES}/config.json"))
}

/// Says what the short section stands for, so it can be reviewed.
fn describe(config: &ReleaseConfig) {
    eprintln!("Packages that Quality will release:");
    for (name, package) in &config.packages {
        let mut targets = Vec::new();
        if !package.npm.is_empty() {
            targets.push("npm".to_owned());
        }
        if let Some(tag) = &package.tag {
            targets.push(format!("tag {tag}"));
        }
        if targets.is_empty() {
            targets.push("version only".to_owned());
        }
        eprintln!("  {name}: {}", targets.join(", "));
    }
    for (moment, steps) in [
        ("After updating versions", &config.after_version),
        ("Before publishing", &config.before_publish),
    ] {
        for step in steps {
            eprintln!("{moment}: {} {}", step.command, step.args.join(" "));
        }
    }
}

fn propose(root: &Path, changesets: Option<&Changesets>) -> Result<(ReleaseSettings, Vec<String>)> {
    let mut notes = Vec::new();
    let discovery = workspace::discover(root)?;
    let mut members = discovery.members.clone();
    let mut ignore = Vec::new();
    if let Some(changesets) = changesets {
        // Changesets 3 leaves private packages alone unless the configuration asks for them.
        let private = changesets.private_packages.get("version") == Some(&Value::Bool(true));
        let ignored = workspace::globs(&changesets.ignore)?;
        members.retain(|member| {
            (member.public || private) && !ignored.iter().any(|glob| glob.is_match(&member.name))
        });
        ignore.clone_from(&changesets.ignore);
    }
    if let Some(version) = &discovery.root_version {
        notes.push(format!(
            "the root package.json also declares version {version}; add it to a package's `sync` if it should follow one"
        ));
    }
    let tags = crate::git::output(root, &["tag", "--list"])
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default();
    let tags: BTreeSet<&str> = tags.lines().collect();

    let workflows = pull_request_workflows(root);
    if !workflows.is_empty() {
        notes.push(format!(
            "to run required checks on the release pull request without an extra token, list their workflows in `release.checks`. These run on pull requests: {}",
            workflows.join(", ")
        ));
    }
    let mut settings = ReleaseSettings {
        repository: changesets
            .and_then(|config| config.changelog.pointer("/1/repo")?.as_str())
            .map(str::to_owned)
            .or_else(|| super::github::origin_repository(root)),
        ..ReleaseSettings::default()
    };

    if members.is_empty() {
        let (name, location) = cargo_package(root)?.context(
            "no package.json or Cargo.toml version was found; add `release.packages` to quality.yml by hand",
        )?;
        let member = Member {
            name: name.clone(),
            directory: PathBuf::new(),
            version: String::new(),
            public: false,
        };
        let package = Package {
            changelog: Some(PathBuf::from("CHANGELOG.md")),
            tag: choose_tags(&[member], &[], &tags).remove(&name),
            ..Package::new(location)
        };
        settings.after_version = Some(workspace::lockfile_steps(root, true));
        settings.packages = PackageSettings::difference(None, &package)
            .map_or_else(BTreeMap::new, |package| BTreeMap::from([(name, package)]));
        return Ok((settings, notes));
    }

    let names: Vec<&str> = members.iter().map(|member| member.name.as_str()).collect();
    let mut groups = |groups: &[Vec<String>]| -> Result<Vec<Vec<String>>> {
        let mut found = Vec::new();
        for group in groups {
            let group_patterns = group;
            let patterns = workspace::globs(group)?;
            let mut group: Vec<String> = names
                .iter()
                .filter(|name| patterns.iter().any(|pattern| pattern.is_match(name)))
                .map(|name| (*name).to_owned())
                .collect();
            if group.len() > 1 {
                group.sort();
                found.push(group);
            } else {
                notes.push(format!(
                    "the Changesets group {group_patterns:?} matches fewer than two released packages, so it was left out"
                ));
            }
        }
        Ok(found)
    };
    settings.fixed = groups(changesets.map_or(&[], |config| config.fixed.as_slice()))?;
    settings.linked = groups(changesets.map_or(&[], |config| config.linked.as_slice()))?;

    let writes_changelogs = changesets.is_none_or(|config| config.changelog != Value::Bool(false));
    let mut chosen = choose_tags(&members, &settings.fixed, &tags);
    let defaults = WorkspaceSettings::default();
    let wanted: BTreeMap<String, Package> = members
        .iter()
        .map(|member| {
            let mut package = defaults.package(member);
            if let Some(tag) = chosen.remove(&member.name) {
                package.tag = Some(tag);
            }
            if !writes_changelogs && package.tag.is_none() {
                package.changelog = None;
            }
            (member.name.clone(), package)
        })
        .collect();
    let private = members.iter().any(|member| !member.public);
    settings = shortest(
        root,
        &settings,
        &wanted,
        &discovery.members,
        &WorkspaceSettings {
            ignore,
            private,
            ..defaults
        },
    )?;

    let npm = wanted.values().any(|package| !package.npm.is_empty());
    if npm && workspace::build_step(root).is_none() {
        notes.push(
            "the root package.json has no `build` script; if a package must be built before npm publishes it, add the command to `before_publish`".to_owned(),
        );
    }
    Ok((settings, notes))
}

/// The shortest section that gives exactly the wanted packages.
fn shortest(
    root: &Path,
    settings: &ReleaseSettings,
    wanted: &BTreeMap<String, Package>,
    members: &[Member],
    workspace: &WorkspaceSettings,
) -> Result<ReleaseSettings> {
    let mut best: Option<(usize, ReleaseSettings)> = None;
    let tags = [
        None,
        Some(TextOrOff::Off(Off)),
        Some(TextOrOff::Text(format!("v{VERSION_PLACEHOLDER}"))),
        Some(TextOrOff::Text(format!("{{name}}@{VERSION_PLACEHOLDER}"))),
        Some(TextOrOff::Text(format!(
            "{{directory}}-v{VERSION_PLACEHOLDER}"
        ))),
    ];
    for tag in tags {
        for changelog in [None, Some(false)] {
            let workspace = WorkspaceSettings {
                tag: tag.clone(),
                changelog,
                ..workspace.clone()
            };
            let packages = members
                .iter()
                .filter_map(|member| {
                    let package = wanted.get(&member.name)?;
                    let found = workspace.package(member);
                    let difference = PackageSettings::difference(Some(&found), package)?;
                    Some((member.name.clone(), difference))
                })
                .collect();
            let candidate = ReleaseSettings {
                workspace: Some(Workspace(Some(workspace))),
                packages,
                ..settings.clone()
            };
            let Ok(resolved) = candidate.resolve_members(root, members) else {
                continue;
            };
            if resolved.packages != *wanted {
                continue;
            }
            let length = yaml_serde::to_string(&candidate)?.len();
            if best.as_ref().is_none_or(|(shortest, _)| length < *shortest) {
                best = Some((length, candidate));
            }
        }
    }
    best.map(|(_, settings)| settings)
        .context("could not describe these packages; add `release` to quality.yml by hand")
}

/// Workflows that check pull requests. They are only suggested, because starting
/// one by hand can mean something else, such as a deployment.
fn pull_request_workflows(root: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root.join(".github/workflows")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|entry| {
            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                return false;
            };
            let Ok(workflow) = yaml_serde::from_str::<Value>(&text) else {
                return false;
            };
            match workflow.get("on") {
                Some(Value::String(only)) => only == "pull_request",
                Some(Value::Array(events)) => events.iter().any(|event| event == "pull_request"),
                Some(Value::Object(events)) => events.contains_key("pull_request"),
                _ => false,
            }
        })
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".yml") || name.ends_with(".yaml"))
        .map(|name| {
            let text = std::fs::read_to_string(root.join(".github/workflows").join(&name));
            if text.is_ok_and(|text| text.contains("workflow_dispatch")) {
                name
            } else {
                format!("{name} (add a `workflow_dispatch` trigger first)")
            }
        })
        .collect();
    names.sort();
    names
}

/// The name and version location of a root Cargo.toml.
fn cargo_package(root: &Path) -> Result<Option<(String, VersionLocation)>> {
    let Ok(text) = std::fs::read_to_string(root.join("Cargo.toml")) else {
        return Ok(None);
    };
    let location = VersionLocation::pattern(PathBuf::from("Cargo.toml"), CARGO_VERSION);
    if location.read(&text).is_err() {
        return Ok(None);
    }
    // A workspace manifest can hold the shared version without a name of its own.
    let name = text
        .lines()
        .find_map(|line| {
            let value = line.strip_prefix("name")?.trim_start().strip_prefix('=')?;
            value.trim().strip_prefix('"')?.strip_suffix('"')
        })
        .map(str::to_owned)
        .or_else(|| Some(root.file_name()?.to_string_lossy().into_owned()))
        .context("Cargo.toml has a version but no package name")?;
    Ok(Some((name, location)))
}

/// Follows the tags a repository already has. One package may own plain `v1.2.3`
/// tags, or one group that always releases together; others need a tag that names them.
fn choose_tags(
    candidates: &[Member],
    fixed: &[Vec<String>],
    tags: &BTreeSet<&str>,
) -> BTreeMap<String, String> {
    let has = |pattern: &str, version: &str| {
        tags.contains(pattern.replace(VERSION_PLACEHOLDER, version).as_str())
    };
    let used = |pattern: &str| {
        let prefix = pattern.trim_end_matches(VERSION_PLACEHOLDER);
        tags.iter()
            .filter_map(|tag| tag.strip_prefix(prefix))
            .any(|version| semver::Version::parse(version).is_ok())
    };
    let plain = format!("v{VERSION_PLACEHOLDER}");
    let named = |candidate: &Member| {
        let directory = candidate.directory.file_name();
        let short = candidate.name.rsplit('/').next().unwrap_or_default();
        [
            Some(format!("{}@{VERSION_PLACEHOLDER}", candidate.name)),
            Some(format!("{short}-v{VERSION_PLACEHOLDER}")),
            directory
                .map(|directory| format!("{}-v{VERSION_PLACEHOLDER}", directory.to_string_lossy())),
        ]
        .into_iter()
        .flatten()
        .find(|pattern| used(pattern))
    };
    if let [only] = candidates {
        let tag = if used(&plain) {
            plain
        } else {
            named(only).unwrap_or(plain)
        };
        return BTreeMap::from([(only.name.clone(), tag)]);
    }
    let shared = fixed.iter().find(|group| {
        used(&plain)
            && candidates.iter().all(|candidate| {
                if group.contains(&candidate.name) {
                    named(candidate).is_none()
                } else {
                    !has(&plain, &candidate.version)
                }
            })
    });
    let owners: Vec<&Member> = candidates
        .iter()
        .filter(|candidate| has(&plain, &candidate.version))
        .collect();
    let owner = match owners.as_slice() {
        [owner] => Some(*owner),
        owners => {
            let mut unnamed = owners
                .iter()
                .copied()
                .filter(|candidate| named(candidate).is_none());
            unnamed.next().filter(|_| unnamed.next().is_none())
        }
    };
    candidates
        .iter()
        .filter_map(|candidate| {
            let tag = match owner {
                _ if shared.is_some_and(|group| group.contains(&candidate.name)) => {
                    Some(plain.clone())
                }
                Some(owner) if owner.name == candidate.name => Some(plain.clone()),
                _ => named(candidate),
            };
            Some((candidate.name.clone(), tag?))
        })
        .collect()
}

/// Writes the workflow that runs `quality release pr` and `quality release publish`.
pub fn workflow(
    root: &Path,
    config: &ReleaseConfig,
    install: Option<&str>,
    force: bool,
) -> Result<()> {
    let path = root.join(".github/workflows/release.yml");
    if path.exists() && !force {
        anyhow::bail!(
            ".github/workflows/release.yml already exists; review it, then use --force to replace it"
        );
    }
    // The project's pin, so the release job runs the Quality its hooks and CI run.
    let pinned = std::fs::read_to_string(root.join(".quality-version"))
        .ok()
        .map(|text| text.trim_start_matches('\u{feff}').trim().to_owned())
        .filter(|version| semver::Version::parse(version).is_ok());
    let version = pinned.as_deref().unwrap_or(env!("CARGO_PKG_VERSION"));
    semver::Version::parse(version)?;
    let default_install = format!(
        "curl --proto '=https' --tlsv1.2 -fsSL https://raw.githubusercontent.com/santi020k/quality/v{version}/install.sh | sh -s -- santi020k/quality v{version}"
    );
    let install = install.unwrap_or(&default_install);
    crate::github_workflow::validate_single_line("--install", install)?;
    let npm = config
        .packages
        .values()
        .any(|package| !package.npm.is_empty());
    let mut permissions = String::new();
    if !config.checks.is_empty() {
        permissions.push_str(
            "\n      # Starts the workflows in `release.checks` on the release pull request.\n      actions: write",
        );
    }
    if npm {
        permissions.push_str(
            "\n      # npm trusted publishing exchanges this for a short-lived token.\n      id-token: write",
        );
    }
    let project = Project::discover(root)?;
    let workflow = include_str!("../../templates/github-release.yml")
        .replace("__QUALITY_RELEASE_PERMISSIONS__", &permissions)
        .replace(
            "__QUALITY_PROJECT_SETUP__",
            &crate::github_workflow::release_setup(&project, install),
        )
        .replace("__QUALITY_INSTALL_COMMAND__", install);
    crate::atomic::write(&path, workflow.as_bytes())?;
    println!("Created .github/workflows/release.yml");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(name: &str, directory: &str, version: &str) -> Member {
        Member {
            name: name.to_owned(),
            directory: PathBuf::from(directory),
            version: version.to_owned(),
            public: true,
        }
    }

    fn chosen(candidates: &[Member], fixed: &[&str], tags: &[&str]) -> Vec<(String, String)> {
        let fixed: Vec<String> = fixed.iter().map(|name| (*name).to_owned()).collect();
        choose_tags(candidates, &[fixed], &tags.iter().copied().collect())
            .into_iter()
            .collect()
    }

    fn pair(name: &str, tag: &str) -> (String, String) {
        (name.to_owned(), tag.to_owned())
    }

    #[test]
    fn keeps_the_tags_a_repository_already_uses() {
        assert_eq!(
            chosen(&[candidate("app", "", "1.0.0")], &[], &[]),
            [pair("app", "v{version}")]
        );
        assert_eq!(
            chosen(
                &[
                    candidate("@x/web", "apps/web", "2.1.1"),
                    candidate("@x/cards", "apps/cartera", "1.5.1"),
                    candidate("@x/new", "apps/new", "0.1.0"),
                ],
                &[],
                &["web-v2.1.1", "cartera-v1.5.1"],
            ),
            [
                pair("@x/cards", "cartera-v{version}"),
                pair("@x/web", "web-v{version}")
            ]
        );
        assert_eq!(
            chosen(
                &[
                    candidate("@x/core", "core", "5.0.1"),
                    candidate("editor", "editor", "5.0.1"),
                ],
                &[],
                &["v5.0.1", "@x/core@5.0.1"],
            ),
            [
                pair("@x/core", "@x/core@{version}"),
                pair("editor", "v{version}")
            ]
        );
        // Two packages that always release together, with one tag for both.
        let pair_of = [
            candidate("@x/core", "packages/core", "1.1.0"),
            candidate("@x/policy", "packages/policy", "1.1.0"),
        ];
        assert_eq!(
            chosen(&pair_of, &["@x/core", "@x/policy"], &["v1.0.0"]),
            [
                pair("@x/core", "v{version}"),
                pair("@x/policy", "v{version}")
            ]
        );
        assert!(chosen(&pair_of, &[], &["v1.0.0"]).is_empty());
    }
}
