//! The santi020k stack: which shared tools a repository should use, at which version,
//! and whether it uses them that way.
//!
//! The recommended versions are part of this binary, so the same Quality release gives
//! the same answer everywhere and the check never needs the network.

mod readiness;
mod update;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use yaml_serde::Value;

use crate::cli::{AdoptionFormat, StackCommand};
use crate::project::Project;
use crate::runner::REPORT_SCHEMA_VERSION;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    tools: Vec<Tool>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Tool {
    id: String,
    name: String,
    purpose: String,
    docs: String,
    /// The GitHub repository, which is also how workflows name the tool's Action.
    repository: String,
    #[serde(rename = "use")]
    used_by: UsedBy,
    /// npm packages that share the recommended version. A trailing `*` matches a family.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    packages: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recommended: Option<String>,
    /// The oldest version that works with this Quality release, when one is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    compatible_from: Option<String>,
    /// Exact versions of other packages that the recommended version needs.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    requires: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaced_by: Option<String>,
}

/// Which repositories should have the tool.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum UsedBy {
    Always,
    Astro,
    /// Checked only where a repository already uses it.
    Optional,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct StackPolicy {
    required: BTreeSet<String>,
    exceptions: Vec<Frozen>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Frozen {
    path: String,
    package: String,
    version: String,
    reason: String,
}

impl StackPolicy {
    pub fn validate(&self) -> Result<()> {
        let tools = catalog()?;
        for id in &self.required {
            anyhow::ensure!(
                tools.iter().any(|t| &t.id == id),
                "unknown required stack tool `{id}`"
            );
        }
        let mut seen = BTreeSet::new();
        for pin in &self.exceptions {
            anyhow::ensure!(
                !pin.reason.trim().is_empty()
                    && !pin.package.trim().is_empty()
                    && crate::release::Version::parse(&pin.version).is_ok()
                    && !pin.path.contains(['\\', ':', '*'])
                    && pin
                        .path
                        .split('/')
                        .all(|part| !matches!(part, "" | "." | ".."))
                    && seen.insert((&pin.path, &pin.package, &pin.version)),
                "stack exceptions need a unique manifest path, package, exact semantic version and a reason"
            );
        }
        Ok(())
    }
}

/// From best to worst, so the worst use decides a tool's status.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Current,
    /// Newer than the version this Quality release was tested with.
    Newer,
    /// A branch, a bare commit, or an open range says nothing about the version.
    Unknown,
    Missing,
    Outdated,
    Incompatible,
    Deprecated,
}

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
struct Found {
    #[serde(skip_serializing_if = "Option::is_none")]
    manifest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exception: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    package: Option<String>,
    version: String,
    /// The file to edit.
    source: String,
    status: Status,
}

