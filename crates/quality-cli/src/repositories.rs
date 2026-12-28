mod action_pins;
mod suggestions;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Serialize;

use crate::cli::{AdoptionFormat, AuditFailureCondition, RepositoriesCommand};
use crate::config::{self, Config};
use crate::project::Project;
use crate::{runner, tools};

#[derive(Debug, Serialize)]
struct AdoptionReport {
    schema_version: u8,
    parent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    action_target: Option<String>,
    repositories: Vec<RepositoryEntry>,
    summary: AdoptionSummary,
}

#[derive(Debug, Serialize)]
struct RepositoryEntry {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    action_pins: Option<BTreeSet<action_pins::ActionPin>>,
    /// Why this repository's workflows could not be compared.
    #[serde(skip_serializing_if = "Option::is_none")]
    action_pins_error: Option<String>,
    configured: bool,
    created: bool,
    status: &'static str,
    detected_adapters: Vec<String>,
    generated_tasks: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    config_improvements: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    adopted_presets: Vec<String>,
    doctor_errors: usize,
    missing_toolchains: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Default, Serialize)]
struct AdoptionSummary {
    total: usize,
    with_improvements: usize,
    configured: usize,
    needs_configuration: usize,
    invalid: usize,
    missing_toolchains: usize,
    created: usize,
}

pub fn run(parent: &Path, command: RepositoriesCommand) -> Result<bool> {
    let (apply, dry_run, format, fail_on, action_target) = match command {
        RepositoriesCommand::Duplicates { format } => {
            return duplicates(parent, format).map(|()| true);
        }
        RepositoriesCommand::Audit {
            format,
            fail_on,
            action_target,
        } => (false, true, format, fail_on, action_target),
        RepositoriesCommand::Apply { dry_run, format } => (true, dry_run, format, Vec::new(), None),
    };
    let report = inspect(parent, apply, dry_run, action_target)?;
    let failed = audit_failed(&report, &fail_on);
    print_report(&report, !failed, format)?;
    Ok(!failed)
}

fn audit_failed(report: &AdoptionReport, fail_on: &[AuditFailureCondition]) -> bool {
    fail_on.iter().any(|condition| match condition {
        AuditFailureCondition::Invalid => report.summary.invalid > 0,
        AuditFailureCondition::MissingConfiguration => report.summary.needs_configuration > 0,
        AuditFailureCondition::MissingToolchain => report.summary.missing_toolchains > 0,
    })
}

fn inspect(
    parent: &Path,
    apply: bool,
    dry_run: bool,
    action_target: Option<String>,
) -> Result<AdoptionReport> {
    let repositories = repository_roots(parent)?;
    let mut entries = Vec::with_capacity(repositories.len());
    for root in repositories {
        let mut entry = inspect_one(parent, &root, apply, dry_run);
        if let Some(target) = &action_target {
            // One unreadable workflow must not hide every other repository's audit.
            match action_pins::inspect(&root, target) {
                Ok(pins) => entry.action_pins = Some(pins),
                Err(error) => entry.action_pins_error = Some(format!("{error:#}")),
            }
        }
        entries.push(entry);
    }
    let summary = AdoptionSummary {
        total: entries.len(),
        with_improvements: entries
            .iter()
            .filter(|entry| !entry.config_improvements.is_empty())
            .count(),
        configured: entries.iter().filter(|entry| entry.configured).count(),
        needs_configuration: entries
            .iter()
            .filter(|entry| entry.status == "needs_configuration")
            .count(),
        invalid: entries
            .iter()
            .filter(|entry| entry.status == "invalid")
            .count(),
        missing_toolchains: entries
            .iter()
            .filter(|entry| entry.status == "missing_toolchains")
            .count(),
        created: entries.iter().filter(|entry| entry.created).count(),
    };
    Ok(AdoptionReport {
        schema_version: runner::OK_REPORT_SCHEMA_VERSION,
        parent: parent.display().to_string(),
        action_target,
        repositories: entries,
        summary,
    })
}

