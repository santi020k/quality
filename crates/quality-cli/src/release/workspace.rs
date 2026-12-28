//! Finding the versioned packages of an npm or pnpm workspace.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

use super::Step;

#[derive(Clone, Debug)]
pub struct Member {
    pub name: String,
    /// Relative to the repository root, which is an empty path.
    pub directory: PathBuf,
    pub version: String,
    /// Whether the package is meant for npm.
    pub public: bool,
}

impl Member {
    /// A path inside the package. The configuration is shared, so it never holds a
    /// Windows separator.
    pub fn file(&self, name: &str) -> PathBuf {
        portable(&self.directory.join(name))
    }

    pub fn npm_directory(&self) -> PathBuf {
        if self.directory.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            portable(&self.directory)
        }
    }
}

fn portable(path: &Path) -> PathBuf {
    PathBuf::from(path.to_string_lossy().replace('\\', "/"))
}

#[derive(Debug, Default)]
pub struct Discovery {
    pub members: Vec<Member>,
    /// The version of a root package.json that is not itself a member.
    pub root_version: Option<String>,
}

/// A package.json of the repository.
pub struct Manifest {
    path: String,
    /// With `/` separators. Empty for the repository root.
    pub directory: String,
    pub value: Value,
    /// Whether the workspace has this package. False only for a root outside it.
    pub included: bool,
}

/// The root package.json and those of the workspace packages. The root is a package when
/// the workspace lists it, or when there is no workspace.
pub fn manifests(root: &Path) -> Result<Vec<Manifest>> {
    let output = crate::git::output(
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
    let patterns = member_patterns(root)?;
    let mut manifests = Vec::new();
    for path in String::from_utf8_lossy(&output.stdout)
        .split('\0')
        .filter(|path| !path.is_empty())
    {
        let directory = Path::new(path).parent().unwrap_or_else(|| Path::new(""));
        let at_root = directory.as_os_str().is_empty();
        let shown = path.replace('\\', "/");
        // An exclusion wins wherever it is in the list.
        let decisions: Vec<bool> = patterns
            .iter()
            .filter(|(_, pattern)| pattern.is_match(&shown))
            .map(|(included, _)| *included)
            .collect();
        let matched = !decisions.is_empty() && !decisions.contains(&false);
        let included = matched || (at_root && patterns.is_empty());
        if !at_root && !included {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join(path)) else {
            continue;
        };
        manifests.push(Manifest {
            path: path.to_owned(),
            directory: directory.to_string_lossy().replace('\\', "/"),
            value: serde_json::from_str(&text)
                .with_context(|| format!("could not parse {path}"))?,
            included,
        });
    }
    Ok(manifests)
}

/// Versioned workspace packages.
pub fn discover(root: &Path) -> Result<Discovery> {
    let mut discovery = Discovery::default();
    let mut names = BTreeMap::new();
    for Manifest {
        path,
        directory,
        value: manifest,
        included,
    } in manifests(root)?
    {
        let field = |name: &str| manifest.get(name).and_then(Value::as_str);
        let (Some(name), Some(version)) = (field("name"), field("version")) else {
            continue;
        };
        if directory.is_empty() && version == "0.0.0" {
            continue;
        }
        if !included {
            discovery.root_version = Some(version.to_owned());
            continue;
        }
        if let Some(other) = names.insert(name.to_owned(), path.clone()) {
            anyhow::bail!("{other} and {path} both name their package `{name}`");
        }
        discovery.members.push(Member {
            name: name.to_owned(),
            directory: PathBuf::from(directory),
            version: version.to_owned(),
            // Editor extensions are published to a marketplace, not to npm.
            public: manifest.get("private") != Some(&Value::Bool(true))
                && manifest.pointer("/engines/vscode").is_none(),
        });
    }
    Ok(discovery)
}

/// Workspace globs from pnpm or package.json, in order, with their inclusion.
pub(crate) fn member_patterns(root: &Path) -> Result<Vec<(bool, Regex)>> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Workspace {
        packages: Vec<String>,
    }
    let pnpm = root.join("pnpm-workspace.yaml");
    let from_npm = !pnpm.is_file();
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
    let mut found: Vec<(bool, Regex)> = Vec::new();
    for pattern in &patterns {
        let (included, pattern) = match pattern.strip_prefix('!') {
            Some(pattern) => (false, pattern),
            None => (true, pattern.as_str()),
        };
        let pattern = pattern.trim_start_matches("./").trim_end_matches('/');
        // Package managers match the manifest, so `!**/test/**` excludes `packages/test`.
        let pattern = if matches!(pattern, "" | ".") {
            "package.json".to_owned()
        } else {
            format!("{pattern}/package.json")
        };
        // npm drops an exclusion that a later pattern names, as in `!a/b`, `a/b`.
        if included && from_npm {
            found.retain(|(included, excluded)| *included || !excluded.is_match(&pattern));
        }
        found.push((included, glob(&pattern)?));
    }
    Ok(found)
}

