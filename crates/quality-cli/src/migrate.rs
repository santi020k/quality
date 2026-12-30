//! `quality migrate`: an audit of what moving a repository to the next major release needs.
//! Quality 5 audits the move from Quality 4 to 5, and Quality 6 or its preview
//! (`QUALITY_PREVIEW_V6=1`) audits the move to 6. It reads repository files and runs only the
//! bundled incremental CI planner, which receives the checkout's configuration as data. It
//! never uses the network.
//!
//! The audit is a preview by default. `--write` first applies the conversions that are safe to
//! make automatically, and then audits the result. They all edit quality.yml in place: a deploy
//! step that writes the revision marker becomes `revision_file`, a `custom` section moves into
//! `tasks`, and a deprecated Way alias in `extends` becomes `@santi020k/way@1`. Legacy input is
//! read the same way on every release, so Quality 6 converts what it refuses to run. The
//! conversions are written together or not at all: if any part is left for a person, or the
//! result would not load to the same configuration without legacy settings, nothing is
//! written. Nothing else in the repository is written.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Component, Path};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;

use crate::cli::AdoptionFormat;
use crate::config::{Config, Legacy};
use crate::project::Project;
use crate::release::Version;

/// The major release the audit prepares for: 6 under Quality 6 or its preview, otherwise 5.
fn target_major(v6: bool) -> u64 {
    if v6 { 6 } else { 5 }
}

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

/// What `--write` did. `refused` explains why nothing was written although a conversion was due.
#[derive(Debug, Default)]
struct Applied {
    written: Vec<Written>,
    refused: Option<String>,
}

/// Prints the audit, after applying the safe conversions when `write` is set. Passes when
/// nothing blocks the upgrade and a requested write was not refused.
pub fn run(root: &Path, format: AdoptionFormat, write: bool) -> Result<bool> {
    run_for(root, format, write, target_major(crate::v6()))
}