#[derive(Debug, Serialize)]
struct ToolReport {
    id: String,
    name: String,
    status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    recommended: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    replaced_by: Option<String>,
    found: BTreeSet<Found>,
    /// What is wrong with how the tool is set up.
    issues: Vec<String>,
    /// Why a tool that is not installed as a package still counts as ready.
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

impl ToolReport {
    fn needs_attention(&self) -> bool {
        self.status >= Status::Outdated || !self.issues.is_empty()
    }
}

#[derive(Debug, Serialize)]
struct Summary {
    ready: usize,
    missing: usize,
    unknown: usize,
    needs_attention: usize,
}

#[derive(Debug, Serialize)]
struct StackReport {
    schema_version: u8,
    /// Whether the command succeeded; the same value as `passed`, which stays for existing readers.
    ok: bool,
    quality_version: &'static str,
    root: String,
    passed: bool,
    tools: Vec<ToolReport>,
    summary: Summary,
}

/// Runs a stack command and returns whether the repository passed.
pub fn run(root: &Path, command: StackCommand) -> Result<bool> {
    match command {
        StackCommand::List { format } => {
            print_catalog(&catalog()?, format)?;
            Ok(true)
        }
        StackCommand::Check { format } => {
            let report = inspect(root, &catalog()?)?;
            print_report(&report, format)?;
            Ok(report.passed)
        }
        StackCommand::Update {
            tools,
            dry_run,
            format,
        } => update::run(root, &tools, dry_run, format),
    }
}

fn catalog() -> Result<Vec<Tool>> {
    let mut catalog: Catalog =
        serde_json::from_str(include_str!("stack.json")).context("the stack list is invalid")?;
    for tool in &mut catalog.tools {
        if tool.id == "quality" {
            tool.recommended = Some(env!("CARGO_PKG_VERSION").to_owned());
        }
    }
    Ok(catalog.tools)
}

fn inspect(root: &Path, catalog: &[Tool]) -> Result<StackReport> {
    let repository = Repository::read(root)?;
    let policy = repository.policy()?;
    let mut used = BTreeSet::new();
    let mut tools = Vec::new();
    for tool in catalog {
        let required = policy.required.contains(&tool.id);
        let Some(mut report) = repository.inspect(tool, required) else {
            continue;
        };
        if required && report.status == Status::Missing {
            report
                .issues
                .push(format!("quality.yml requires `{}`", tool.id));
        }
        if !report.found.is_empty() {
            report.found = report
                .found
                .into_iter()
                .map(|mut entry| {
                    for (index, pin) in policy.exceptions.iter().enumerate() {
                        if entry.status == Status::Outdated
                            && entry.package.as_ref() == Some(&pin.package)
                            && entry.version == pin.version
                            && entry.manifest.as_ref().unwrap_or(&entry.source) == &pin.path
                        {
                            entry.exception = Some(pin.reason.clone());
                            used.insert(index);
                        }
                    }
                    entry
                })
                .collect();
            report.status = report
                .found
                .iter()
                .filter(|e| e.exception.is_none())
                .map(|e| e.status)
                .max()
                .unwrap_or(Status::Current);
        }
        tools.push(report);
    }
    for (index, pin) in policy.exceptions.iter().enumerate() {
        anyhow::ensure!(
            used.contains(&index),
            "unused stack exception for {}@{} in {}. Only exact outdated pins can be frozen",
            pin.package,
            pin.version,
            pin.path
        );
    }
    let count =
        |matches: &dyn Fn(&ToolReport) -> bool| tools.iter().filter(|tool| matches(tool)).count();
    let needs_attention = count(&ToolReport::needs_attention);
    let quiet = |status| count(&|tool| tool.status == status && !tool.needs_attention());
    let (missing, unknown) = (quiet(Status::Missing), quiet(Status::Unknown));
    Ok(StackReport {
        schema_version: crate::runner::OK_REPORT_SCHEMA_VERSION,
        ok: needs_attention == 0,
        quality_version: env!("CARGO_PKG_VERSION"),
        root: root.display().to_string(),
        passed: needs_attention == 0,
        summary: Summary {
            ready: tools.len() - needs_attention - missing - unknown,
            missing,
            unknown,
            needs_attention,
        },
        tools,
    })
}

/// A package that a manifest depends on.
#[derive(Debug)]
struct Dependency {
    manifest: String,
    name: String,
    /// The installed version, or the declared one without a lockfile.
    version: String,
    /// What the source says, such as `^7.0.0`.
    declared: String,
    source: String,
    /// The section of package.json, or the catalog of pnpm-workspace.yaml, that declares it.
    group: String,
}

/// Everything the check reads from one repository.
struct Repository {
    /// The `repository` in the root package.json or Cargo.toml, which says whether this is a tool's own source.
    identity: String,
    /// The packages this repository contains.
    names: BTreeSet<String>,
    astro: bool,
    /// Whether the repository has a package.json, which the Node.js tools need.
    node: bool,
    dependencies: Vec<Dependency>,
    /// Packages that a manifest takes from this workspace, such as `workspace:*`.
    workspace_dependencies: Vec<Dependency>,
    scripts: BTreeMap<String, Vec<String>>,
    /// `quality.yml`, or `None` when the repository has none.
    config: Option<Value>,
    config_error: Option<String>,
    quality_pin: Option<String>,
    /// The exact Quality versions that `quality-readiness.json` compares with CI.
    readiness: readiness::Readiness,
    /// Tilde's configuration file, when there is one.
    tilde_config: Option<&'static str>,
    /// Workflow paths and their text.
    workflows: Vec<(String, String)>,
}

impl Repository {
    fn read(root: &Path) -> Result<Self> {
        let project = Project::discover(root)?;
        let mut dependencies = Vec::new();
        let mut workspace_dependencies = Vec::new();
        let mut node = false;
        let mut scripts: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut identity = String::new();
        let mut names = BTreeSet::new();
        let mut locks = Locks::new(root);
        let catalogs = read_yaml(&root.join("pnpm-workspace.yaml"))?.unwrap_or(Value::Null);
        for path in project
            .paths_named("package.json")
            .filter(|path| !is_example(path))
        {
            let text = read(&root.join(path))?.unwrap_or_default();
            let manifest: serde_json::Value = serde_json::from_str(&text)
                .with_context(|| format!("invalid JSON in {}", path.display()))?;
            node = true;
            names.extend(manifest["name"].as_str().map(str::to_owned));
            let directory = path.parent().unwrap_or(Path::new(""));
            if directory.as_os_str().is_empty() {
                let repository = &manifest["repository"];
                identity = repository
                    .as_str()
                    .or_else(|| repository["url"].as_str())
                    .unwrap_or_default()
                    .to_owned();
            }
            for (name, body) in manifest["scripts"].as_object().into_iter().flatten() {
                if let Some(body) = body.as_str() {
                    scripts
                        .entry(name.clone())
                        .or_default()
                        .push(body.to_owned());
                }
            }
            for section in ["dependencies", "devDependencies", "optionalDependencies"] {
                for (name, declared) in manifest[section].as_object().into_iter().flatten() {
                    let Some(declared) = declared.as_str() else {
                        continue;
                    };
                    // A package built in this repository has no version to update.
                    if ["workspace:", "link:", "file:", "portal:"]
                        .iter()
                        .any(|protocol| declared.starts_with(protocol))
                    {
                        workspace_dependencies.push(Dependency {
                            manifest: portable(path),
                            name: name.clone(),
                            version: "workspace".to_owned(),
                            declared: declared.to_owned(),
                            source: portable(path),
                            group: section.to_owned(),
                        });
                        continue;
                    }
                    let from_catalog = declared.strip_prefix("catalog:");
                    let declared = from_catalog
                        .and_then(|catalog| catalog_version(&catalogs, catalog, name))
                        .unwrap_or(declared);
                    let version = locks
                        .version(directory, section, name)?
                        .unwrap_or_else(|| declared.to_owned());
                    if version.starts_with("link:") || version.starts_with("file:") {
                        continue;
                    }
                    let from_catalog = from_catalog.filter(|_| !catalogs.is_null());
                    dependencies.push(Dependency {
                        manifest: portable(path),
                        name: name.clone(),
                        // Preserve ranges without a lockfile so a lower bound never matches
                        // an exception for a single frozen release.
                        version: version.trim_start_matches(['=', 'v']).to_owned(),
                        declared: declared.to_owned(),
                        source: match from_catalog {
                            Some(_) => "pnpm-workspace.yaml".to_owned(),
                            None => portable(path),
                        },
                        group: match from_catalog {
                            Some("") => "default".to_owned(),
                            Some(catalog) => catalog.to_owned(),
                            None => section.to_owned(),
                        },
                    });
                }
            }
        }
        if identity.is_empty() {
            identity = read(&root.join("Cargo.toml"))?
                .and_then(|text| cargo_repository(&text))
                .unwrap_or_default();
        }
        // A `uses` preset runs its command, so the commands it fills in count as configured.
        // So do the tasks, hooks and stack exceptions that an `extends` preset gives.
        let quality_yml = read_yaml(&root.join("quality.yml")).and_then(|config| {
            config
                .map(|config| {
                    let (mut config, _) = crate::extends::resolve(root, config)?;
                    crate::ecosystem_presets::expand(&mut config)?;
                    Ok(config)
                })
                .transpose()
        });
        let (config, config_error) = match quality_yml {
            Ok(config) => (config, None),
            Err(error) => (None, Some(format!("{error:#}"))),
        };
        let mut workflows = Vec::new();
        for path in project.relative_paths() {
            let name = portable(path);
            if name.starts_with(".github/workflows/")
                && (name.ends_with(".yml") || name.ends_with(".yaml"))
            {
                let text = read(&root.join(path))?.unwrap_or_default();
                workflows.push((name, text));
            }
        }
        Ok(Self {
            identity,
            names,
            astro: dependencies.iter().any(|package| package.name == "astro"),
            node,
            dependencies,
            workspace_dependencies,
            scripts,
            config,
            config_error,
            quality_pin: read(&root.join(".quality-version"))?
                .map(|text| text.trim_start_matches('\u{feff}').trim().to_owned()),
            readiness: readiness::Readiness::parse(read(&root.join(readiness::FILE))?.as_deref()),
            tilde_config: ["tilde.toml", ".tilde.toml"]
                .into_iter()
                .find(|name| root.join(name).is_file()),
            workflows,
        })
    }

