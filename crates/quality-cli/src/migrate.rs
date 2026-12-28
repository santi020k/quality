//! `quality migrate`: an audit of what moving a repository from Quality 4 to Quality 5 needs.
//! It reads repository files and runs only the bundled incremental CI planner, which receives
//! the checkout's configuration as data. It never uses the network.
//!
//! The audit is a preview by default. `--write` first applies the conversions that are safe to
//! make automatically, which today is moving a `custom` section into `tasks`, and then audits
//! the result. Nothing else in the repository is written.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Component, Path};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;

use crate::cli::AdoptionFormat;
use crate::config::Config;
use crate::project::Project;
use crate::release::Version;

const TARGET_MAJOR: u64 = 5;
const KNIP_MINIMUM: &str = "5.64.0";
const INCREMENTAL_CONFIG: &str = ".github/incremental-ci.json";
/// Planner and gate scripts that Quality 4 workflows copied or imported.
const PLANNER_SCRIPTS: [&str; 2] = ["incremental-ci.mjs", "test-incremental-ci"];
/// Loads the configuration with the bundled planner's own validation. Exit code 3 means the
/// configuration is invalid; anything else other than 0 means the check itself did not run.
const VALIDATOR: &str = r#"import { loadConfig } from "./incremental-ci.mjs";
let text = "";
process.stdin.setEncoding("utf8");
for await (const chunk of process.stdin) text += chunk;
const { config, graph } = JSON.parse(text);
try {
  loadConfig(config, graph ?? undefined);
} catch (error) {
  process.stdout.write(error instanceof Error ? error.message : String(error));
  process.exitCode = 3;
}
"#;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Ready,
    Review,
    Action,
}

#[derive(Debug, Serialize)]
struct Finding {
    area: &'static str,
    status: Status,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    fix: Option<String>,
}

impl Finding {
    fn ready(area: &'static str, message: impl Into<String>) -> Self {
        Self {
            area,
            status: Status::Ready,
            message: message.into(),
            fix: None,
        }
    }

    fn review(area: &'static str, message: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            area,
            status: Status::Review,
            message: message.into(),
            fix: Some(fix.into()),
        }
    }

    fn action(area: &'static str, message: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            area,
            status: Status::Action,
            message: message.into(),
            fix: Some(fix.into()),
        }
    }
}

/// The version of the JSON report.
const REPORT_SCHEMA_VERSION: u8 = 1;

/// A change `--write` made to the repository.
#[derive(Debug, Serialize)]
struct Written {
    file: &'static str,
    message: String,
}

/// Prints the audit, after applying the safe conversions when `write` is set. Passes when
/// nothing blocks the upgrade.
pub fn run(root: &Path, format: AdoptionFormat, write: bool) -> Result<bool> {
    let written = if write { apply(root)? } else { Vec::new() };
    let findings = audit(root);
    let ready = !findings
        .iter()
        .any(|finding| finding.status == Status::Action);
    match format {
        AdoptionFormat::Json => println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "schema_version": REPORT_SCHEMA_VERSION,
                "ok": ready,
                "dry_run": !write,
                "target_major": TARGET_MAJOR,
                "ready": ready,
                "written": written,
                "findings": findings,
            }))?
        ),
        AdoptionFormat::Pretty => print!("{}", render(&findings, write.then_some(&written[..]))),
    }
    Ok(ready)
}

/// Applies the conversions that keep the configuration exactly as Quality 5 already loads it.
fn apply(root: &Path) -> Result<Vec<Written>> {
    let path = root.join("quality.yml");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("could not read {}", path.display()));
        }
    };
    // A file that does not load, or a layout left for a person, is reported by the audit.
    let Ok(custom::Outcome::Converted {
        text: converted,
        ids,
    }) = custom::convert_at(&text, &path)
    else {
        return Ok(Vec::new());
    };
    anyhow::ensure!(
        !path.is_symlink(),
        "refusing to replace a symbolic link to quality.yml; run `quality migrate --write` where the file lives"
    );
    crate::atomic::write(&path, converted.as_bytes())
        .with_context(|| format!("could not write {}", path.display()))?;
    Ok(vec![Written {
        file: "quality.yml",
        message: format!("Moved `custom` ({}) into `tasks`.", ids.join(", ")),
    }])
}

