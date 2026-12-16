//! Adopting releases: the `release` section, from Changesets when present, and the workflow.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    DEFAULT_CHANGES, Package, ReleaseConfig, Step, VERSION_PLACEHOLDER, VersionLocation, semver,
};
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
    release: ReleaseConfig,
}

struct Candidate {
    name: String,
    directory: PathBuf,
    location: VersionLocation,
    version: String,
    public: bool,
}

pub fn run(root: &Path, configured: bool, dry_run: bool) -> Result<()> {
    if configured {
        anyhow::bail!("quality.yml already has a `release` section");
    }
    let config_path = root.join("quality.yml");
    if !dry_run && !config_path.is_file() {
        anyhow::bail!("create quality.yml first with `quality init`");
    }
    let changesets = read_changesets(root)?;
    let (config, notes) = propose(root, changesets.as_ref())?;
    config.validate()?;
    let section = yaml_serde::to_string(&Section { release: config })?;
    if dry_run {
        print!("{section}");
    } else {
        let current =
            std::fs::read_to_string(&config_path).context("could not read quality.yml")?;
        let updated = format!("{}\n{section}", current.trim_end());
        // Appending cannot help a file that ends inside another document or block.
        yaml_serde::from_str::<crate::config::Config>(&updated)
            .context("quality.yml cannot take a `release` section at its end")?;
        crate::atomic::write(&config_path, updated.as_bytes())?;
        println!("Added `release` to quality.yml. Review it, then run `quality release status`.");
    }
    for note in notes {
        eprintln!("note: {note}");
    }
    if changesets.is_some() {
        eprintln!(
            "note: pending change files keep working. Remove {DEFAULT_CHANGES}/config.json, @changesets/cli, and its scripts and workflow once `quality release` replaces them."
        );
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

fn propose(root: &Path, changesets: Option<&Changesets>) -> Result<(ReleaseConfig, Vec<String>)> {
    let mut notes = Vec::new();
    let mut candidates = npm_candidates(root, &mut notes)?;
    if let Some(changesets) = changesets {
        // Changesets 3 leaves private packages alone unless the configuration asks for them.
        let private = changesets.private_packages.get("version") == Some(&Value::Bool(true));
        let ignored = globs(&changesets.ignore)?;
        candidates.retain(|candidate| {
            (candidate.public || private)
                && !ignored.iter().any(|glob| glob.is_match(&candidate.name))
        });
    }
    if candidates.is_empty() {
        candidates.extend(cargo_candidate(root)?);
    }
    if candidates.is_empty() {
        anyhow::bail!(
            "no package.json or Cargo.toml version was found; add `release.packages` to quality.yml by hand"
        );
    }

    let tags = crate::changes::git(root, &["tag", "--list"])
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default();
    let tags = choose_tags(&candidates, &tags.lines().collect());
    let names: BTreeSet<String> = candidates
        .iter()
        .map(|candidate| candidate.name.clone())
        .collect();
    let writes_changelogs = changesets.is_none_or(|config| config.changelog != Value::Bool(false));
    let mut packages = BTreeMap::new();
    for candidate in candidates {
        let tag = tags.get(&candidate.name).cloned();
        if tag.is_none() && candidate.public {
            notes.push(format!(
                "`{}` has no Git tag yet, so none was configured. Add `tag` to create tags and GitHub Releases.",
                candidate.name
            ));
        }
        packages.insert(
            candidate.name,
            Package {
                version: candidate.location,
                sync: Vec::new(),
                paths: Vec::new(),
                changelog: (writes_changelogs || tag.is_some()).then(|| {
                    // The configuration is shared, so it never holds a Windows separator.
                    let path = candidate.directory.join("CHANGELOG.md");
                    PathBuf::from(path.to_string_lossy().replace('\\', "/"))
                }),
                tag,
                github_release: true,
                title: None,
                major_tag: false,
                latest: None,
                npm: if candidate.public {
                    vec![if candidate.directory.as_os_str().is_empty() {
                        PathBuf::from(".")
                    } else {
                        candidate.directory
                    }]
                } else {
                    Vec::new()
                },
            },
        );
    }

    let published: Vec<&str> = packages
        .iter()
        .filter(|(_, package): &(&String, &Package)| !package.npm.is_empty())
        .map(|(name, _)| name.as_str())
        .collect();
    if !published.is_empty() {
        notes.push(format!(
            "`quality release publish` will publish these packages to npm: {}. Remove `npm` from any that should not be.",
            published.join(", ")
        ));
    }

    let before_publish: Vec<Step> = if published.is_empty() {
        Vec::new()
    } else {
        build_step(root).into_iter().collect()
    };
    if !published.is_empty() && before_publish.is_empty() {
        notes.push(
            "the root package.json has no `build` script; if a package must be built before npm publishes it, add the command to `before_publish`".to_owned(),
        );
    }

    let groups = |groups: &[Vec<String>]| -> Result<Vec<Vec<String>>> {
        groups
            .iter()
            .map(|group| {
                let patterns = globs(group)?;
                Ok(names
                    .iter()
                    .filter(|name| patterns.iter().any(|pattern| pattern.is_match(name)))
                    .cloned()
                    .collect())
            })
            .filter(|group: &Result<Vec<String>>| {
                group.as_ref().map_or(true, |group| group.len() > 1)
            })
            .collect()
    };
    let config = ReleaseConfig {
        changes: PathBuf::from(DEFAULT_CHANGES),
        repository: changesets.and_then(|config| {
            config
                .changelog
                .pointer("/1/repo")
                .and_then(Value::as_str)
                .map(str::to_owned)
        }),
        fixed: groups(changesets.map_or(&[], |config| config.fixed.as_slice()))?,
        linked: groups(changesets.map_or(&[], |config| config.linked.as_slice()))?,
        packages,
        after_version: lockfile_steps(root),
        before_publish,
    };
    Ok((config, notes))
}

/// The root build script, so npm never receives a package without its built files.
fn build_step(root: &Path) -> Option<Step> {
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("package.json")).ok()?).ok()?;
    manifest.pointer("/scripts/build")?;
    let command = [
        ("pnpm-lock.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("bun.lock", "bun"),
        ("bun.lockb", "bun"),
    ]
    .into_iter()
    .find(|(lockfile, _)| root.join(lockfile).is_file())
    .map_or("npm", |(_, command)| command);
    Some(Step {
        command: command.to_owned(),
        args: ["run", "build"].map(str::to_owned).to_vec(),
    })
}

/// Commands that keep lockfiles in step with the new versions.
fn lockfile_steps(root: &Path) -> Vec<Step> {
    [
        ("pnpm-lock.yaml", "pnpm", ["install", "--lockfile-only"]),
        (
            "package-lock.json",
            "npm",
            ["install", "--package-lock-only"],
        ),
        ("Cargo.lock", "cargo", ["update", "--workspace"]),
    ]
    .into_iter()
    .filter(|(lockfile, _, _)| root.join(lockfile).is_file())
    .map(|(_, command, args)| Step {
        command: command.to_owned(),
        args: args.map(str::to_owned).to_vec(),
    })
    .collect()
}

/// Versioned workspace packages. The root is one when the workspace lists it, or
/// when there is no workspace.
fn npm_candidates(root: &Path, notes: &mut Vec<String>) -> Result<Vec<Candidate>> {
    let output = crate::changes::git(
        root,
        &[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            "package.json",
            "*/package.json",
        ],
    )?;
    if !output.status.success() {
        anyhow::bail!("run this command inside a Git repository");
    }
    let members = workspace_members(root)?;
    let mut candidates = Vec::new();
    for path in String::from_utf8_lossy(&output.stdout)
        .split('\0')
        .filter(|path| !path.is_empty())
    {
        let directory = Path::new(path).parent().unwrap_or_else(|| Path::new(""));
        let at_root = directory.as_os_str().is_empty();
        let shown = directory.to_string_lossy().replace('\\', "/");
        let included = members
            .iter()
            .filter(|(_, pattern)| pattern.is_match(&shown))
            .next_back()
            .is_some_and(|(included, _)| *included);
        let included = included || (at_root && members.is_empty());
        if !at_root && !included {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join(path)) else {
            continue;
        };
        let manifest: Value =
            serde_json::from_str(&text).with_context(|| format!("could not parse {path}"))?;
        let field = |name: &str| manifest.get(name).and_then(Value::as_str);
        let (Some(name), Some(version)) = (field("name"), field("version")) else {
            continue;
        };
        if at_root && version == "0.0.0" {
            continue;
        }
        if !included {
            notes.push(format!(
                "the root package.json also declares version {version}; add it to a package's `sync` if it should follow one"
            ));
            continue;
        }
        candidates.push(Candidate {
            name: name.to_owned(),
            directory: directory.to_owned(),
            location: VersionLocation::json(PathBuf::from(path)),
            version: version.to_owned(),
            // Editor extensions are published to a marketplace, not to npm.
            public: manifest.get("private") != Some(&Value::Bool(true))
                && manifest.pointer("/engines/vscode").is_none(),
        });
    }
    Ok(candidates)
}

/// Workspace globs from pnpm or package.json, in order, with their inclusion.
fn workspace_members(root: &Path) -> Result<Vec<(bool, Regex)>> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Workspace {
        packages: Vec<String>,
    }
    let pnpm = root.join("pnpm-workspace.yaml");
    let patterns = if pnpm.is_file() {
        let text = std::fs::read_to_string(&pnpm).context("could not read pnpm-workspace.yaml")?;
        yaml_serde::from_str::<Workspace>(&text)
            .context("could not parse pnpm-workspace.yaml")?
            .packages
    } else if let Ok(text) = std::fs::read_to_string(root.join("package.json")) {
        let manifest: Value =
            serde_json::from_str(&text).context("could not parse package.json")?;
        let workspaces = manifest.get("workspaces");
        workspaces
            .and_then(Value::as_array)
            .or_else(|| workspaces?.get("packages")?.as_array())
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    } else {
        Vec::new()
    };
    patterns
        .iter()
        .map(|pattern| {
            let (included, pattern) = match pattern.strip_prefix('!') {
                Some(pattern) => (false, pattern),
                None => (true, pattern.as_str()),
            };
            let pattern = pattern.trim_start_matches("./").trim_end_matches('/');
            let pattern = if pattern == "." { "" } else { pattern };
            Ok((included, glob(pattern)?))
        })
        .collect()
}