    fn policy(&self) -> Result<StackPolicy> {
        let policy: StackPolicy = self
            .config
            .as_ref()
            .and_then(|config| config.get("stack"))
            .cloned()
            .map(yaml_serde::from_value)
            .transpose()?
            .unwrap_or_default();
        policy.validate()?;
        Ok(policy)
    }

    /// The tool's report, or `None` when it has nothing to do with this repository.
    fn inspect(&self, tool: &Tool, required: bool) -> Option<ToolReport> {
        // Shown, so that a reader can tell a tool that was considered from one that was not.
        if self.is_source_of(tool) {
            return Some(noted(tool, "source repository; not checked"));
        }
        let mut found = self.find(tool);
        // A package built in this workspace has no version to update.
        if found.is_empty() {
            let workspace: BTreeSet<_> = self
                .workspace_dependencies
                .iter()
                .filter(|package| {
                    tool.packages
                        .iter()
                        .any(|name| matches(name, &package.name))
                })
                .map(|package| package.source.clone())
                .collect();
            if !workspace.is_empty() {
                let sources: Vec<_> = workspace.into_iter().collect();
                return Some(noted(
                    tool,
                    &format!("built in this workspace ({})", sources.join(", ")),
                ));
            }
        }
        let expected = match tool.used_by {
            // Pawl, Commitprompt, OG and Lumen UI are Node.js packages.
            UsedBy::Always => {
                self.node || !["pawl", "commitprompt", "og", "lumen"].contains(&tool.id.as_str())
            }
            UsedBy::Astro => self.astro,
            UsedBy::Optional => false,
        };
        // Quality's own commit check does the job where Commitprompt is not installed.
        if found.is_empty() && tool.id == "commitprompt" && self.checks_commits_with_quality() {
            return Some(noted(tool, "covered by `quality commit check`"));
        }
        // A task or hook may run a tool that no manifest installs, such as a global one.
        if found.is_empty()
            && let Some(source) = self.command_source(tool)
        {
            found.insert(Found {
                manifest: None,
                exception: None,
                package: None,
                version: "unknown".to_owned(),
                source: source.to_owned(),
                status: Status::Unknown,
            });
        }
        if found.is_empty() && !expected && !required {
            return None;
        }
        let issues = self.setup_issues(tool, &found);
        Some(ToolReport {
            id: tool.id.clone(),
            name: tool.name.clone(),
            status: found
                .iter()
                .map(|entry| entry.status)
                .max()
                .unwrap_or(Status::Missing),
            recommended: tool.recommended.clone(),
            replaced_by: tool.replaced_by.clone(),
            found,
            issues,
            note: None,
        })
    }