fn audit(root: &Path) -> Vec<Finding> {
    let mut findings = vec![pin(root)];
    findings.extend(configuration(root));
    findings.push(knip(root));
    let files = workflow_files(root);
    findings.extend(incremental(root, &files));
    findings.extend(hooks(root));
    let target = target_version();
    findings.extend(workflows::audit(&files, &target));
    findings.extend(package::audit(root, &target));
    findings.extend(flags::audit(root, &files));
    findings.push(Finding::review(
        "severity",
        "Quality 5 shows and fails on warnings by default, even when the analyzer exits with 0.",
        "Run `quality check` after upgrading. Use `--fail-level error` to allow warnings or `--strict` to include informational findings.",
    ));
    findings
}

/// The Quality 5 release this binary installs, or the first one when it is older.
fn target_version() -> String {
    let running = env!("CARGO_PKG_VERSION");
    Version::parse(running)
        .ok()
        .filter(|version| version.major >= TARGET_MAJOR)
        .map_or_else(|| format!("{TARGET_MAJOR}.0.0"), |_| running.to_owned())
}

/// Launchers from Quality 4 start the first `quality` on PATH, which may not be the pin.
fn hooks(root: &Path) -> Option<Finding> {
    // An unreadable or invalid quality.yml is reported by the configuration check.
    let config =
        Config::parse_effective(&fs::read_to_string(root.join("quality.yml")).ok()?, root).ok()?;
    let events = crate::hooks::outdated(root, &config)?;
    (!events.is_empty()).then(|| {
        Finding::action(
            "hooks",
            format!(
                "Managed launcher(s) {} were written by an older quality.",
                events.join(", ")
            ),
            "Run `quality hooks install` after upgrading, then `quality hooks status`.",
        )
    })
}

/// The audit as text. `written` is `None` for a preview, and the changes made by `--write`.
fn render(findings: &[Finding], written: Option<&[Written]>) -> String {
    let mut out = match written {
        None => String::from(
            "Quality 5 migration audit (preview: nothing is written; `--write` applies safe conversions)\n\n",
        ),
        Some([]) => String::from("Quality 5 migration audit (nothing needed writing)\n\n"),
        Some(written) => {
            let mut out = String::from("Quality 5 migration audit\n\n");
            for change in written {
                out.push_str(&format!("Updated {}: {}\n", change.file, change.message));
            }
            out.push_str("Review `git diff -- quality.yml` before committing.\n\n");
            out
        }
    };
    for finding in findings {
        let label = match finding.status {
            Status::Ready => "[ready]",
            Status::Review => "[review]",
            Status::Action => "[action]",
        };
        let mut lines = finding.message.lines();
        out.push_str(&format!(
            "{label:<9}{}: {}\n",
            finding.area,
            lines.next().unwrap_or_default()
        ));
        for line in lines {
            out.push_str(&format!("{:9}{line}\n", ""));
        }
        if let Some(fix) = &finding.fix {
            out.push_str(&format!("{:9}-> {fix}\n", ""));
        }
    }
    let count = |status: Status| findings.iter().filter(|f| f.status == status).count();
    let (actions, reviews) = (count(Status::Action), count(Status::Review));
    out.push('\n');
    out.push_str(&match (actions, reviews) {
        (0, 0) => "Ready for Quality 5. Run `quality doctor` and `quality check` after upgrading.\n".to_owned(),
        (0, _) => format!(
            "Nothing blocks the upgrade. Confirm {reviews} review item(s), then run `quality doctor` and `quality check`.\n"
        ),
        _ => format!(
            "{actions} action(s) and {reviews} review item(s) left. Resolve them, then run `quality migrate` again.\n"
        ),
    });
    out
}

