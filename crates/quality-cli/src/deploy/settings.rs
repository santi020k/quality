//! The `deploy` section of quality.yml.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

/// Names that `quality deploy plan --github-output` writes next to the targets.
const RESERVED: [&str; 2] = ["any", "targets"];

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeploySettings {
    /// Files that affect every target, beyond the manifests, lockfiles, and Turbo settings
    /// that always do.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub shared: Vec<String>,
    /// Files that never cause a deployment, even inside a package.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ignore: Vec<String>,
    pub targets: BTreeMap<String, Target>,
}

/// One thing that is deployed on its own, such as a site or a Worker.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Target {
    /// Workspace package that is deployed. Its files and those of the workspace packages
    /// it depends on are inputs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// More files, directories, or glob patterns that this target is made from.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<String>,
    /// Targets that must finish first when they are deployed in the same run.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
    /// Turbo task that builds the package, or false when the steps build it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<Build>,
    /// Repository-relative JSON file written just before publication.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision_file: Option<PathBuf>,
    /// A platform or custom command serves the planned revision itself.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub external_revision: bool,
    /// One-based step number, defaulting to the first step after the shared build.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision_before_step: Option<usize>,
    /// Commands to run in order. Defaults to the package's `deploy` script.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<DeployStep>,
    /// Requests that must pass after the steps, before the deployment is recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<Check>,
}

/// Public production URLs of a target.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Check {
    /// URLs that must answer with a success status.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub urls: Vec<String>,
    /// JSON file whose `revision` must be the deployed commit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision_url: Option<String>,
}

impl Check {
    fn validate(&self, id: &str) -> Result<()> {
        ensure!(
            !self.urls.is_empty() || self.revision_url.is_some(),
            "the `check` of deploy target `{id}` needs `urls` or `revision_url`"
        );
        for url in self.urls.iter().chain(&self.revision_url) {
            let host = url.strip_prefix("https://").unwrap_or_default();
            ensure!(
                host.starts_with(|first: char| first.is_ascii_alphanumeric())
                    && !url.contains(|character: char| {
                        character.is_whitespace() || character.is_control()
                    }),
                "deploy target `{id}` can only check HTTPS URLs, not `{url}`"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Build {
    Enabled(bool),
    Task(String),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeployStep {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Relative to the repository root, which is the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<PathBuf>,
}

impl DeployStep {
    pub fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| {
            std::iter::once(self.command.as_str())
                .chain(self.args.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" ")
        })
    }
}

impl DeploySettings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.targets.is_empty(),
            "deploy needs at least one entry under `targets`"
        );
        for pattern in self.shared.iter().chain(&self.ignore) {
            crate::config::validate_input("deploy", pattern)?;
        }
        for (id, target) in &self.targets {
            crate::config::validate_custom_id(id, "deploy target")?;
            ensure!(
                !RESERVED.contains(&id.as_str()),
                "deploy target `{id}` uses a name that Quality writes to the workflow output; choose another"
            );
            ensure!(
                target.package.is_some() || !target.inputs.is_empty(),
                "deploy target `{id}` needs a `package` or `inputs`"
            );
            ensure!(
                target.package.is_some() || !target.steps.is_empty(),
                "deploy target `{id}` needs `steps`, because it has no package with a `deploy` script"
            );
            ensure!(
                target.package.is_some()
                    || matches!(target.build, None | Some(Build::Enabled(false))),
                "deploy target `{id}` needs a `package` for its `build` task"
            );
            if let Some(Build::Task(task)) = &target.build {
                ensure!(
                    !task.is_empty() && !task.starts_with('-') && !task.contains(['#', ' ']),
                    "deploy target `{id}` has an invalid `build` task `{task}`"
                );
            }
            for pattern in &target.inputs {
                crate::config::validate_input(id, pattern)?;
            }
            if let Some(file) = &target.revision_file {
                ensure!(
                    file.extension().is_some_and(|ext| ext == "json")
                        && file
                            .components()
                            .all(|part| matches!(part, std::path::Component::Normal(_)))
                        && !file.to_string_lossy().contains(['\\', ':']),
                    "deploy target `{id}` needs a relative JSON path for `revision_file`"
                );
            }
            if let Some(step) = target.revision_before_step {
                ensure!(
                    target.revision_file.is_some()
                        && (1..=target.steps.len().max(1)).contains(&step),
                    "deploy target `{id}` needs a revision_file and a valid `revision_before_step`"
                );
            }
            for step in &target.steps {
                ensure!(
                    !step.command.trim().is_empty(),
                    "every step of deploy target `{id}` needs a `command`"
                );
                if let Some(directory) = &step.working_directory {
                    crate::config::validate_working_directory(id, directory)?;
                }
            }
            if let Some(check) = &target.check {
                check.validate(id)?;
            }
            let checks_revision = target
                .check
                .as_ref()
                .is_some_and(|check| check.revision_url.is_some());
            ensure!(
                !target.external_revision || (checks_revision && target.revision_file.is_none()),
                "deploy target `{id}` can use `external_revision: true` only with `check.revision_url` and without `revision_file`"
            );
            ensure!(
                !checks_revision || target.revision_file.is_some() || target.external_revision,
                "deploy target `{id}` checks `check.revision_url` but has no `revision_file`. Run `quality deploy migrate` to review shell markers. Set `external_revision: true` only if your platform or custom step supplies the revision."
            );
            for other in &target.after {
                ensure!(
                    self.targets.contains_key(other),
                    "deploy target `{id}` comes after `{other}`, which is not a target"
                );
            }
        }
        self.validate_order()
    }