    /// quality.yml when one of its tasks or hooks runs the tool's command.
    fn command_source(&self, tool: &Tool) -> Option<&'static str> {
        let executable = match tool.id.as_str() {
            "pawl" => "pawl",
            "commitprompt" => "commitprompt",
            "og" => "santi-og",
            "astro-doctor" => "astro-doctor",
            _ => return None,
        };
        let config = self.config.as_ref()?;
        let mut commands = commands(&config["tasks"], |_| true);
        for hook in config["hooks"]
            .as_mapping()
            .into_iter()
            .flat_map(|hooks| hooks.values())
        {
            commands.extend(commands_of(&hook["steps"]));
        }
        commands
            .iter()
            .any(|command| command.split_whitespace().any(|word| word == executable))
            .then_some("quality.yml")
    }

    /// A tool's own repository builds the version that others install.
    fn is_source_of(&self, tool: &Tool) -> bool {
        self.identity
            .split_once(&tool.repository)
            .is_some_and(|(_, rest)| rest.is_empty() || rest.starts_with(['.', '/', '#']))
            || tool
                .packages
                .iter()
                .any(|pattern| self.names.iter().any(|name| matches(pattern, name)))
    }

    fn find(&self, tool: &Tool) -> BTreeSet<Found> {
        let entry = |package: Option<&str>, version: &str, source: &str| Found {
            manifest: None,
            exception: None,
            package: package.map(str::to_owned),
            version: version.to_owned(),
            source: source.to_owned(),
            status: classify(tool, version.trim_start_matches(['^', '~'])),
        };
        let mut found: BTreeSet<_> = self
            .dependencies
            .iter()
            .filter(|package| {
                tool.packages
                    .iter()
                    .any(|name| matches(name, &package.name))
            })
            .map(|package| Found {
                manifest: (package.source != package.manifest).then(|| package.manifest.clone()),
                ..entry(Some(&package.name), &package.version, &package.source)
            })
            .collect();
        if tool.id == "quality"
            && let Some(pin) = &self.quality_pin
        {
            found.insert(entry(None, pin, ".quality-version"));
        }
        if tool.id == "quality" {
            for pin in &self.readiness.pins {
                // An exact pin such as `5.1` names `5.1.0`, not every 5.1 release.
                found.insert(Found {
                    status: classify(tool, &readiness::exact(&pin.version)),
                    ..entry(None, &pin.version, readiness::FILE)
                });
            }
        }
        for (path, text) in &self.workflows {
            for version in workflow_versions(&tool.repository, text) {
                found.insert(entry(None, &version, path));
            }
        }
        // A local Tilde has no version in the repository, but it is still in use.
        if tool.id == "tilde"
            && found.is_empty()
            && let Some(source) = self.tilde_source()
        {
            found.insert(entry(None, "unknown", source));
        }
        found
    }