fn pin(root: &Path) -> Finding {
    const AREA: &str = "pin";
    match crate::version_pin::read(root) {
        Err(error) => Finding::action(
            AREA,
            format!("{error:#}"),
            "Correct .quality-version first. Quality 5 refuses this pin everywhere, including Git hooks.",
        ),
        Ok(None) => Finding::ready(
            AREA,
            "No .quality-version. Pin the Quality 5 release you install to keep hooks and CI on one version.",
        ),
        Ok(Some((required, version))) if version.major >= TARGET_MAJOR => {
            Finding::ready(AREA, format!(".quality-version pins Quality {required}."))
        }
        Ok(Some((required, _))) => {
            let target = target_version();
            Finding::action(
                AREA,
                format!(".quality-version pins Quality {required}."),
                format!(
                    "Update the pin, Action version and install commands together before running other Quality 5 commands: {}",
                    crate::version_pin::pin_command(&target)
                ),
            )
        }
    }
}

/// quality.yml as a whole, then the deploy revision markers.
fn configuration(root: &Path) -> Vec<Finding> {
    let text = match fs::read_to_string(root.join("quality.yml")) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return vec![Finding::ready(
                "config",
                "No quality.yml. The defaults are valid for Quality 5.",
            )];
        }
        Err(error) => {
            return vec![Finding::action(
                "config",
                format!("could not read quality.yml: {error}"),
                "Make quality.yml readable, then run this again.",
            )];
        }
    };
    let preview = match crate::deploy::migrate::preview(&text) {
        Ok(preview) => preview,
        Err(error) => {
            return vec![Finding::action(
                "config",
                format!("{error:#}"),
                "Fix quality.yml so it parses, then run this again.",
            )];
        }
    };
    let mut findings = Vec::new();
    if preview.manual.is_empty() {
        findings.push(
            match Config::from_text(&preview.text, &root.join("quality.yml")) {
                Ok(_) if preview.targets.is_empty() => {
                    Finding::ready("config", "quality.yml is valid for Quality 5.")
                }
                Ok(_) => Finding::ready(
                    "config",
                    "quality.yml is valid for Quality 5 after the deploy conversion below.",
                ),
                Err(error) => Finding::action(
                    "config",
                    format!("{error:#}"),
                    "Fix this entry in quality.yml. See docs/migrate.md.",
                ),
            },
        );
    } else {
        findings.push(Finding::review(
            "config",
            "The rest of quality.yml is validated after the manual deploy steps below.",
            "Resolve them, then run `quality migrate` again.",
        ));
    }
    findings.extend(legacy_custom(&text, root));
    if preview.targets.is_empty() && preview.manual.is_empty() {
        findings.push(Finding::ready(
            "deploy",
            "No deploy target needs a revision change.",
        ));
    }
    if !preview.targets.is_empty() {
        let names: Vec<String> = preview
            .targets
            .iter()
            .map(|target| format!("`{target}`"))
            .collect();
        findings.push(Finding::action(
            "deploy",
            format!(
                "Deploy target {} writes the revision marker in a shell step.",
                names.join(", ")
            ),
            "Run `quality deploy migrate --write` once no manual deploy step is left, then review `git diff -- quality.yml`.",
        ));
    }
    for reason in preview.manual {
        findings.push(Finding::action(
            "deploy",
            reason,
            "Set `revision_file`, or `external_revision: true` when the platform serves the marker.",
        ));
    }
    findings
}