fn globs(patterns: &[String]) -> Result<Vec<Regex>> {
    patterns.iter().map(|pattern| glob(pattern)).collect()
}

/// `*` stays inside one path segment and `**` crosses them.
fn glob(pattern: &str) -> Result<Regex> {
    let expression = regex::escape(pattern)
        .replace(r"\*\*/", "(?:.*/)?")
        .replace(r"\*\*", ".*")
        .replace(r"\*", "[^/]*");
    Regex::new(&format!("^{expression}$")).with_context(|| format!("invalid pattern `{pattern}`"))
}

fn cargo_candidate(root: &Path) -> Result<Option<Candidate>> {
    let Ok(text) = std::fs::read_to_string(root.join("Cargo.toml")) else {
        return Ok(None);
    };
    let location = VersionLocation::pattern(PathBuf::from("Cargo.toml"), CARGO_VERSION);
    let Ok(version) = location.read(&text) else {
        return Ok(None);
    };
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
    Ok(Some(Candidate {
        name,
        directory: PathBuf::new(),
        location,
        version,
        public: false,
    }))
}

/// Follows the tags a repository already has. One package may own plain `v1.2.3`
/// tags; others need a tag that names them.
fn choose_tags(candidates: &[Candidate], tags: &BTreeSet<&str>) -> BTreeMap<String, String> {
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
    let named = |candidate: &Candidate| {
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
    let owners: Vec<&Candidate> = candidates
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
    let version = env!("CARGO_PKG_VERSION");
    semver::Version::parse(version)?;
    let default_install = format!(
        "curl --proto '=https' --tlsv1.2 -fsSL https://raw.githubusercontent.com/santi020k/quality/v{version}/install.sh | sh -s -- santi020k/quality v{version}"
    );
    let install = install.unwrap_or(&default_install);
    crate::validate_single_line("--install", install)?;
    let npm = config
        .packages
        .values()
        .any(|package| !package.npm.is_empty());
    let project = Project::discover(root)?;
    let workflow = include_str!("../../../../templates/github-release.yml")
        .replace(
            "__QUALITY_NPM_PERMISSION__",
            if npm {
                "\n      # npm trusted publishing exchanges this for a short-lived token.\n      id-token: write"
            } else {
                ""
            },
        )
        .replace(
            "__QUALITY_PROJECT_SETUP__",
            &crate::github_project_setup(&project, install),
        )
        .replace("__QUALITY_INSTALL_COMMAND__", install);
    crate::atomic::write(&path, workflow.as_bytes())?;
    println!("Created .github/workflows/release.yml");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(name: &str, directory: &str, version: &str) -> Candidate {
        Candidate {
            name: name.to_owned(),
            directory: PathBuf::from(directory),
            location: VersionLocation::json(PathBuf::from("package.json")),
            version: version.to_owned(),
            public: true,
        }
    }

    fn chosen(candidates: &[Candidate], tags: &[&str]) -> Vec<(String, String)> {
        choose_tags(candidates, &tags.iter().copied().collect())
            .into_iter()
            .collect()
    }

    fn pair(name: &str, tag: &str) -> (String, String) {
        (name.to_owned(), tag.to_owned())
    }

    #[test]
    fn keeps_the_tags_a_repository_already_uses() {
        assert_eq!(
            chosen(&[candidate("app", "", "1.0.0")], &[]),
            [pair("app", "v{version}")]
        );
        assert_eq!(
            chosen(
                &[
                    candidate("@x/web", "apps/web", "2.1.1"),
                    candidate("@x/cards", "apps/cartera", "1.5.1"),
                    candidate("@x/new", "apps/new", "0.1.0"),
                ],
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
                &["v5.0.1", "@x/core@5.0.1"],
            ),
            [
                pair("@x/core", "@x/core@{version}"),
                pair("editor", "v{version}")
            ]
        );
    }

    #[test]
    fn matches_workspace_globs() {
        for (pattern, path, matches) in [
            ("packages/*", "packages/a", true),
            ("packages/*", "packages/a/b", false),
            ("packages/**", "packages/a/b", true),
            ("**/fixtures/**", "a/fixtures/b", true),
            ("@playground/*", "@playground/web", true),
        ] {
            assert_eq!(glob(pattern).unwrap().is_match(path), matches, "{pattern}");
        }
    }
}