    /// The file that shows that Quality runs Tilde.
    fn tilde_source(&self) -> Option<&'static str> {
        let config = self.config.as_ref();
        let enabled = config.and_then(|config| config["tools"]["tilde"]["enabled"].as_bool());
        let in_task = config.is_some_and(|config| {
            commands(&config["tasks"], |_| true)
                .iter()
                .any(|command| command.split_whitespace().any(|word| word == "tilde"))
        });
        if enabled == Some(true) || in_task {
            return Some("quality.yml");
        }
        // Quality turns the adapter on when it finds this file.
        self.tilde_config.filter(|_| enabled.is_none())
    }

    fn checks_commits_with_quality(&self) -> bool {
        self.config.as_ref().is_some_and(|config| {
            commands(&config["hooks"]["commit-msg"]["steps"], |_| true)
                .iter()
                .any(|command| command.contains("quality commit check"))
        })
    }

    fn setup_issues(&self, tool: &Tool, found: &BTreeSet<Found>) -> Vec<String> {
        let mut issues = Vec::new();
        if tool.id == "quality" {
            if let Some(error) = &self.config_error {
                issues.push(error.clone());
            } else if self.config.is_none() {
                issues.push("There is no quality.yml. Run `quality init`.".to_owned());
            }
            if let Some(problem) = &self.readiness.problem {
                issues.push(format!("{problem}, so its Quality version is unknown."));
            }
            return issues;
        }
        let Some(config) = self.config.as_ref().filter(|_| !found.is_empty()) else {
            return issues;
        };
        match tool.id.as_str() {
            "pawl" => {
                let required = commands(&config["tasks"], |task| {
                    task["required"].as_bool() != Some(false)
                });
                if !self.may_run(required, "pawl") {
                    issues.push("No required task in quality.yml runs Pawl.".to_owned());
                }
            }
            "commitprompt" => {
                let steps = commands(&config["hooks"]["commit-msg"]["steps"], |_| true);
                // Quality can check the messages that Commitprompt helps to write.
                let checked = self.may_run(steps.clone(), "commitprompt")
                    || self.may_run(steps, "quality commit check");
                if !checked {
                    issues.push(
                        "The commit-msg hook in quality.yml does not run Commitprompt.".to_owned(),
                    );
                }
            }
            "og" => {
                let disabled = config["tools"]["santi-og"]["enabled"].as_bool() == Some(false);
                if disabled && !self.may_run(self.automation(config), "santi-og") {
                    issues.push(
                        "The santi-og check is disabled in quality.yml, and nothing else runs it."
                            .to_owned(),
                    );
                }
            }
            "astro-doctor" => {
                // The ESLint plugin runs through ESLint, so only the command needs a caller.
                let installed = self
                    .dependencies
                    .iter()
                    .any(|package| package.name == "@santi020k/astro-doctor");
                if installed && !self.may_run(self.automation(config), "astro-doctor") {
                    issues.push(
                        "No quality.yml task, hook, or workflow runs astro-doctor.".to_owned(),
                    );
                }
            }
            _ => {}
        }
        // Another version of the tool has its own requirements.
        if found.iter().all(|entry| entry.status == Status::Current) {
            for (name, version) in &tool.requires {
                let wrong: BTreeSet<_> = self
                    .dependencies
                    .iter()
                    .filter(|package| package.name == *name && package.version != *version)
                    .map(|package| format!("{} in {}", package.version, package.source))
                    .collect();
                for other in wrong {
                    issues.push(format!(
                        "{} needs {name} {version}, not {other}.",
                        tool.name
                    ));
                }
            }
        }
        issues
    }

    /// Every command that runs without a person: tasks, hooks, and workflows.
    fn automation(&self, config: &Value) -> Vec<String> {
        let mut all = commands(&config["tasks"], |_| true);
        for hook in config["hooks"]
            .as_mapping()
            .into_iter()
            .flat_map(|hooks| hooks.values())
        {
            all.extend(commands(&hook["steps"], |_| true));
        }
        all.extend(self.workflows.iter().map(|(_, text)| {
            text.lines()
                .filter(|line| !line.trim_start().starts_with('#'))
                .collect::<Vec<_>>()
                .join("\n")
        }));
        all
    }

    /// Whether a command runs the tool, directly or through package scripts. A command that
    /// runs a script file may do anything, so it counts: a guess is not worth a false alarm.
    fn may_run(&self, mut pending: Vec<String>, tool: &str) -> bool {
        let mut visited = BTreeSet::new();
        while let Some(command) = pending.pop() {
            if command.contains(tool) || runs_script_file(&command) {
                return true;
            }
            for name in called_scripts(&command) {
                let prefix = name.strip_suffix('*');
                for (script, bodies) in &self.scripts {
                    let called = prefix.map_or(script == name, |prefix| script.starts_with(prefix));
                    if called && visited.insert(script.clone()) {
                        pending.extend(bodies.iter().cloned());
                    }
                }
            }
        }
        false
    }
}

/// The `repository` of a Cargo package or workspace.
fn cargo_repository(manifest: &str) -> Option<String> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN
        .get_or_init(|| {
            Regex::new(r#"(?m)^repository\s*=\s*["']([^"']+)["']"#)
                .expect("valid Cargo repository regular expression")
        })
        .captures(manifest)
        .map(|captures| captures[1].to_owned())
}

fn runs_script_file(command: &str) -> bool {
    const EXTENSIONS: [&str; 9] = [
        ".bash", ".cjs", ".cts", ".js", ".mjs", ".mts", ".py", ".sh", ".ts",
    ];
    command.split_whitespace().any(|word| {
        let word = word.trim_matches(['"', '\'', '(', ')', ';']);
        EXTENSIONS.iter().any(|extension| word.ends_with(extension))
    })
}

/// Words that a package manager or script runner may take as a script name.
fn called_scripts(command: &str) -> impl Iterator<Item = &str> {
    const RUNNERS: [&str; 8] = [
        "npm",
        "pnpm",
        "yarn",
        "bun",
        "turbo",
        "run-s",
        "run-p",
        "npm-run-all",
    ];
    command.split(['&', '|', ';', '\n']).flat_map(|segment| {
        segment
            .split_whitespace()
            .map(|word| word.trim_matches(['"', '\'', '(', ')', '\\']))
            .skip_while(|word| !RUNNERS.contains(word))
            .skip(1)
    })
}

/// A tool that counts as ready without a version to compare.
fn noted(tool: &Tool, note: &str) -> ToolReport {
    ToolReport {
        id: tool.id.clone(),
        name: tool.name.clone(),
        status: Status::Current,
        recommended: tool.recommended.clone(),
        replaced_by: tool.replaced_by.clone(),
        found: BTreeSet::new(),
        issues: Vec::new(),
        note: Some(note.to_owned()),
    }
}

fn commands_of(entries: &Value) -> Vec<String> {
    commands(entries, |_| true)
}