/// Quality 4 `custom` adapters, which Quality 5 runs as tasks until quality.yml says so.
fn legacy_custom(text: &str, root: &Path) -> Option<Finding> {
    const AREA: &str = "custom";
    // A file that does not load is reported by the configuration check.
    match custom::convert_at(text, &root.join("quality.yml")).ok()? {
        custom::Outcome::Absent => None,
        custom::Outcome::Converted { ids, .. } => Some(Finding::review(
            AREA,
            format!(
                "`custom` is deprecated and will be removed in Quality 6. Adapter(s) {} run as tasks with `file_mode` in Quality 5.",
                ids.join(", ")
            ),
            "Run `quality migrate --write` to move them into `tasks`, then review `git diff -- quality.yml`.",
        )),
        custom::Outcome::Manual { ids, reason } => Some(Finding::review(
            AREA,
            format!(
                "`custom` is deprecated and will be removed in Quality 6. Adapter(s) {} run as tasks with `file_mode` in Quality 5, but {reason}.",
                ids.join(", ")
            ),
            custom::MANUAL_STEPS,
        )),
    }
}

fn knip(root: &Path) -> Finding {
    const AREA: &str = "knip";
    // An unreadable or invalid quality.yml is reported by the configuration check.
    let config = fs::read_to_string(root.join("quality.yml"))
        .ok()
        .and_then(|text| Config::parse_effective(&text, root).ok())
        .unwrap_or_default();
    let settings = config.tools.get("knip");
    if settings.and_then(|settings| settings.enabled) == Some(false) {
        return Finding::ready(AREA, "The Knip adapter is disabled.");
    }
    let used = settings.and_then(|settings| settings.enabled) == Some(true)
        || Project::discover(root).is_ok_and(|project| {
            crate::tools::catalog()
                .iter()
                .any(|tool| tool.id == "knip" && tool.detect(&project))
        });
    if !used {
        return Finding::ready(AREA, "Knip is not used.");
    }
    if settings.is_some_and(|settings| settings.check_args.is_some()) {
        return Finding::ready(
            AREA,
            "Custom `check_args` replace the Knip defaults, so the new reporter does not apply.",
        );
    }
    let workspace = settings
        .and_then(|settings| settings.working_directory.as_deref())
        .map_or_else(|| root.to_path_buf(), |directory| root.join(directory));
    let directories = [workspace.as_path(), root];
    let declared = directories.iter().find_map(|directory| {
        let text = fs::read_to_string(directory.join("package.json")).ok()?;
        let manifest: Value = serde_json::from_str(&text).ok()?;
        ["devDependencies", "dependencies", "optionalDependencies"]
            .iter()
            .find_map(|field| Some(manifest.get(field)?.get("knip")?.as_str()?.to_owned()))
    });
    // pnpm catalogs keep the range in pnpm-workspace.yaml.
    let catalog = declared
        .as_deref()
        .and_then(|spec| spec.strip_prefix("catalog:"))
        .map(str::trim);
    let (source, range) = match catalog {
        Some(name) => (
            match name {
                "" | "default" => "the default pnpm catalog".to_owned(),
                name => format!("the `{name}` pnpm catalog"),
            },
            catalog_range(&directories, name),
        ),
        None => ("package.json".to_owned(), declared.clone()),
    };
    let upgrade = if catalog.is_some() {
        format!(
            "Raise `knip` in {source} in pnpm-workspace.yaml to `^{KNIP_MINIMUM}` or later, then run `pnpm install`."
        )
    } else {
        match install_command(&directories) {
            Some(command) => format!(
                "Upgrade Knip to {KNIP_MINIMUM} or later, for example `{command} knip@^{KNIP_MINIMUM}`."
            ),
            None => format!(
                "Upgrade Knip to {KNIP_MINIMUM} or later with the project's package manager."
            ),
        }
    };
    let installed = directories.iter().find_map(|directory| {
        let text = fs::read_to_string(directory.join("node_modules/knip/package.json")).ok()?;
        let manifest: Value = serde_json::from_str(&text).ok()?;
        Version::parse(manifest.get("version")?.as_str()?).ok()
    });
    if let Some(version) = installed {
        let text = version.to_string();
        return if supports_reporter(&version) {
            Finding::ready(AREA, format!("Knip {text} is installed."))
        } else {
            Finding::action(
                AREA,
                format!(
                    "Knip {text} is installed, but the default adapter needs {KNIP_MINIMUM} or later."
                ),
                upgrade,
            )
        };
    }
    match (declared, range) {
        (Some(_), Some(range)) => match range_supports(&range) {
            Some(true) => Finding::ready(AREA, format!("{source} requires Knip `{range}`.")),
            Some(false) => Finding::action(
                AREA,
                format!(
                    "{source} allows Knip `{range}`, which includes releases older than {KNIP_MINIMUM}."
                ),
                upgrade,
            ),
            None => Finding::review(
                AREA,
                format!("{source} requires Knip `{range}`, which this audit cannot compare."),
                format!(
                    "Install dependencies and run this again, or confirm Knip is {KNIP_MINIMUM} or later."
                ),
            ),
        },
        (Some(spec), None) => Finding::review(
            AREA,
            format!(
                "package.json requires Knip `{spec}`, but {source} has no `knip` entry this audit can read."
            ),
            format!(
                "Install dependencies and run this again, or confirm Knip is {KNIP_MINIMUM} or later."
            ),
        ),
        (None, _) => Finding::review(
            AREA,
            "Knip is configured but not installed in the repository.",
            format!(
                "Install Knip {KNIP_MINIMUM} or later locally, or confirm the version on PATH."
            ),
        ),
    }
}