pub fn globs(patterns: &[String]) -> Result<Vec<Regex>> {
    patterns.iter().map(|pattern| glob(pattern)).collect()
}

/// `*` and `?` stay inside one path segment and `**` crosses them. `[ab]` and
/// `{a,b}` offer alternatives.
fn glob(pattern: &str) -> Result<Regex> {
    let mut expression = String::new();
    let mut rest = pattern;
    let mut open = 0;
    while let Some(next) = rest.chars().next() {
        let (length, text) = if rest.starts_with("**/") {
            (3, "(?:.*/)?".to_owned())
        } else if rest.starts_with("**") {
            (2, ".*".to_owned())
        } else {
            let class = rest.find(']').filter(|_| next == '[');
            match (next, class) {
                ('*', _) => (1, "[^/]*".to_owned()),
                ('?', _) => (1, "[^/]".to_owned()),
                ('[', Some(end)) if end > 1 => {
                    let inside = &rest[1..end];
                    let (negated, inside) = match inside.strip_prefix(['!', '^']) {
                        Some(inside) => ("^", inside),
                        None => ("", inside),
                    };
                    let inside = inside.replace('\\', r"\\").replace('[', r"\[");
                    (end + 1, format!("[{negated}{inside}]"))
                }
                ('{', _) if rest.contains('}') => {
                    open += 1;
                    (1, "(?:".to_owned())
                }
                (',', _) if open > 0 => (1, "|".to_owned()),
                ('}', _) if open > 0 => {
                    open -= 1;
                    (1, ")".to_owned())
                }
                _ => {
                    let length = next.len_utf8();
                    (length, regex::escape(&rest[..length]))
                }
            }
        };
        expression.push_str(&text);
        rest = &rest[length..];
    }
    Regex::new(&format!("^{expression}$")).with_context(|| format!("invalid pattern `{pattern}`"))
}

/// The package manager whose lockfile the repository has.
pub fn package_manager(root: &Path) -> &'static str {
    [
        ("pnpm-lock.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("bun.lock", "bun"),
        ("bun.lockb", "bun"),
    ]
    .into_iter()
    .find(|(lockfile, _)| root.join(lockfile).is_file())
    .map_or("npm", |(_, command)| command)
}

/// The root build script, so npm never receives a package without its built files.
pub fn build_step(root: &Path) -> Option<Step> {
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("package.json")).ok()?).ok()?;
    manifest.pointer("/scripts/build")?;
    Some(Step::new(package_manager(root), &["run", "build"]))
}

/// Commands that keep lockfiles in step with the new versions.
pub fn lockfile_steps(root: &Path, cargo: bool) -> Vec<Step> {
    [
        (
            true,
            "pnpm-lock.yaml",
            "pnpm",
            ["install", "--lockfile-only"],
        ),
        (
            true,
            "package-lock.json",
            "npm",
            ["install", "--package-lock-only"],
        ),
        (cargo, "Cargo.lock", "cargo", ["update", "--workspace"]),
    ]
    .into_iter()
    .filter(|(used, lockfile, _, _)| *used && root.join(lockfile).is_file())
    .map(|(_, _, command, args)| Step::new(command, &args))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_workspace_globs() {
        for (pattern, path, matches) in [
            ("packages/*", "packages/a", true),
            ("packages/*", "packages/a/b", false),
            ("packages/**", "packages/a/b", true),
            ("**/fixtures/**", "a/fixtures/b", true),
            ("@playground/*", "@playground/web", true),
            ("@x/{a,b}", "@x/b", true),
            ("@x/{a,b}", "@x/c", false),
            ("packages/c{l,x}i", "packages/cxi", true),
            ("packages/?ore", "packages/core", true),
            ("packages/cl[ij]", "packages/clj", true),
            ("packages/cl[!ij]", "packages/clj", false),
            ("a.b", "axb", false),
        ] {
            assert_eq!(glob(pattern).unwrap().is_match(path), matches, "{pattern}");
        }
    }
}