/// The command lines of a mapping or list of tasks, hook steps, or similar entries.
fn commands(entries: &Value, include: impl Fn(&Value) -> bool) -> Vec<String> {
    let entries: Vec<&Value> = match entries {
        Value::Mapping(entries) => entries.values().collect(),
        Value::Sequence(entries) => entries.iter().collect(),
        _ => Vec::new(),
    };
    entries
        .into_iter()
        .filter(|entry| include(entry))
        .map(|entry| {
            let args = entry["args"].as_sequence();
            std::iter::once(&entry["command"])
                .chain(args.into_iter().flatten())
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

/// Versions of a repository's Actions, reusable workflows, and installer in a workflow.
/// A commit takes its version from the comment beside it, such as `# v2.1.0`.
fn workflow_versions(repository: &str, text: &str) -> BTreeSet<String> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        Regex::new(
            r##"(?m)^\s*(?:-\s*)?uses:\s*['"]?(?P<action>[\w.-]+/[\w.-]+)(?:/[^@\s'"]*)?@(?P<ref>[^\s'"#]+)['"]?(?:[ \t]+#[ \t]*(?P<comment>\S+))?|^[^#\n]*/(?P<installer>[\w.-]+/[\w.-]+)/v(?P<installed>\d[^/\s]*)/install\.sh"##,
        )
        .expect("valid workflow reference regular expression")
    });
    pattern
        .captures_iter(text)
        .filter_map(|captures| {
            let part = |name| captures.name(name).map(|part| part.as_str());
            if part("installer") == Some(repository) {
                return part("installed").map(str::to_owned);
            }
            if part("action") != Some(repository) {
                return None;
            }
            let reference = part("ref")?;
            let version = [Some(reference), part("comment")]
                .into_iter()
                .flatten()
                .find(|text| numbers(text).is_some())
                .unwrap_or(reference);
            Some(version.trim_start_matches('v').to_owned())
        })
        .collect()
}

fn matches(pattern: &str, name: &str) -> bool {
    pattern
        .strip_suffix('*')
        .map_or(pattern == name, |prefix| name.starts_with(prefix))
}

fn classify(tool: &Tool, version: &str) -> Status {
    if tool.replaced_by.is_some() {
        return Status::Deprecated;
    }
    let Some(recommended) = &tool.recommended else {
        return Status::Unknown;
    };
    let older_than = |other: &str| precedes(version, other);
    match older_than(recommended) {
        None => Status::Unknown,
        Some(true) => match &tool.compatible_from {
            Some(minimum) if older_than(minimum) == Some(true) => Status::Incompatible,
            _ => Status::Outdated,
        },
        Some(false) if precedes(recommended, version) == Some(true) => Status::Newer,
        Some(false) => Status::Current,
    }
}

/// Whether one version comes before another. A moving tag such as `v4` stands for the
/// newest release it can name, so only the numbers that both versions have count.
fn precedes(version: &str, other: &str) -> Option<bool> {
    let (version, version_is_prerelease) = numbers(version)?;
    let (other, other_is_prerelease) = numbers(other)?;
    let shared = version.len().min(other.len());
    Some(match version[..shared].cmp(&other[..shared]) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Equal => version_is_prerelease && !other_is_prerelease,
        std::cmp::Ordering::Greater => false,
    })
}

/// One to three version numbers, and whether a prerelease follows them.
fn numbers(text: &str) -> Option<(Vec<u64>, bool)> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let captures = PATTERN
        .get_or_init(|| {
            Regex::new(r"^v?(\d{1,9})(?:\.(\d{1,9}))?(?:\.(\d{1,9}))?(-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$")
                .expect("valid version regular expression")
        })
        .captures(text)?;
    let numbers = (1..=3)
        .filter_map(|index| captures.get(index)?.as_str().parse().ok())
        .collect();
    Some((numbers, captures.get(4).is_some()))
}

/// Installed versions from the lockfile nearest to each package.
struct Locks {
    root: PathBuf,
    files: HashMap<PathBuf, Option<Lock>>,
}

enum Lock {
    /// The `importers` section of each document. pnpm keeps its own tools in an earlier one.
    Pnpm(Vec<Value>),
    Npm(serde_json::Value),
}

impl Locks {
    fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
            files: HashMap::new(),
        }
    }

    fn version(&mut self, package: &Path, section: &str, name: &str) -> Result<Option<String>> {
        for directory in package.ancestors() {
            if !self.files.contains_key(directory) {
                let lock = Lock::read(&self.root.join(directory))?;
                self.files.insert(directory.to_owned(), lock);
            }
            if let Some(Some(lock)) = self.files.get(directory) {
                let importer = portable(package.strip_prefix(directory).unwrap_or(package));
                return Ok(lock.version(&importer, section, name));
            }
        }
        Ok(None)
    }
}