/// Knip 5.64.0 added the GitHub Actions reporter that the adapter now always requests.
fn supports_reporter(version: &Version) -> bool {
    let core = (version.major, version.minor, version.patch);
    core > (5, 64, 0) || (core == (5, 64, 0) && !version.is_prerelease())
}

/// Whether a dependency range only allows releases with the reporter: `Some(true)` when every
/// `||` alternative starts at the minimum or later, `Some(false)` when every one starts below it,
/// and `None` when an alternative cannot be read or the alternatives disagree.
fn range_supports(range: &str) -> Option<bool> {
    let floors = range
        .split("||")
        .map(|alternative| lowest(alternative).map(|version| supports_reporter(&version)))
        .collect::<Option<Vec<bool>>>()?;
    if floors.iter().all(|&supported| supported) {
        Some(true)
    } else if floors.iter().all(|&supported| !supported) {
        Some(false)
    } else {
        None
    }
}

/// The lowest release a simple dependency range without `||` allows, when it is one.
fn lowest(range: &str) -> Option<Version> {
    let range = range.trim();
    let range = [">=", "^", "~", "="]
        .iter()
        .find_map(|prefix| range.strip_prefix(prefix))
        .unwrap_or(range)
        .trim_start();
    let range = range.strip_prefix('v').unwrap_or(range);
    let first = range.split(char::is_whitespace).next()?;
    Version::parse(first).ok()
}

/// The `knip` range in a pnpm-workspace.yaml catalog. An empty name or `default` is the default
/// catalog, which pnpm accepts as `catalog:` or under `catalogs.default`.
fn catalog_range(directories: &[&Path], name: &str) -> Option<String> {
    directories.iter().find_map(|directory| {
        let text = fs::read_to_string(directory.join("pnpm-workspace.yaml")).ok()?;
        let workspace: Value = yaml_serde::from_str(&text).ok()?;
        let named = |name: &str| {
            workspace
                .get("catalogs")
                .and_then(|catalogs| catalogs.get(name))
                .and_then(|catalog| catalog.get("knip"))
        };
        let entry = match name {
            "" | "default" => workspace
                .get("catalog")
                .and_then(|catalog| catalog.get("knip"))
                .or_else(|| named("default")),
            name => named(name),
        }?;
        Some(entry.as_str()?.to_owned())
    })
}