    fn validate_order(&self) -> Result<()> {
        let mut done = BTreeSet::new();
        while done.len() < self.targets.len() {
            let ready: Vec<&String> = self
                .targets
                .iter()
                .filter(|(id, target)| {
                    !done.contains(*id) && target.after.iter().all(|other| done.contains(other))
                })
                .map(|(id, _)| id)
                .collect();
            ensure!(
                !ready.is_empty(),
                "deploy targets wait for each other in a circle; check `after`"
            );
            done.extend(ready);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<()> {
        yaml_serde::from_str::<DeploySettings>(text)?.validate()
    }

    #[test]
    fn accepts_the_shortest_target() {
        parse("targets: {web: {package: '@app/web'}}").unwrap();
    }

    #[test]
    fn revision_checks_require_one_marker_source() {
        for fields in [
            "revision_file: dist/release.json",
            "external_revision: true",
        ] {
            parse(&format!("targets: {{web: {{package: app, {fields}, check: {{revision_url: https://example.org/release.json}}}}}}")).unwrap();
        }
        parse("targets: {web: {package: app, check: {urls: [https://example.org/]}}}").unwrap();
        for fields in [
            "",
            "external_revision: false,",
            "external_revision: true, revision_file: release.json,",
        ] {
            let err = parse(&format!("targets: {{web: {{package: app, {fields} check: {{revision_url: https://example.org/release.json}}}}}}")).unwrap_err();
            assert!(err.to_string().contains("revision_file"), "{err}");
        }
        assert!(parse("targets: {web: {package: app, external_revision: true}}").is_err());
    }

    #[test]
    fn explains_invalid_sections() {
        for (text, expected) in [
            (
                "targets: {a: {package: a, revision_file: ../release.json}}",
                "relative JSON",
            ),
            (
                "targets: {a: {package: a, revision_file: /release.json}}",
                "relative JSON",
            ),
            (
                "targets: {a: {package: a, revision_before_step: 1}}",
                "revision_before_step",
            ),
            (
                "targets: {a: {package: a, revision_file: release.json, revision_before_step: 2}}",
                "revision_before_step",
            ),
            ("targets: {}", "at least one"),
            ("targets: {web: {}}", "needs a `package` or `inputs`"),
            ("targets: {web: {inputs: [site]}}", "needs `steps`"),
            ("targets: {any: {package: a}}", "choose another"),
            ("targets: {Web: {package: a}}", "invalid deploy target ID"),
            ("targets: {web: {package: a, after: [api]}}", "not a target"),
            (
                "targets: {a: {package: a, after: [b]}, b: {package: b, after: [a]}}",
                "in a circle",
            ),
            (
                "targets: {a: {package: a, build: 'x#build'}}",
                "invalid `build`",
            ),
            (
                "targets: {a: {inputs: [a], build: build, steps: [{command: x}]}}",
                "needs a `package`",
            ),
            (
                "targets: {a: {package: a, inputs: [../b]}}",
                "invalid input",
            ),
            (
                "targets: {a: {package: a, steps: [{command: ''}]}}",
                "needs a `command`",
            ),
            ("targets: {a: {package: a, check: {}}}", "needs `urls`"),
            (
                "targets: {a: {package: a, check: {urls: ['http://a.test']}}}",
                "only check HTTPS",
            ),
            (
                "targets: {a: {package: a, check: {revision_url: 'https://-a'}}}",
                "only check HTTPS",
            ),
        ] {
            let error = format!("{:#}", parse(text).unwrap_err());
            assert!(error.contains(expected), "{text}: {error}");
        }
    }
}