impl Lock {
    fn read(directory: &Path) -> Result<Option<Self>> {
        let path = directory.join("pnpm-lock.yaml");
        if let Some(text) = read(&path)? {
            // Only this section names direct dependencies, and the rest can be very large.
            let mut sections = Vec::new();
            let mut section: Option<String> = None;
            for line in text.lines().chain(std::iter::once("end:")) {
                if line.starts_with("importers:") {
                    section = Some(String::new());
                } else if !line.is_empty() && !line.starts_with(' ') {
                    sections.extend(section.take());
                }
                if let Some(section) = &mut section {
                    section.push_str(line);
                    section.push('\n');
                }
            }
            return sections
                .iter()
                .map(|section| yaml_serde::from_str(section))
                .collect::<Result<_, _>>()
                .map(|sections| Some(Self::Pnpm(sections)))
                .with_context(|| format!("invalid lockfile {}", path.display()));
        }
        let path = directory.join("package-lock.json");
        read(&path)?
            .map(|text| serde_json::from_str(&text).map(Self::Npm))
            .transpose()
            .with_context(|| format!("invalid lockfile {}", path.display()))
    }

    fn version(&self, importer: &str, section: &str, name: &str) -> Option<String> {
        match self {
            Self::Pnpm(sections) => {
                let importer = if importer.is_empty() { "." } else { importer };
                sections.iter().find_map(|document| {
                    let version =
                        document["importers"][importer][section][name]["version"].as_str()?;
                    // Peer dependencies follow in parentheses.
                    Some(version.split('(').next().unwrap_or(version).to_owned())
                })
            }
            Self::Npm(lock) => [
                format!("{importer}/node_modules/{name}"),
                format!("node_modules/{name}"),
            ]
            .iter()
            .find_map(|path| lock["packages"][path.as_str()]["version"].as_str())
            .map(str::to_owned),
        }
    }
}

/// The version that pnpm's `catalog:` protocol names.
fn catalog_version<'a>(workspace: &'a Value, catalog: &str, name: &str) -> Option<&'a str> {
    let named = &workspace["catalogs"][if catalog.is_empty() {
        "default"
    } else {
        catalog
    }][name];
    let default = matches!(catalog, "" | "default").then(|| &workspace["catalog"][name]);
    default.and_then(Value::as_str).or_else(|| named.as_str())
}

/// Fixtures and templates show versions that the repository itself does not use.
fn is_example(path: &Path) -> bool {
    path.components().any(|component| {
        let name = component.as_os_str().to_string_lossy();
        // Hidden directories hold caches and nested checkouts, such as agent worktrees.
        name.starts_with('.')
            || matches!(
                name.as_ref(),
                "__fixtures__"
                    | "dist"
                    | "example"
                    | "examples"
                    | "fixture"
                    | "fixtures"
                    | "playground"
                    | "template"
                    | "templates"
            )
    })
}

fn portable(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn read(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
    }
}

fn read_yaml(path: &Path) -> Result<Option<Value>> {
    read(path)?
        .map(|text| yaml_serde::from_str(&text))
        .transpose()
        .with_context(|| format!("invalid YAML in {}", path.display()))
}

fn print_catalog(tools: &[Tool], format: AdoptionFormat) -> Result<()> {
    match format {
        AdoptionFormat::Json => println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "schema_version": REPORT_SCHEMA_VERSION,
                "quality_version": env!("CARGO_PKG_VERSION"),
                "tools": tools,
            }))?
        ),
        AdoptionFormat::Pretty => {
            let style = crate::term::terminal().style;
            for tool in tools {
                let version = tool.recommended.as_deref().unwrap_or("replaced");
                println!(
                    "{} {} {}",
                    crate::term::pad(&style.bold(&tool.name), 26),
                    crate::term::pad(version, 9),
                    style.dim(&tool.purpose)
                );
            }
        }
    }
    Ok(())
}

fn print_report(report: &StackReport, format: AdoptionFormat) -> Result<()> {
    if matches!(format, AdoptionFormat::Json) {
        println!("{}", serde_json::to_string_pretty(report)?);
        return Ok(());
    }
    let term = crate::term::terminal();
    let (style, symbols) = (term.style, term.symbols);
    println!("Stack: {}", report.root);
    println!();
    for tool in &report.tools {
        let mark = if tool.needs_attention() {
            style.red(symbols.cross)
        } else if tool.status == Status::Missing {
            style.dim(symbols.skip)
        } else if tool.status == Status::Unknown {
            style.yellow(symbols.warning)
        } else {
            style.accent(symbols.tick)
        };
        println!(
            "  {mark} {} {}",
            crate::term::pad(&tool.name, 26),
            summary_line(tool)
        );
        for detail in details(tool) {
            println!("      {detail}");
        }
    }
    println!();
    println!(
        "{} ready, {} need attention, {} not used, {} unknown",
        report.summary.ready,
        report.summary.needs_attention,
        report.summary.missing,
        report.summary.unknown
    );
    Ok(())
}

fn summary_line(tool: &ToolReport) -> String {
    if let Some(note) = &tool.note {
        return note.clone();
    }
    let recommended = tool.recommended.as_deref().unwrap_or_default();
    match tool.status {
        Status::Current => recommended.to_owned(),
        Status::Newer => format!("newer than the tested {recommended}"),
        Status::Unknown => format!("version unknown; {recommended} is recommended"),
        Status::Missing => format!("not used; {recommended} is recommended"),
        Status::Outdated => format!("update to {recommended}"),
        Status::Incompatible => format!("incompatible; update to {recommended}"),
        Status::Deprecated => format!(
            "deprecated; replace it with {}",
            tool.replaced_by.as_deref().unwrap_or_default()
        ),
    }
}