/// The command that adds a development dependency with the package manager the lockfile names.
fn install_command(directories: &[&Path]) -> Option<&'static str> {
    let has = |file: &str| {
        directories
            .iter()
            .any(|directory| directory.join(file).exists())
    };
    if has("pnpm-lock.yaml") || has("pnpm-workspace.yaml") {
        Some("pnpm add --save-dev")
    } else if has("yarn.lock") {
        Some("yarn add --dev")
    } else if has("bun.lock") || has("bun.lockb") {
        Some("bun add --dev")
    } else if has("package-lock.json") || has("npm-shrinkwrap.json") {
        Some("npm install --save-dev")
    } else {
        None
    }
}

fn incremental(root: &Path, files: &[(String, String)]) -> Vec<Finding> {
    const AREA: &str = "incremental-ci";
    let mut findings = Vec::new();
    let workflows = copied_planner_workflows(files);
    if !workflows.is_empty() {
        findings.push(Finding::action(
            AREA,
            format!("{} run a copied incremental CI script.", workflows.join(", ")),
            "Replace it with `quality ci incremental plan` and `gate`, or the pinned Actions. Node.js 20 or later is required.",
        ));
    }
    let legacy_full = legacy_full_workflows(files);
    if !legacy_full.is_empty() {
        findings.push(Finding::action(
            AREA,
            format!(
                "{} set INCREMENTAL_CI_FULL, which Quality 5 no longer reads; the planner fails while it is enabled.",
                legacy_full.join(", ")
            ),
            "Replace it with `quality ci incremental plan --full`, or the incremental-ci Action's `full: true` input.",
        ));
    }
    let mut configured = false;
    match fs::read_to_string(root.join(INCREMENTAL_CONFIG)) {
        Ok(text) => {
            configured = true;
            findings.push(validate_incremental_at(root, INCREMENTAL_CONFIG, &text));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            configured = true;
            findings.push(Finding::action(
                AREA,
                format!("could not read {INCREMENTAL_CONFIG}: {error}"),
                "Make it readable, then run this again.",
            ));
        }
    }
    for (path, text) in script_configs(root) {
        configured = true;
        findings.push(validate_incremental_at(root, &path, &text));
    }
    if !configured && workflows.is_empty() && legacy_full.is_empty() {
        findings.push(Finding::ready(AREA, "Incremental CI is not configured."));
    }
    findings
}

/// Workflow files as `(repository path, text)`, sorted by path.
fn workflow_files(root: &Path) -> Vec<(String, String)> {
    let Ok(entries) = fs::read_dir(root.join(".github/workflows")) else {
        return Vec::new();
    };
    let mut files: Vec<(String, String)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !(name.ends_with(".yml") || name.ends_with(".yaml")) {
                return None;
            }
            let text = fs::read_to_string(entry.path()).ok()?;
            Some((format!(".github/workflows/{name}"), text))
        })
        .collect();
    files.sort();
    files
}

fn copied_planner_workflows(files: &[(String, String)]) -> Vec<String> {
    files
        .iter()
        .filter(|(_, text)| {
            // Sparse checkouts and path filters can list the bundled planner without running it.
            let Ok(workflow) = yaml_serde::from_str::<Value>(text) else {
                return false;
            };
            let Some(jobs) = workflow["jobs"].as_object() else {
                return false;
            };
            jobs.values()
                .filter_map(|job| job["steps"].as_array())
                .flatten()
                .filter_map(|step| step["run"].as_str())
                .flat_map(str::lines)
                .filter(|line| !line.trim_start().starts_with('#'))
                .any(|line| PLANNER_SCRIPTS.iter().any(|script| line.contains(script)))
        })
        .map(|(path, _)| path.clone())
        .collect()
}