fn run_for(root: &Path, format: AdoptionFormat, write: bool, major: u64) -> Result<bool> {
    let applied = if write {
        apply(root)?
    } else {
        Applied::default()
    };
    let mut findings = audit(root, major);
    // Keep the v1 report contract: every unsuccessful migration has a blocking
    // finding, and `ok` and `ready` always agree.
    if let Some(reason) = &applied.refused {
        findings.push(Finding::action(
            "config",
            format!("No changes written. {reason}"),
            "Resolve the manual conversions in quality.yml, then rerun `quality migrate --write`.",
        ));
    }
    let ready = !findings
        .iter()
        .any(|finding| finding.status == Status::Action);
    match format {
        AdoptionFormat::Json => {
            let report = serde_json::json!({
                "schema_version": REPORT_SCHEMA_VERSION,
                "ok": ready,
                "dry_run": !write,
                "target_major": major,
                "ready": ready,
                "written": applied.written,
                "findings": findings,
            });
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        AdoptionFormat::Pretty => {
            print!("{}", render(&findings, write.then_some(&applied), major));
        }
    }
    Ok(ready)
}

/// Everything `--write` converts in quality.yml, planned without writing anything.
struct Plan {
    /// The text after every conversion below that is safe on its own.
    text: String,
    /// Deploy targets whose shell step that writes the revision marker becomes `revision_file`.
    deploy: crate::deploy::migrate::Preview,
    custom: custom::Outcome,
    way: way::Outcome,
}

impl Plan {
    /// The conversions left for a person, by name.
    fn manual(&self) -> Vec<String> {
        let mut manual: Vec<String> = self.deploy.manual.clone();
        if let custom::Outcome::Manual { ids, .. } = &self.custom {
            manual.push(if ids.is_empty() {
                "empty `custom` section".to_owned()
            } else {
                format!("`custom` ({})", ids.join(", "))
            });
        }
        if let way::Outcome::Manual { from, .. } = &self.way {
            manual.push(format!("`extends: {from}`"));
        }
        manual
    }

    /// Whether anything in quality.yml still needs converting.
    fn pending(&self) -> bool {
        !self.deploy.targets.is_empty()
            || !self.deploy.manual.is_empty()
            || self.custom != custom::Outcome::Absent
            || self.way != way::Outcome::Absent
    }
}

/// Plans each conversion on the result of the one before. Legacy settings are read without
/// the running release's rejection, so the plan is the same under Quality 5 and 6. An error
/// means quality.yml is not YAML.
fn plan(text: &str, path: &Path) -> Result<Plan> {
    let deploy = crate::deploy::migrate::preview(text)?;
    let mut current = deploy.text.clone();
    let custom = match custom::convert_at(&current, path) {
        Ok(outcome) => outcome,
        // The configuration check reports why it does not load; `custom` is still named here,
        // because Quality 6 refuses it either way.
        Err(_) => match custom::ids(&current) {
            Some(ids) if !ids.is_empty() => custom::Outcome::Manual {
                ids,
                reason: "the rest of quality.yml must load first".to_owned(),
            },
            _ => custom::Outcome::Absent,
        },
    };
    if let custom::Outcome::Converted { text, .. } = &custom {
        current.clone_from(text);
    }
    let way = way::convert(&current)?;
    if let way::Outcome::Converted { text, .. } = &way {
        current.clone_from(text);
    }
    Ok(Plan {
        text: current,
        deploy,
        custom,
        way,
    })
}

/// Checks that the planned text loads without any legacy setting, as Quality 6 requires, to
/// exactly the configuration that the deploy conversion intends. The `custom` and `extends`
/// conversions must not change what runs.
fn verify(plan: &Plan, path: &Path) -> Result<(), String> {
    let load = |text: &str, legacy: Legacy| {
        Config::from_text_with(text, path, legacy)
            .and_then(|config| serde_json::to_value(config).map_err(anyhow::Error::from))
    };
    let mut expected = load(&plan.deploy.text, Legacy::Accept)
        .map_err(|error| format!("quality.yml does not load: {error:#}"))?;
    if matches!(plan.way, way::Outcome::Converted { .. })
        && let Some(object) = expected.as_object_mut()
    {
        object.insert(
            "extends".to_owned(),
            Value::String(crate::extends::CANONICAL_WAY.to_owned()),
        );
    }
    let actual = load(&plan.text, Legacy::Reject).map_err(|error| {
        format!("the converted quality.yml would still need a legacy setting: {error:#}")
    })?;
    if actual != expected {
        let mut paths = Vec::new();
        crate::extends::differences(&expected, &actual, "", &mut paths);
        return Err(format!(
            "the converted quality.yml would not keep the same configuration at {}",
            paths.join(", ")
        ));
    }
    Ok(())
}

/// Applies every planned conversion in one write, or none of them.
fn apply(root: &Path) -> Result<Applied> {
    let path = root.join("quality.yml");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Applied::default()),
        Err(error) => {
            return Err(error).with_context(|| format!("could not read {}", path.display()));
        }
    };
    // A file that does not parse is reported by the audit.
    let Ok(plan) = plan(&text, &path) else {
        return Ok(Applied::default());
    };
    if !plan.pending() {
        return Ok(Applied::default());
    }
    let manual = plan.manual();
    if !manual.is_empty() {
        return Ok(Applied {
            written: Vec::new(),
            refused: Some(format!(
                "Convert these entries by hand first to avoid a partially migrated quality.yml: {}.",
                manual.join(", ")
            )),
        });
    }
    if let Err(reason) = verify(&plan, &path) {
        return Ok(Applied {
            written: Vec::new(),
            refused: Some(reason),
        });
    }
    anyhow::ensure!(
        !path.is_symlink(),
        "refusing to replace a symbolic link to quality.yml; run `quality migrate --write` where the file lives"
    );
    crate::atomic::write(&path, plan.text.as_bytes())
        .with_context(|| format!("could not write {}", path.display()))?;
    let mut written = Vec::new();
    if !plan.deploy.targets.is_empty() {
        let names: Vec<String> = plan
            .deploy
            .targets
            .iter()
            .map(|target| format!("`{target}`"))
            .collect();
        written.push(Written {
            file: "quality.yml",
            message: format!(
                "Set `revision_file` for deploy target {} and removed the shell step that wrote the marker.",
                names.join(", ")
            ),
        });
    }
    if let custom::Outcome::Converted { ids, .. } = &plan.custom {
        written.push(Written {
            file: "quality.yml",
            message: format!(
                "Moved `custom` ({}) into `tasks` with the same IDs.",
                ids.join(", ")
            ),
        });
    }
    if let way::Outcome::Converted { from, .. } = &plan.way {
        written.push(Written {
            file: "quality.yml",
            message: format!(
                "Replaced `extends: {from}` with `extends: \"{}\"`, the same bundled Way v1 policy.",
                crate::extends::CANONICAL_WAY
            ),
        });
    }
    Ok(Applied {
        written,
        refused: None,
    })
}