/// Each place to edit, then each setup problem. Long lists are cut short, since the JSON
/// report has them all.
fn details(tool: &ToolReport) -> Vec<String> {
    const SHOWN: usize = 4;
    let places: Vec<_> = tool
        .found
        .iter()
        .filter(|entry| entry.status != Status::Current)
        .map(|entry| {
            let package = entry.package.as_deref().unwrap_or(&tool.name);
            let path = entry
                .manifest
                .as_ref()
                .map(|m| format!(" ({m})"))
                .unwrap_or_default();
            let reason = entry
                .exception
                .as_ref()
                .map(|r| format!(" frozen: {r}"))
                .unwrap_or_default();
            format!(
                "{package} {} in {}{path}{reason}",
                entry.version, entry.source
            )
        })
        .collect();
    let mut lines: Vec<_> = places.iter().take(SHOWN).cloned().collect();
    if places.len() > SHOWN {
        lines.push(format!("and {} more", places.len() - SHOWN));
    }
    lines.extend(tool.issues.iter().cloned());
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(id: &str) -> Tool {
        catalog()
            .unwrap()
            .into_iter()
            .find(|tool| tool.id == id)
            .unwrap()
    }

    #[test]
    fn the_catalog_agrees_with_itself_and_with_the_presets() {
        let tools = catalog().unwrap();
        let ids: BTreeSet<_> = tools.iter().map(|tool| tool.id.as_str()).collect();
        assert_eq!(ids.len(), tools.len());
        for tool in &tools {
            assert_ne!(
                tool.recommended.is_some(),
                tool.replaced_by.is_some(),
                "{} is either recommended or replaced",
                tool.id
            );
            for version in [&tool.recommended, &tool.compatible_from]
                .into_iter()
                .flatten()
            {
                assert!(numbers(version).is_some(), "{}: {version}", tool.id);
            }
            if let Some(replacement) = &tool.replaced_by {
                assert!(ids.contains(replacement.as_str()));
            }
        }
        let pawl = tool("pawl");
        assert_eq!(
            pawl.recommended.as_deref(),
            Some(crate::presets::PAWL_VERSION)
        );
        assert_eq!(
            pawl.requires["@biomejs/biome"],
            crate::presets::BIOME_VERSION
        );
        let tilde = crate::presets::TILDE_VERSION;
        assert_eq!(tool("tilde").recommended.as_deref(), Some(tilde));
        let hint = crate::tools::catalog()
            .into_iter()
            .find(|tool| tool.id == "tilde")
            .unwrap()
            .install_hint;
        assert!(hint.contains(&format!("--tag v{tilde} ")), "{hint}");
    }

    #[test]
    fn versions_are_classified_against_the_recommendation() {
        let mut pawl = tool("pawl");
        pawl.recommended = Some("1.0.0".to_owned());
        pawl.compatible_from = Some("1.0.0".to_owned());
        for (version, status) in [
            ("1.0.0", Status::Current),
            ("1", Status::Current),
            ("1.0.0-rc.1", Status::Incompatible),
            ("0.9.0", Status::Incompatible),
            ("1.0.1", Status::Newer),
            ("2.0.0", Status::Newer),
            ("main", Status::Unknown),
            (">=1.0.0", Status::Unknown),
        ] {
            assert_eq!(classify(&pawl, version), status, "{version}");
        }
        // Without a known minimum, an older version is only outdated.
        assert_eq!(classify(&tool("og"), "0.1.0"), Status::Outdated);
        assert_eq!(
            classify(&tool("eslint-config"), "9.9.9"),
            Status::Deprecated
        );
    }

    #[test]
    fn workflow_references_name_their_version() {
        let commit = "a".repeat(40);
        let text = format!(
            "steps:
  - uses: santi020k/quality@{commit} # v2.1.0
  - uses: \"santi020k/quality/actions/setup-pnpm@v3\"
    uses: santi020k/quality/.github/workflows/reusable-pnpm-ci.yml@main
  # - uses: santi020k/quality@v1.0.0
  - uses: santi020k/quality-other@v9.0.0
  - run: curl https://raw.githubusercontent.com/santi020k/tilde/v0.1.0/install.sh | sh
"
        );
        let versions = |repository| {
            workflow_versions(repository, &text)
                .into_iter()
                .collect::<Vec<_>>()
        };
        assert_eq!(versions("santi020k/quality"), ["2.1.0", "3", "main"]);
        assert_eq!(versions("santi020k/tilde"), ["0.1.0"]);
    }

    #[test]
    fn only_words_after_a_runner_are_scripts() {
        let names = |command| called_scripts(command).collect::<Vec<_>>();
        assert_eq!(names("quality doctor"), Vec::<&str>::new());
        assert_eq!(names("pnpm run lint && quality doctor"), ["run", "lint"]);
        assert!(runs_script_file("node scripts/check.mjs --ci"));
        assert!(!runs_script_file("pnpm run check"));
    }
}