/// `path:line` for each workflow line that enables the removed `INCREMENTAL_CI_FULL` variable,
/// as a YAML `env` entry or a shell assignment. Comments and plain reads are ignored.
fn legacy_full_workflows(files: &[(String, String)]) -> Vec<String> {
    const NAME: &str = "INCREMENTAL_CI_FULL";
    let mut found = Vec::new();
    for (path, text) in files {
        for (number, line) in text.lines().enumerate() {
            // A `#` at the start or after whitespace begins a YAML or shell comment.
            let code = line
                .char_indices()
                .find(|&(index, c)| {
                    c == '#'
                        && line[..index]
                            .chars()
                            .next_back()
                            .is_none_or(char::is_whitespace)
                })
                .map_or(line, |(index, _)| &line[..index]);
            let enabled = code.match_indices(NAME).any(|(index, _)| {
                let before = code[..index].chars().next_back();
                if before.is_some_and(|c| {
                    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '$' | '{')
                }) {
                    return false;
                }
                let rest = code[index + NAME.len()..].trim_start();
                let value = if let Some(value) = rest.strip_prefix(':') {
                    value.trim()
                } else if let Some(value) = rest.strip_prefix('=') {
                    if value.starts_with('=') {
                        return false;
                    }
                    let end = value
                        .find(|c: char| {
                            c.is_whitespace() || matches!(c, '"' | '\'' | ';' | '&' | '|')
                        })
                        .unwrap_or(value.len());
                    &value[..end]
                } else {
                    return false;
                };
                let value = value.trim_matches(|c| c == '"' || c == '\'');
                !(value.is_empty() || value == "false")
            });
            if enabled {
                found.push(format!("{path}:{}", number + 1));
            }
        }
    }
    found
}

/// `scripts/incremental-*.json` files that hold a planner configuration, sorted by path. Other
/// JSON with that name, such as test fixtures without `workflow` and `jobs`, is left alone.
fn script_configs(root: &Path) -> Vec<(String, String)> {
    let Ok(entries) = fs::read_dir(root.join("scripts")) else {
        return Vec::new();
    };
    let mut configs: Vec<(String, String)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !(name.starts_with("incremental-") && name.ends_with(".json")) {
                return None;
            }
            let text = fs::read_to_string(entry.path()).ok()?;
            let value: Value = serde_json::from_str(&text).ok()?;
            let object = value.as_object()?;
            (object.contains_key("workflow") && object.contains_key("jobs"))
                .then(|| (format!("scripts/{name}"), text))
        })
        .collect();
    configs.sort();
    configs
}

/// Steps for Quality 4 fields the planner rejects, so the fix says more than "unknown field".
fn incremental_guidance(config: &Value) -> Vec<&'static str> {
    fn has_key(value: &Value, key: &str) -> bool {
        match value {
            Value::Object(map) => map.contains_key(key) || map.values().any(|v| has_key(v, key)),
            Value::Array(items) => items.iter().any(|v| has_key(v, key)),
            _ => false,
        }
    }
    let mut guidance = Vec::new();
    if has_key(config, "requiredSteps") {
        guidance.push(
            "Remove `requiredSteps`: keep those checks as steps in the workflow's gate job, and set `\"fresh\": true` on a job that must run every time until its migration to `paths` or impact nodes is done.",
        );
    }
    if has_key(config, "workspaceStep") {
        guidance.push(
            "Remove `workspaceStep`: keep workspace setup as an ordinary workflow step, and select work with `steps` that declare `paths`, `node`/`nodes` or `fresh`.",
        );
    }
    let name_and_lanes = config
        .get("jobs")
        .and_then(Value::as_object)
        .is_some_and(|jobs| {
            jobs.values()
                .any(|job| job.get("name").is_some() && job.get("lanes").is_some())
        });
    if name_and_lanes {
        guidance.push(
            "A job with `lanes` cannot set `name`: move each display name to `jobs.<id>.lanes.<lane>.name`, matching the matrix job names in the workflow.",
        );
    }
    guidance
}

#[cfg(test)]
fn validate_incremental(root: &Path, text: &str) -> Finding {
    validate_incremental_at(root, INCREMENTAL_CONFIG, text)
}

