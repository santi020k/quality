//! Machine-readable reports for the offline release commands: `version`, `sync`, `notes`,
//! and `init`. Each one has `schema_version` and `ok`, and nothing else reaches standard
//! output while it is produced.

use std::path::Path;

use anyhow::Result;
use serde::Serialize;

use super::fragments::Change;
use super::plan::Release;
use super::{PlannedRelease, REPORT_SCHEMA_VERSION, ReleaseConfig, Step};

/// A path as the configuration names it, with forward slashes on every platform.
pub(super) fn portable(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub(super) fn print(report: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(report)?);
    Ok(())
}

/// The releases as `quality release status --format json` describes them.
pub(super) fn planned<'a>(
    config: &ReleaseConfig,
    changes: &'a [Change],
    releases: &'a [Release],
) -> Vec<PlannedRelease<'a>> {
    releases
        .iter()
        .map(|release| {
            let next = release.next.to_string();
            PlannedRelease {
                name: &release.name,
                bump: release.level,
                current: release.current.to_string(),
                tag: config.packages[&release.name].tag_for(&next),
                next,
                changes: release
                    .changes
                    .iter()
                    .map(|index| changes[*index].file.as_path())
                    .collect(),
            }
        })
        .collect()
}

/// `quality release version --format json`.
#[derive(Serialize)]
pub(super) struct VersionReport<'a> {
    pub schema_version: u8,
    pub ok: bool,
    pub dry_run: bool,
    pub prerelease: Option<&'a str>,
    pub releases: Vec<PlannedRelease<'a>>,
    /// Files that were updated, or would be in a dry run.
    pub files: Vec<String>,
    /// Change files that were consumed, or would be in a dry run.
    pub removed_changes: Vec<String>,
}

/// `quality release sync --format json`.
#[derive(Serialize)]
pub(super) struct SyncReport {
    pub schema_version: u8,
    pub ok: bool,
    /// Whether `--check` only compared the files.
    pub check: bool,
    /// Files whose copy of a version differs from the package's version.
    pub files: Vec<String>,
    /// Whether those files were written.
    pub updated: bool,
}

/// `quality release notes --format json`.
#[derive(Serialize)]
pub(super) struct NotesReport<'a> {
    pub schema_version: u8,
    pub ok: bool,
    /// The packages that the notes describe, in name order.
    pub packages: &'a [String],
    pub version: &'a str,
    pub notes: &'a str,
    /// The file that `--output` wrote, if any.
    pub output: Option<String>,
}

/// `quality release init --format json`.
#[derive(Serialize)]
pub(super) struct InitReport {
    pub schema_version: u8,
    pub ok: bool,
    pub dry_run: bool,
    /// Whether quality.yml was changed.
    pub written: bool,
    pub file: &'static str,
    /// The YAML of the proposed `release` section.
    pub section: String,
    pub packages: Vec<InitPackage>,
    pub after_version: Vec<String>,
    pub before_publish: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Serialize)]
pub(super) struct InitPackage {
    pub name: String,
    pub version_file: String,
    pub changelog: Option<String>,
    pub tag: Option<String>,
    pub npm: Vec<String>,
}

impl InitReport {
    pub fn new(config: &ReleaseConfig, section: String, dry_run: bool, notes: Vec<String>) -> Self {
        let steps = |steps: &[Step]| {
            steps
                .iter()
                .map(|step| {
                    std::iter::once(step.command.as_str())
                        .chain(step.args.iter().map(String::as_str))
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect()
        };
        Self {
            schema_version: REPORT_SCHEMA_VERSION,
            ok: true,
            dry_run,
            written: !dry_run,
            file: "quality.yml",
            section,
            packages: config
                .packages
                .iter()
                .map(|(name, package)| InitPackage {
                    name: name.clone(),
                    version_file: portable(&package.version.file),
                    changelog: package.changelog.as_deref().map(portable),
                    tag: package.tag.clone(),
                    npm: package.npm.iter().map(|path| portable(path)).collect(),
                })
                .collect(),
            after_version: steps(&config.after_version),
            before_publish: steps(&config.before_publish),
            notes,
        }
    }
}
