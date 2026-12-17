//! What turbo.json says about a build's inputs, read without running Turbo. A plan can
//! then decide that nothing needs deploying before any dependency is installed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::Value;

use super::graph::Workspace;

pub const CONFIGS: [&str; 2] = ["turbo.json", "turbo.jsonc"];
const ROOT_PREFIX: &str = "$TURBO_ROOT$/";

pub struct Turbo {
    root: Value,
    packages: BTreeMap<String, Value>,
}

/// The packages and extra files that a task reads, including the tasks it depends on.
#[derive(Debug, Default)]
pub struct TaskInputs {
    pub packages: BTreeSet<String>,
    pub patterns: BTreeSet<String>,
}

impl Turbo {
    pub fn load(root: &Path, workspace: &Workspace) -> Result<Option<Self>> {
        let Some(config) = read(root)? else {
            return Ok(None);
        };
        let mut packages = BTreeMap::new();
        for (name, member) in &workspace.members {
            if member.directory.is_empty() {
                continue;
            }
            if let Some(config) = read(&root.join(&member.directory))? {
                packages.insert(name.clone(), config);
            }
        }
        Ok(Some(Self {
            root: config,
            packages,
        }))
    }

    /// Files whose content is part of every task's hash.
    pub fn global_dependencies(&self) -> Vec<String> {
        strings(&self.root["globalDependencies"])
            .map(str::to_owned)
            .collect()
    }

    pub fn defines(&self, package: &str, task: &str) -> bool {
        !self.definitions(package, task).is_empty()
    }

    fn definitions(&self, package: &str, task: &str) -> Vec<&Value> {
        let tasks = &self.root["tasks"];
        [
            tasks.get(task),
            tasks.get(format!("{package}#{task}")),
            self.packages
                .get(package)
                .and_then(|config| config["tasks"].get(task)),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Definitions are combined instead of overridden, so an uncertain case adds an input
    /// and never loses one.
    pub fn inputs(&self, workspace: &Workspace, package: &str, task: &str) -> TaskInputs {
        let mut found = TaskInputs::default();
        let mut seen = BTreeSet::new();
        let mut pending = vec![(package.to_owned(), task.to_owned())];
        while let Some((package, task)) = pending.pop() {
            if !seen.insert((package.clone(), task.clone())) {
                continue;
            }
            found.packages.insert(package.clone());
            let directory = workspace
                .members
                .get(&package)
                .map_or("", |member| member.directory.as_str());
            for definition in self.definitions(&package, &task) {
                for input in strings(&definition["inputs"]) {
                    if let Some(pattern) = outside_input(input, directory) {
                        found.patterns.insert(pattern);
                    }
                }
                for dependency in strings(&definition["dependsOn"]) {
                    if let Some(task) = dependency.strip_prefix('^') {
                        for other in workspace.dependencies(&package) {
                            pending.push((other.clone(), task.to_owned()));
                        }
                    } else if let Some((other, task)) = dependency.split_once('#') {
                        pending.push((other.to_owned(), task.to_owned()));
                    } else if !dependency.starts_with('$') {
                        pending.push((package.clone(), dependency.to_owned()));
                    }
                }
            }
        }
        found
    }
}

/// A repository-relative pattern for an input outside its package. The package's own files
/// already count, and an exclusion can only narrow them.
fn outside_input(input: &str, directory: &str) -> Option<String> {
    if let Some(pattern) = input.strip_prefix(ROOT_PREFIX) {
        return Some(pattern.to_owned());
    }
    let mut rest = input.strip_prefix("../")?;
    let mut parents: Vec<&str> = directory.split('/').collect();
    parents.pop()?;
    while let Some(next) = rest.strip_prefix("../") {
        parents.pop()?;
        rest = next;
    }
    parents.push(rest);
    Some(parents.join("/"))
}

fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn read(directory: &Path) -> Result<Option<Value>> {
    for name in CONFIGS {
        let path = directory.join(name);
        if path.is_file() {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("could not read {}", path.display()))?;
            return serde_json::from_str(&plain_json(&text))
                .map(Some)
                .with_context(|| format!("could not parse {}", path.display()));
        }
    }
    Ok(None)
}

/// JSON without the comments and trailing commas that Turbo accepts.
fn plain_json(text: &str) -> String {
    let without_comments = outside_strings(text, |rest| {
        if rest.starts_with("//") {
            Some(rest.find('\n').unwrap_or(rest.len()))
        } else if rest.starts_with("/*") {
            Some(rest.find("*/").map_or(rest.len(), |end| end + 2))
        } else {
            None
        }
    });
    outside_strings(&without_comments, |rest| {
        rest.strip_prefix(',')
            .filter(|after| after.trim_start().starts_with(['}', ']']))
            .map(|_| 1)
    })
}

/// Copies text, leaving out as many bytes as `skip` returns wherever a string is not open.
fn outside_strings(text: &str, skip: impl Fn(&str) -> Option<usize>) -> String {
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    let mut quoted = false;
    while let Some(next) = rest.chars().next() {
        if !quoted {
            if let Some(length) = skip(rest) {
                rest = &rest[length..];
                continue;
            }
        }
        let mut length = next.len_utf8();
        if next == '"' {
            quoted = !quoted;
        } else if next == '\\' && quoted {
            length += rest[length..].chars().next().map_or(0, char::len_utf8);
        }
        output.push_str(&rest[..length]);
        rest = &rest[length..];
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_json_with_comments() {
        let text = r#"{
  // "a": 1,
  "url": "https://example.com/*", /* block */
  "quote": "a \" // b",
  "list": [1, 2, /* last */ ],
}"#;
        let value: Value = serde_json::from_str(&plain_json(text)).unwrap();
        assert_eq!(value["url"], "https://example.com/*");
        assert_eq!(value["quote"], "a \" // b");
        assert_eq!(value["list"], serde_json::json!([1, 2]));
    }

    #[test]
    fn finds_inputs_outside_the_package() {
        for (input, expected) in [
            ("$TURBO_ROOT$/scripts/*.mjs", Some("scripts/*.mjs")),
            ("../shared/**", Some("apps/shared/**")),
            ("../../tokens.json", Some("tokens.json")),
            ("../../../outside", None),
            ("src/**", None),
            ("!../shared/**", None),
            ("$TURBO_DEFAULT$", None),
        ] {
            assert_eq!(
                outside_input(input, "apps/web").as_deref(),
                expected,
                "{input}"
            );
        }
    }
}