fn audit(root: &Path, major: u64) -> Vec<Finding> {
    let mut findings = vec![pin(root, major)];
    findings.extend(configuration(root, major));
    findings.push(knip(root));
    let files = workflow_files(root);
    findings.extend(incremental(root, &files));
    findings.extend(hooks(root));
    let target = target_version(major);
    findings.extend(workflows::audit(&files, &target, major));
    findings.extend(package::audit(root, &target, major));
    findings.extend(flags::audit(root, &files, major));
    // A Quality 5 change in behavior, not something to repeat for later majors.
    if major == 5 {
        findings.push(Finding::review(
            "severity",
            "Quality 5 shows and fails on warnings by default, even when the analyzer exits with 0.",
            "Run `quality check` after upgrading. Use `--fail-level error` to allow warnings or `--strict` to include informational findings.",
        ));
    }
    findings
}

/// The release of the target major that this binary installs, or the first one when it is older.
fn target_version(major: u64) -> String {
    let running = env!("CARGO_PKG_VERSION");
    Version::parse(running)
        .ok()
        .filter(|version| version.major >= major)
        .map_or_else(|| format!("{major}.0.0"), |_| running.to_owned())
}

/// Launchers from Quality 4 start the first `quality` on PATH, which may not be the pin.
fn hooks(root: &Path) -> Option<Finding> {
    // An unreadable or invalid quality.yml is reported by the configuration check.
    let path = root.join("quality.yml");
    let text = fs::read_to_string(&path).ok()?;
    let config = Config::from_text_with(&text, &path, Legacy::Accept).ok()?;
    let config = crate::workflow::with_repository_hooks(root, config).ok()?;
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

/// The audit as text. `applied` is `None` for a preview, and what `--write` did otherwise.
fn render(findings: &[Finding], applied: Option<&Applied>, major: u64) -> String {
    let title = format!("Quality {major} migration audit");
    let mut out = match applied {
        None => {
            format!("{title} (preview: nothing is written; `--write` applies safe conversions)\n\n")
        }
        Some(Applied {
            refused: Some(_), ..
        }) => format!("{title}\n\nNo changes written.\n\n"),
        Some(Applied { written, .. }) if written.is_empty() => {
            format!("{title} (nothing needed writing)\n\n")
        }
        Some(Applied { written, .. }) => {
            let mut out = format!("{title}\n\n");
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
        (0, 0) => format!("Ready for Quality {major}. Run `quality doctor` and `quality check` after upgrading.\n"),
        (0, _) => format!(
            "Nothing blocks the upgrade. Confirm {reviews} review item(s), then run `quality doctor` and `quality check`.\n"
        ),
        _ => format!(
            "{actions} action(s) and {reviews} review item(s) left. Resolve them, then run `quality migrate` again.\n"
        ),
    });
    out
}

fn pin(root: &Path, major: u64) -> Finding {
    const AREA: &str = "pin";
    match crate::version_pin::read(root) {
        Err(error) => Finding::action(
            AREA,
            format!("{error:#}"),
            format!(
                "Correct .quality-version first. Quality {major} refuses this pin everywhere, including Git hooks."
            ),
        ),
        Ok(None) => Finding::ready(
            AREA,
            format!(
                "No .quality-version. Pin the Quality {major} release you install to keep hooks and CI on one version."
            ),
        ),
        Ok(Some((required, version))) if version.major >= major => {
            Finding::ready(AREA, format!(".quality-version pins Quality {required}."))
        }
        Ok(Some((required, _))) => {
            let target = target_version(major);
            Finding::action(
                AREA,
                format!(".quality-version pins Quality {required}."),
                format!(
                    "Update the pin, Action version and install commands together before running other Quality {major} commands: {}",
                    crate::version_pin::pin_command(&target)
                ),
            )
        }
    }
}

/// quality.yml as a whole, then each conversion that `--write` makes.
fn configuration(root: &Path, major: u64) -> Vec<Finding> {
    let path = root.join("quality.yml");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return vec![Finding::ready(
                "config",
                format!("No quality.yml. The defaults are valid for Quality {major}."),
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
    let plan = match plan(&text, &path) {
        Ok(plan) => plan,
        Err(error) => {
            return vec![Finding::action(
                "config",
                format!("{error:#}"),
                "Fix quality.yml so it parses, then run this again.",
            )];
        }
    };
    let v6 = major >= 6;
    let mut findings = Vec::new();
    if plan.deploy.manual.is_empty() {
        // Legacy settings are reported below; this checks everything else.
        findings.push(
            match Config::from_text_with(&plan.text, &path, Legacy::Accept) {
                Ok(_) if !plan.pending() => Finding::ready(
                    "config",
                    format!("quality.yml is valid for Quality {major}."),
                ),
                Ok(_) => Finding::ready(
                    "config",
                    format!(
                        "quality.yml is valid for Quality {major} after the conversions below."
                    ),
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
    findings.extend(legacy_custom(&plan.custom, v6));
    findings.extend(legacy_way(&plan.way, v6));
    if plan.deploy.targets.is_empty() && plan.deploy.manual.is_empty() {
        findings.push(Finding::ready(
            "deploy",
            "No deploy target needs a revision change.",
        ));
    }
    if !plan.deploy.targets.is_empty() {
        let names: Vec<String> = plan
            .deploy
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
            "Run `quality migrate --write` to set `revision_file` once no manual step is left, then review `git diff -- quality.yml`.",
        ));
    }
    for reason in &plan.deploy.manual {
        findings.push(Finding::action(
            "deploy",
            reason.clone(),
            "Set `revision_file`, or `external_revision: true` when the platform serves the marker.",
        ));
    }
    findings
}

/// A finding that Quality 5 asks to review and that blocks Quality 6, which refuses it.
fn legacy(area: &'static str, v6: bool, message: String, fix: impl Into<String>) -> Finding {
    if v6 {
        Finding::action(area, message, fix)
    } else {
        Finding::review(area, message, fix)
    }
}

/// Quality 4 `custom` adapters, which Quality 5 runs as tasks and Quality 6 refuses.
fn legacy_custom(outcome: &custom::Outcome, v6: bool) -> Option<Finding> {
    const AREA: &str = "custom";
    let (ids, reason) = match outcome {
        custom::Outcome::Absent => return None,
        custom::Outcome::Converted { ids, .. } => (ids, None),
        custom::Outcome::Manual { ids, reason } => (ids, Some(reason)),
    };
    if ids.is_empty() {
        return Some(legacy(
            AREA,
            v6,
            "Quality 6 refuses even an empty `custom` section.".to_owned(),
            "Remove the empty `custom` section from quality.yml.",
        ));
    }
    let ids = ids.join(", ");
    let mut message = if v6 {
        format!(
            "Quality 6 removed `custom` and refuses quality.yml until adapter(s) {ids} move into `tasks`."
        )
    } else {
        format!(
            "`custom` is deprecated and will be removed in Quality 6. Adapter(s) {ids} run as tasks with `file_mode` in Quality 5."
        )
    };
    Some(match reason {
        None => legacy(
            AREA,
            v6,
            message,
            "Run `quality migrate --write` to move them into `tasks` with the same IDs, then review `git diff -- quality.yml`.",
        ),
        Some(reason) => {
            message.push_str(&format!(" They cannot be moved automatically: {reason}."));
            legacy(AREA, v6, message, custom::MANUAL_STEPS)
        }
    })
}

/// A deprecated Way alias in `extends`, which Quality 5 resolves and Quality 6 refuses.
fn legacy_way(outcome: &way::Outcome, v6: bool) -> Option<Finding> {
    const AREA: &str = "extends";
    let (from, reason) = match outcome {
        way::Outcome::Absent => return None,
        way::Outcome::Converted { from, .. } => (from, None),
        way::Outcome::Manual { from, reason } => (from, Some(reason)),
    };
    let canonical = crate::extends::CANONICAL_WAY;
    let mut message = if v6 {
        format!(
            "Quality 6 refuses `extends: {from}`, a removed alias of the bundled Way v1 policy, instead of resolving it to another preset."
        )
    } else {
        format!(
            "`extends: {from}` is a deprecated alias of the bundled Way v1 policy and will be removed in Quality 6."
        )
    };
    Some(match reason {
        None => legacy(
            AREA,
            v6,
            message,
            format!(
                "Run `quality migrate --write` to write `extends: \"{canonical}\"`, which loads the same policy, then review `git diff -- quality.yml`."
            ),
        ),
        Some(reason) => {
            message.push_str(&format!(" It cannot be replaced automatically: {reason}."));
            legacy(AREA, v6, message, way::manual_steps(from))
        }
    })
}

fn knip(root: &Path) -> Finding {
    const AREA: &str = "knip";
    // An unreadable or invalid quality.yml is reported by the configuration check.
    let config = fs::read_to_string(root.join("quality.yml"))
        .ok()
        .and_then(|text| Config::parse_effective_with(&text, root, Legacy::Accept).ok())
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
        Ok(None) if config["baseFromRunName"] == true => Finding::review(
            AREA,
            format!("{config_path} uses `baseFromRunName`, deprecated in Quality 6."),
            "Switch to `baseFromPlanStep` and add the matching `Record PR base` workflow step together. See docs/incremental-ci.md.",
        ),
        Ok(None) => Finding::ready(
            AREA,
            format!("{config_path} passes the bundled planner's validation."),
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
mod way;
mod workflows;

#[cfg(test)]
mod tests;