fn inspect_one(parent: &Path, root: &Path, apply: bool, dry_run: bool) -> RepositoryEntry {
    let relative = root.strip_prefix(parent).unwrap_or(root);
    let path = if relative.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        relative.display().to_string()
    };
    let project = match Project::discover(root) {
        Ok(project) => project,
        Err(error) => return invalid_entry(path, error.to_string()),
    };
    let detected_adapters = tools::catalog()
        .into_iter()
        .filter(|tool| tool.detect(&project))
        .map(|tool| tool.id.to_owned())
        .collect();
    let generated = config::initial_text(&project)
        .ok()
        .and_then(|text| Config::parse_yaml(&text).ok());
    let generated_tasks = generated
        .as_ref()
        .map(|config| config.tasks.keys().cloned().collect())
        .unwrap_or_default();
    let config_path = root.join("quality.yml");
    let initially_configured = config_path.exists();
    let mut created = false;
    if apply && !initially_configured && !dry_run {
        if let Err(error) = config::write_initial(&config_path, &project, false) {
            return invalid_entry(path, error.to_string());
        }
        created = true;
    }
    let configured = initially_configured || created;
    if !configured {
        return RepositoryEntry {
            action_pins: None,
            action_pins_error: None,
            path,
            configured: false,
            created: false,
            status: "needs_configuration",
            detected_adapters,
            generated_tasks,
            config_improvements: Vec::new(),
            adopted_presets: Vec::new(),
            doctor_errors: 0,
            missing_toolchains: Vec::new(),
            error: None,
        };
    }
    let config = match Config::load_or_default(root) {
        Ok(config) => config,
        Err(error) => {
            return invalid_entry_with_detection(
                path,
                created,
                detected_adapters,
                generated_tasks,
                error.to_string(),
            );
        }
    };
    let doctor = runner::doctor(&project, &config);
    let missing_toolchains = doctor
        .tools
        .iter()
        .filter(|entry| entry.check_enabled && entry.required && !entry.available)
        .map(|entry| entry.tool.clone())
        .collect::<Vec<_>>();
    let doctor_errors = missing_toolchains.len();
    RepositoryEntry {
        action_pins: None,
        action_pins_error: None,
        path,
        configured: true,
        created,
        status: if doctor_errors == 0 {
            "ready"
        } else {
            "missing_toolchains"
        },
        detected_adapters,
        generated_tasks,
        config_improvements: doctor.config_improvements,
        adopted_presets: config
            .presets
            .tasks
            .values()
            .chain(config.presets.hook_steps.values())
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(str::to_owned)
            .collect(),
        doctor_errors,
        missing_toolchains,
        error: None,
    }
}

/// Advisory only. Never copy shell arguments or workflow contents into a report.
pub(crate) fn workflow_improvements(root: &Path, config: &Config) -> Vec<String> {
    let mut suggestions = Vec::new();
    if let Some(deploy) = &config.deploy {
        for (id, target) in &deploy.targets {
            if target.revision_file.is_none()
                && !target.external_revision
                && target.steps.iter().any(|step| {
                    matches!(step.command.as_str(), "sh" | "bash")
                        && step.args.iter().any(|arg| {
                            arg.contains("QUALITY_DEPLOY_REVISION")
                                && arg.contains('>')
                                && arg.contains(".json")
                        })
                })
            {
                suggestions.push(format!("Review deploy.targets.{id} for revision_file."));
            }
        }
    }
    if root.join("quality-impact.json").is_file()
        && fs::read_to_string(root.join(".github/incremental-ci.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .is_some_and(|policy| {
                policy.get("impact").is_none()
                    && policy["jobs"]
                        .as_object()
                        .is_some_and(|jobs| jobs.values().any(|job| job["paths"].is_array()))
            })
    {
        suggestions
            .push("Review incremental CI job paths for reuse of quality-impact.json.".to_owned());
    }
    suggestions
}

fn invalid_entry(path: String, error: String) -> RepositoryEntry {
    invalid_entry_with_detection(path, false, Vec::new(), Vec::new(), error)
}

fn invalid_entry_with_detection(
    path: String,
    created: bool,
    detected_adapters: Vec<String>,
    generated_tasks: Vec<String>,
    error: String,
) -> RepositoryEntry {
    RepositoryEntry {
        action_pins: None,
        action_pins_error: None,
        path,
        configured: true,
        created,
        status: "invalid",
        detected_adapters,
        generated_tasks,
        config_improvements: Vec::new(),
        adopted_presets: Vec::new(),
        doctor_errors: 0,
        missing_toolchains: Vec::new(),
        error: Some(error),
    }
}