fn validate_incremental_at(root: &Path, config_path: &str, text: &str) -> Finding {
    const AREA: &str = "incremental-ci";
    let config: Value = match serde_json::from_str(text) {
        Ok(config) => config,
        Err(error) => {
            return Finding::action(
                AREA,
                format!("{config_path} is not valid JSON: {error}"),
                "Fix the JSON, then run this again.",
            );
        }
    };
    let graph = match config.get("impact") {
        None => Value::Null,
        Some(Value::String(path)) if repository_path(path) => {
            let graph = fs::read_to_string(root.join(path))
                .map_err(|error| error.to_string())
                .and_then(|text| {
                    serde_json::from_str::<Value>(&text).map_err(|error| error.to_string())
                });
            match graph {
                Ok(graph) => graph,
                Err(error) => {
                    return Finding::action(
                        AREA,
                        format!(
                            "{config_path} uses the impact graph `{path}`, which cannot be read: {error}"
                        ),
                        "Point `impact` at the repository's quality-impact.json.",
                    );
                }
            }
        }
        Some(_) => {
            return Finding::action(
                AREA,
                format!("`impact` in {config_path} is not a repository-relative path."),
                "Set it to a path such as `quality-impact.json`.",
            );
        }
    };
    match bundled_planner(&config, &graph) {
        Ok(None) => Finding::ready(
            AREA,
            format!("{config_path} passes the Quality 5 planner's validation."),
        ),
        Ok(Some(problem)) => {
            let mut fix = incremental_guidance(&config).join(" ");
            if !fix.is_empty() {
                fix.push(' ');
            }
            fix.push_str("Follow the incremental CI table in docs/migrate.md, then run `quality ci incremental test`.");
            Finding::action(AREA, format!("{config_path}: {problem}"), fix)
        }
        Err(reason) => Finding::review(
            AREA,
            format!("{config_path}: could not run the bundled planner: {reason}"),
            "Install Node.js 20 or later and run this again.",
        ),
    }
}

/// Mirrors the planner's own rule for impact graph paths.
fn repository_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', '*', '?', '[', ']', ':'])
        && !path.chars().any(char::is_control)
        && Path::new(path)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

/// `Ok(Some(problem))` when the planner rejects the configuration, `Err` when it cannot run.
fn bundled_planner(config: &Value, graph: &Value) -> Result<Option<String>, String> {
    let error = |error: std::io::Error| error.to_string();
    let directory = tempfile::Builder::new()
        .prefix("quality-migrate-")
        .tempdir()
        .map_err(error)?;
    // Node resolves the main module through symlinks (including macOS /var).
    let path = directory.path().canonicalize().map_err(error)?;
    fs::write(
        path.join("incremental-ci.mjs"),
        include_bytes!("../templates/incremental-ci.mjs"),
    )
    .map_err(error)?;
    fs::write(path.join("validate.mjs"), VALIDATOR).map_err(error)?;
    let payload = serde_json::json!({ "config": config, "graph": graph }).to_string();
    // Run outside the checkout, so nothing in it can be loaded as code.
    let mut child = Command::new("node")
        .current_dir(&path)
        .arg(path.join("validate.mjs"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|spawn| {
            if spawn.kind() == ErrorKind::NotFound {
                "Node.js was not found on PATH".to_owned()
            } else {
                spawn.to_string()
            }
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(payload.as_bytes()).map_err(error)?;
    }
    let output = child.wait_with_output().map_err(error)?;
    let problem = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    match output.status.code() {
        Some(0) => Ok(None),
        Some(3) if !problem.is_empty() => Ok(Some(problem)),
        _ => Err(String::from_utf8_lossy(&output.stderr)
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("node exited without a result")
            .to_owned()),
    }
}

mod custom;
mod flags;
mod package;
mod workflows;

#[cfg(test)]
mod tests;