/// Group by exact bytes. The output contains locations and counts only.
fn duplicates(parent: &Path, format: AdoptionFormat) -> Result<()> {
    use std::collections::BTreeMap;
    #[derive(Serialize)]
    struct Group {
        kind: &'static str,
        lines: usize,
        locations: Vec<String>,
    }
    let mut suggestions = Vec::new();
    let mut groups: BTreeMap<(&str, String), BTreeMap<String, Vec<String>>> = BTreeMap::new();
    for root in repository_roots(parent)? {
        let repo = root.strip_prefix(parent)?.display().to_string();
        let project = Project::discover(&root)?;
        for path in project.relative_paths() {
            let kind = if path.ends_with("package.json") {
                "package script"
            } else if path.starts_with(".github/workflows") {
                "workflow"
            } else if path.iter().any(|v| v == "scripts")
                && matches!(
                    path.extension().and_then(|v| v.to_str()),
                    Some("js" | "cjs" | "mjs" | "ts" | "py" | "sh" | "ps1" | "rb")
                )
            {
                "script file"
            } else {
                continue;
            };
            let source = root.join(path);
            let meta = source.symlink_metadata()?;
            if !meta.is_file() || meta.len() > 1024 * 1024 {
                continue;
            }
            let text = std::fs::read_to_string(&source)
                .with_context(|| format!("cannot read {}", source.display()))?;
            for replacement in suggestions::candidates(kind, &text) {
                suggestions.push(suggestions::Suggestion {
                    location: format!("{repo}/{}", path.display()),
                    replacement,
                });
            }
            let mut add = |body: &str, suffix: &str| {
                if !body.trim().is_empty() {
                    groups
                        .entry((kind, body.to_owned()))
                        .or_default()
                        .entry(repo.clone())
                        .or_default()
                        .push(format!("{repo}/{}{suffix}", path.display()));
                }
            };
            if kind == "package script" {
                let Ok(manifest) = serde_json::from_str::<serde_json::Value>(&text) else {
                    continue;
                };
                for (name, script) in manifest["scripts"].as_object().into_iter().flatten() {
                    if let Some(body) = script.as_str() {
                        add(body, &format!("#{name}"));
                    }
                }
            } else {
                add(&text, "");
            }
        }
    }
    suggestions.sort_by(|a, b| a.location.cmp(&b.location));
    let mut duplicates: Vec<_> = groups
        .into_iter()
        .filter(|(_, repos)| repos.len() > 1)
        .map(|((kind, body), repos)| Group {
            kind,
            lines: body.lines().count(),
            locations: repos.into_values().flatten().collect(),
        })
        .collect();
    duplicates.sort_by_key(|g| {
        (
            std::cmp::Reverse(g.lines * (g.locations.len() - 1)),
            g.locations[0].clone(),
        )
    });
    match format {
        AdoptionFormat::Json => println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({"schema_version":1,"groups":duplicates,"suggestions":suggestions})
            )?
        ),
        AdoptionFormat::Pretty => {
            for suggestion in suggestions {
                println!(
                    "{}: consider {}",
                    suggestion.location, suggestion.replacement
                );
            }
            for group in duplicates {
                println!(
                    "{} ({} lines each) {}",
                    group.kind,
                    group.lines,
                    group.locations.join(", ")
                );
            }
        }
    }
    Ok(())
}

fn repository_roots(parent: &Path) -> Result<Vec<PathBuf>> {
    let mut roots = fs::read_dir(parent)
        .with_context(|| format!("could not read {}", parent.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| !path.is_symlink() && path.is_dir() && path.join(".git").exists())
        .collect::<Vec<_>>();
    roots.sort();
    if roots.is_empty() && parent.join(".git").exists() {
        roots.push(parent.to_path_buf());
    }
    Ok(roots)
}

/// `ok` is false exactly when a `--fail-on` condition holds and the command exits with status 1.
fn print_report(report: &AdoptionReport, ok: bool, format: AdoptionFormat) -> Result<()> {
    match format {
        AdoptionFormat::Json => println!(
            "{}",
            serde_json::to_string_pretty(&crate::output::Outcome::new(ok, report))?
        ),
        AdoptionFormat::Pretty => {
            println!("Repositories: {}", report.parent);
            println!();
            if let Some(target) = &report.action_target {
                println!("Quality Action target: {target}");
            }
            let term = crate::term::terminal();
            for entry in &report.repositories {
                let marker = term.mark(match entry.status {
                    "ready" => crate::term::Mark::Pass,
                    "needs_configuration" => crate::term::Mark::Skip,
                    _ => crate::term::Mark::Warn,
                });
                // A person reads words; pipes keep the status IDs the JSON report uses.
                let status = if term.rich {
                    term.style.dim(&entry.status.replace('_', " "))
                } else {
                    entry.status.to_owned()
                };
                let created = if entry.created {
                    " (created quality.yml)"
                } else {
                    ""
                };
                println!("  {marker} {:<24} {status}{created}", entry.path);
                if !entry.adopted_presets.is_empty() {
                    println!("    presets: {}", entry.adopted_presets.join(", "));
                }
                for suggestion in &entry.config_improvements {
                    println!("    {suggestion}");
                }
                if let Some(pins) = &entry.action_pins {
                    for pin in pins {
                        let status = if pin.needs_update {
                            "update"
                        } else {
                            "current"
                        };
                        println!(
                            "    {status}: {}@{} in {}",
                            pin.action, pin.current_ref, pin.workflow
                        );
                    }
                }
                if let Some(error) = &entry.action_pins_error {
                    println!("    action pins: {error}");
                }
                if let Some(error) = &entry.error {
                    println!("    {error}");
                }
                if !entry.missing_toolchains.is_empty() {
                    println!("    missing: {}", entry.missing_toolchains.join(", "));
                }
            }
            if report.summary.with_improvements > 0 {
                println!(
                    "{} repositories have configuration improvements.",
                    report.summary.with_improvements
                );
            }
            println!();
            println!(
                "{} repositories: {} configured, {} need configuration, {} missing toolchains, {} invalid, {} created",
                report.summary.total,
                report.summary.configured,
                report.summary.needs_configuration,
                report.summary.missing_toolchains,
                report.summary.invalid,
                report.summary.created,
            );
        }
    }
    Ok(())
}
