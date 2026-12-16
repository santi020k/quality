//! Offline release preparation: verify, synchronize, and describe one version.
//!
//! These commands never read credentials, use the network, or change Git state.
//! Choosing versions stays with the repository's versioning tool, and publishing
//! stays with its workflows.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::cli::{CiOutputFormat, ReleaseCommand};

const REPORT_SCHEMA_VERSION: u8 = 1;
const DEFAULT_POINTER: &str = "/version";
const VERSION_PLACEHOLDER: &str = "{version}";
const CHANGESET_DIRECTORY: &str = ".changeset";

/// The `release` section of quality.yml.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseConfig {
    /// The only source of the released version.
    version: VersionLocation,
    /// Files that must carry the same version.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sync: Vec<VersionLocation>,
    #[serde(default = "default_tag")]
    tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    changelog: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    require_consumed_changesets: bool,
}

/// One version string inside a JSON or text file.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct VersionLocation {
    file: PathBuf,
    /// JSON Pointer to the version. Defaults to `/version`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pointer: Option<String>,
    /// Regular expression whose only capture group is the version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pattern: Option<String>,
}

fn default_tag() -> String {
    format!("v{VERSION_PLACEHOLDER}")
}

impl ReleaseConfig {
    pub fn validate(&self) -> Result<()> {
        self.version.validate()?;
        for location in &self.sync {
            location.validate()?;
        }
        if self.tag.matches(VERSION_PLACEHOLDER).count() != 1
            || self
                .tag
                .chars()
                .any(|character| character.is_whitespace() || character.is_control())
        {
            anyhow::bail!(
                "release.tag must contain `{VERSION_PLACEHOLDER}` exactly once and no whitespace"
            );
        }
        if let Some(changelog) = &self.changelog {
            validate_path(changelog)?;
        }
        Ok(())
    }

    fn tag_for(&self, version: &str) -> String {
        self.tag.replace(VERSION_PLACEHOLDER, version)
    }
}

impl VersionLocation {
    fn validate(&self) -> Result<()> {
        validate_path(&self.file)?;
        if self.pointer.is_some() && self.pattern.is_some() {
            anyhow::bail!(
                "release entry for `{}` must use either `pointer` or `pattern`, not both",
                self.file.display()
            );
        }
        if let Some(pointer) = self
            .pointer
            .as_ref()
            .filter(|pointer| !pointer.starts_with('/'))
        {
            anyhow::bail!(
                "release pointer `{pointer}` for `{}` must start with `/`",
                self.file.display()
            );
        }
        if let Some(pattern) = &self.pattern {
            self.compile(pattern)?;
        }
        Ok(())
    }

    fn compile(&self, pattern: &str) -> Result<Regex> {
        let expression = RegexBuilder::new(pattern)
            .multi_line(true)
            .crlf(true)
            .build()
            .with_context(|| format!("invalid release pattern for `{}`", self.file.display()))?;
        if expression.captures_len() != 2 {
            anyhow::bail!(
                "release pattern for `{}` must have exactly one capture group",
                self.file.display()
            );
        }
        Ok(expression)
    }

    fn find(&self, text: &str) -> Result<Found> {
        match &self.pattern {
            Some(pattern) => self.find_pattern(text, pattern),
            None => find_pointer(text, self.pointer.as_deref().unwrap_or(DEFAULT_POINTER))
                .with_context(|| {
                    format!("could not read the version from {}", self.file.display())
                }),
        }
    }

    fn find_pattern(&self, text: &str, pattern: &str) -> Result<Found> {
        let expression = self.compile(pattern)?;
        let mut matches = expression.captures_iter(text);
        let (Some(captures), None) = (matches.next(), matches.next()) else {
            anyhow::bail!(
                "release pattern for `{}` must match exactly once, but matched {} times",
                self.file.display(),
                expression.captures_iter(text).count()
            );
        };
        let version = captures.get(1).with_context(|| {
            format!(
                "release pattern for `{}` matched without capturing a version",
                self.file.display()
            )
        })?;
        Ok(Found {
            value: version.as_str().to_owned(),
            range: version.range(),
            quoted: false,
        })
    }
}

/// A version and the bytes that hold it.
#[derive(Debug)]
struct Found {
    value: String,
    range: Range<usize>,
    /// The range is a complete JSON string, including its quotes.
    quoted: bool,
}

impl Found {
    fn replace(&self, text: &str, version: &str) -> Result<String> {
        let replacement = if self.quoted {
            serde_json::to_string(version)?
        } else {
            version.to_owned()
        };
        let mut updated = text.to_owned();
        updated.replace_range(self.range.clone(), &replacement);
        Ok(updated)
    }
}

fn validate_path(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty()
        || !path
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
    {
        anyhow::bail!(
            "release path `{}` must be relative and stay inside the repository",
            path.display()
        );
    }
    Ok(())
}

/// Locates a JSON string without rewriting the document, so its formatting
/// and key order survive a replacement.
fn find_pointer(text: &str, pointer: &str) -> Result<Found> {
    let mut current: &RawValue =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).context("invalid JSON")?;
    for token in pointer.split('/').skip(1) {
        let token = token.replace("~1", "/").replace("~0", "~");
        let next = match current.get().as_bytes().first() {
            Some(b'{') => {
                serde_json::from_str::<HashMap<String, &RawValue>>(current.get())?.remove(&token)
            }
            Some(b'[') => match token.parse::<usize>() {
                Ok(index) => serde_json::from_str::<Vec<&RawValue>>(current.get())?
                    .get(index)
                    .copied(),
                Err(_) => None,
            },
            _ => None,
        };
        current = next.with_context(|| format!("no value at JSON pointer `{pointer}`"))?;
    }
    let value = serde_json::from_str(current.get())
        .with_context(|| format!("the value at JSON pointer `{pointer}` is not a string"))?;
    // `RawValue` borrows from `text`, so the distance between them is its offset.
    let start = current.get().as_ptr() as usize - text.as_ptr() as usize;
    Ok(Found {
        value,
        range: start..start + current.get().len(),
        quoted: true,
    })
}

/// Resolves links so a configured path cannot read or write outside the repository.
fn resolve(root: &Path, path: &Path) -> Result<PathBuf> {
    let resolved = root
        .join(path)
        .canonicalize()
        .with_context(|| format!("could not read {}", path.display()))?;
    if !resolved.starts_with(root) {
        anyhow::bail!(
            "release path `{}` resolves outside the repository",
            path.display()
        );
    }
    Ok(resolved)
}

fn read(root: &Path, path: &Path) -> Result<String> {
    fs::read_to_string(resolve(root, path)?)
        .with_context(|| format!("could not read {}", path.display()))
}

fn source_version(root: &Path, config: &ReleaseConfig) -> Result<String> {
    let text = read(root, &config.version.file)?;
    Ok(config.version.find(&text)?.value)
}

fn is_semver(version: &str) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN
        .get_or_init(|| {
            Regex::new(
                r"^(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}(?:-(?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*))*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$",
            )
            .expect("valid semantic version regular expression")
        })
        .is_match(version)
}

fn is_prerelease(version: &str) -> bool {
    version
        .split('+')
        .next()
        .is_some_and(|core| core.contains('-'))
}

#[derive(Debug, Serialize)]
struct Report {
    schema_version: u8,
    version: String,
    tag: String,
    prerelease: bool,
    passed: bool,
    findings: Vec<Finding>,
}

#[derive(Debug, Serialize)]
struct Finding {
    rule: Rule,
    file: PathBuf,
    message: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Rule {
    InvalidVersion,
    VersionMismatch,
    MissingNotes,
    DuplicateNotes,
    EmptyNotes,
    PendingChangeset,
    TagMismatch,
}

fn check(root: &Path, config: &ReleaseConfig, requested_tag: Option<&str>) -> Result<Report> {
    let version = source_version(root, config)?;
    let tag = config.tag_for(&version);
    let mut findings = Vec::new();
    let mut report = |rule, file: &Path, message| {
        findings.push(Finding {
            rule,
            file: file.to_owned(),
            message,
        });
    };

    if !is_semver(&version) {
        report(
            Rule::InvalidVersion,
            &config.version.file,
            format!("`{version}` is not a semantic version"),
        );
    }
    if let Some(requested) = requested_tag.filter(|requested| *requested != tag) {
        report(
            Rule::TagMismatch,
            &config.version.file,
            format!("tag `{requested}` does not match `{tag}`"),
        );
    }
    for location in &config.sync {
        let found = location.find(&read(root, &location.file)?)?.value;
        if found != version {
            report(
                Rule::VersionMismatch,
                &location.file,
                format!("version is `{found}`, expected `{version}`; run `quality release sync`"),
            );
        }
    }
    if let Some(changelog) = &config.changelog {
        let text = read(root, changelog)?;
        let sections = sections_for(&text, &version);
        match sections.as_slice() {
            [] => report(
                Rule::MissingNotes,
                changelog,
                format!("no `## {version}` section"),
            ),
            [""] => report(
                Rule::EmptyNotes,
                changelog,
                format!("the `## {version}` section is empty"),
            ),
            [_] => {}
            repeated => report(
                Rule::DuplicateNotes,
                changelog,
                format!("{} sections describe `{version}`", repeated.len()),
            ),
        }
    }
    if config.require_consumed_changesets {
        for file in pending_changesets(root)? {
            report(
                Rule::PendingChangeset,
                &file,
                "this Changeset is not part of the prepared version".to_owned(),
            );
        }
    }

    Ok(Report {
        schema_version: REPORT_SCHEMA_VERSION,
        prerelease: is_prerelease(&version),
        passed: findings.is_empty(),
        version,
        tag,
        findings,
    })
}

/// The changelog bodies for one version. A heading may continue after a space,
/// as in `## 1.2.0 - 2026-01-31`. Headings inside fenced code are content.
fn sections_for<'a>(changelog: &'a str, version: &str) -> Vec<&'a str> {
    let mut sections = Vec::new();
    let mut open: Option<usize> = None;
    let mut fence: Option<(char, usize)> = None;
    let mut offset = 0;
    for line in changelog.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        if let Some(marker) = fence_marker(line) {
            fence = match fence {
                None => Some((marker.character, marker.length)),
                Some((character, length))
                    if marker.character == character && marker.length >= length && marker.bare =>
                {
                    None
                }
                unchanged => unchanged,
            };
            continue;
        }
        if fence.is_some() || !(line.starts_with("## ") || line.starts_with("# ")) {
            continue;
        }
        if let Some(body) = open.take() {
            sections.push(changelog[body..start].trim());
        }
        let matches = line
            .strip_prefix("## ")
            .and_then(|heading| heading.trim().strip_prefix(version))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace));
        if matches {
            open = Some(offset);
        }
    }
    if let Some(body) = open {
        sections.push(changelog[body..].trim());
    }
    sections
}

struct FenceMarker {
    character: char,
    length: usize,
    /// Nothing follows the marker, so it can close a fence.
    bare: bool,
}

fn fence_marker(line: &str) -> Option<FenceMarker> {
    let line = line.trim();
    let character = line
        .chars()
        .next()
        .filter(|character| matches!(character, '`' | '~'))?;
    let rest = line.trim_start_matches(character);
    let length = line.len() - rest.len();
    // An info string cannot contain backticks: that line is inline code.
    (length >= 3 && !(character == '`' && rest.contains('`'))).then_some(FenceMarker {
        character,
        length,
        bare: rest.is_empty(),
    })
}

#[derive(Deserialize)]
struct PrereleaseState {
    mode: String,
    #[serde(default)]
    changesets: Vec<String>,
}

/// Change files that no version has consumed. In prerelease mode Changesets
/// keeps consumed files and lists them in `pre.json`.
fn pending_changesets(root: &Path) -> Result<Vec<PathBuf>> {
    let directory = root.join(CHANGESET_DIRECTORY);
    let entries = fs::read_dir(&directory).with_context(|| {
        format!(
            "release.require_consumed_changesets is enabled, but {CHANGESET_DIRECTORY} could not be read"
        )
    })?;
    let state_path = directory.join("pre.json");
    let consumed = if state_path.is_file() {
        let state: PrereleaseState = serde_json::from_str(
            &fs::read_to_string(&state_path)
                .with_context(|| format!("could not read {CHANGESET_DIRECTORY}/pre.json"))?,
        )
        .with_context(|| format!("invalid {CHANGESET_DIRECTORY}/pre.json"))?;
        if state.mode == "pre" {
            state.changesets
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    let mut pending = Vec::new();
    for entry in entries {
        let name = entry
            .with_context(|| format!("could not read {CHANGESET_DIRECTORY}"))?
            .file_name();
        let name = name.to_string_lossy();
        let Some(id) = name.strip_suffix(".md") else {
            continue;
        };
        if !id.eq_ignore_ascii_case("readme") && !consumed.iter().any(|known| known == id) {
            pending.push(Path::new(CHANGESET_DIRECTORY).join(&*name));
        }
    }
    pending.sort();
    Ok(pending)
}

/// Computes every replacement before returning, so an invalid entry leaves all
/// files untouched. Entries that share a file see each other's changes.
fn plan_sync(
    root: &Path,
    config: &ReleaseConfig,
    version: &str,
) -> Result<BTreeMap<PathBuf, String>> {
    let mut contents: BTreeMap<PathBuf, (String, bool)> = BTreeMap::new();
    for location in &config.sync {
        let path = resolve(root, &location.file)?;
        if !contents.contains_key(&path) {
            let text = read(root, &location.file)?;
            contents.insert(path.clone(), (text, false));
        }
        let (text, changed) = contents
            .get_mut(&path)
            .expect("the file was read for this entry");
        let found = location.find(text)?;
        if found.value != version {
            *text = found.replace(text, version)?;
            *changed = true;
        }
    }
    Ok(contents
        .into_iter()
        .filter(|(_, (_, changed))| *changed)
        .map(|(path, (text, _))| (path, text))
        .collect())
}

fn sync(root: &Path, config: &ReleaseConfig, dry_run: bool) -> Result<()> {
    let version = source_version(root, config)?;
    if !is_semver(&version) {
        anyhow::bail!(
            "`{version}` in {} is not a semantic version",
            config.version.file.display()
        );
    }
    let updates = plan_sync(root, config, &version)?;
    if updates.is_empty() {
        println!("Every version file already uses {version}.");
        return Ok(());
    }
    for (path, text) in &updates {
        if !dry_run {
            crate::atomic::write(path, text.as_bytes())?;
        }
        println!(
            "{} {} to {version}",
            if dry_run { "Would update" } else { "Updated" },
            path.strip_prefix(root).unwrap_or(path).display()
        );
    }
    Ok(())
}

fn notes(root: &Path, config: &ReleaseConfig) -> Result<String> {
    let changelog = config
        .changelog
        .as_deref()
        .context("set release.changelog in quality.yml to read release notes")?;
    let version = source_version(root, config)?;
    let text = read(root, changelog)?;
    match sections_for(&text, &version).as_slice() {
        [notes] if !notes.is_empty() => Ok(format!("{notes}\n")),
        sections => anyhow::bail!(
            "{} needs one non-empty `## {version}` section, but has {}",
            changelog.display(),
            if sections.len() == 1 {
                "an empty one".to_owned()
            } else {
                sections.len().to_string()
            }
        ),
    }
}

fn print_report(report: &Report, format: CiOutputFormat) -> Result<()> {
    match format {
        CiOutputFormat::Json => println!("{}", serde_json::to_string_pretty(report)?),
        CiOutputFormat::Pretty if report.passed => {
            println!("{} is ready to release as {}.", report.version, report.tag);
        }
        CiOutputFormat::Pretty => {
            println!("{} is not ready to release:", report.version);
            for finding in &report.findings {
                println!("  {}: {}", finding.file.display(), finding.message);
            }
        }
    }
    Ok(())
}

/// Returns whether the command succeeded; a failed check is not an error.
pub fn run(root: &Path, config: Option<&ReleaseConfig>, command: ReleaseCommand) -> Result<bool> {
    let config = config.context("add a `release` section to quality.yml to use this command")?;
    match command {
        ReleaseCommand::Check { tag, format } => {
            let report = check(root, config, tag.as_deref())?;
            print_report(&report, format)?;
            Ok(report.passed)
        }
        ReleaseCommand::Sync { dry_run } => {
            sync(root, config, dry_run)?;
            Ok(true)
        }
        ReleaseCommand::Notes { output } => {
            let notes = notes(root, config)?;
            match output {
                Some(path) => crate::atomic::write(&root.join(path), notes.as_bytes())?,
                None => print!("{notes}"),
            }
            Ok(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn location(yaml: &str) -> VersionLocation {
        yaml_serde::from_str(yaml).unwrap()
    }

    #[test]
    fn replaces_only_the_pointed_json_string() {
        let text = "\u{feff}{\n\t\"z\": {\"version\": \"9.9.9\"},\n\t\"version\" : \"1.0.0\",\n\t\"list\": [{\"v/1\": \"1.0.0\"}]\n}\n";
        let found = find_pointer(text, "/version").unwrap();
        assert_eq!(found.value, "1.0.0");
        assert_eq!(
            found.replace(text, "1.1.0").unwrap(),
            text.replace("\"version\" : \"1.0.0\"", "\"version\" : \"1.1.0\"")
        );
        let nested = find_pointer(text, "/list/0/v~11").unwrap();
        assert!(
            nested
                .replace(text, "2.0.0")
                .unwrap()
                .contains("{\"v/1\": \"2.0.0\"}")
        );
    }

    #[test]
    fn rejects_missing_and_non_string_json_values() {
        for pointer in ["/missing", "/version/major", "/list/x", "/number"] {
            assert!(
                find_pointer(
                    r#"{"version":"1.0.0","list":["1.0.0"],"number":1}"#,
                    pointer
                )
                .is_err(),
                "{pointer}"
            );
        }
    }

    #[test]
    fn patterns_match_whole_lines_once_with_any_line_ending() {
        let cargo = location("{file: Cargo.toml, pattern: '^version = \"([^\"]+)\"$'}");
        let text = "[package]\r\nversion = \"1.0.0\"\r\nrust-version = \"1.85\"\r\n";
        let found = cargo.find(text).unwrap();
        assert_eq!(
            found.replace(text, "1.1.0").unwrap(),
            text.replace("1.0.0", "1.1.0")
        );
        assert!(cargo.find("[package]\n").is_err());
        assert!(
            cargo
                .find("version = \"1.0.0\"\nversion = \"1.0.0\"\n")
                .is_err()
        );
    }

    #[test]
    fn validates_locations_tags_and_paths() {
        for yaml in [
            "version: {file: ../package.json}",
            "version: {file: /package.json}",
            "version: {file: ''}",
            "version: {file: a.json, pointer: version}",
            "version: {file: a.json, pointer: /version, pattern: '(a)'}",
            "version: {file: a.txt, pattern: 'a'}",
            "version: {file: a.txt, pattern: '(a)(b)'}",
            "version: {file: a.txt, pattern: '('}",
            "{version: {file: a.json}, tag: release}",
            "{version: {file: a.json}, tag: 'v {version}'}",
            "{version: {file: a.json}, changelog: ../CHANGELOG.md}",
        ] {
            let config: ReleaseConfig = yaml_serde::from_str(yaml).unwrap();
            assert!(config.validate().is_err(), "{yaml}");
        }
        let config: ReleaseConfig = yaml_serde::from_str("version: {file: ./a.json}").unwrap();
        config.validate().unwrap();
        assert_eq!(config.tag_for("1.2.3"), "v1.2.3");
    }

    #[test]
    fn recognizes_semantic_versions_and_prereleases() {
        for version in ["0.1.0", "1.2.3-beta.1", "1.2.3+build.01", "1.0.0-0a"] {
            assert!(is_semver(version), "{version}");
        }
        for version in ["1.2", "v1.2.3", "01.2.3", "1.2.3-01", "1.2.3-", "1.2.3\n"] {
            assert!(!is_semver(version), "{version}");
        }
        assert!(is_prerelease("1.2.3-beta.1"));
        assert!(!is_prerelease("1.2.3+build-1"));
    }

    #[test]
    fn extracts_exact_changelog_sections() {
        let text = "# Changelog\n\n## 1.2.0-beta.1\n\nBeta\n\n## 1.2.0 - 2026-01-31\n\n### Added\n\n- One\n\n```md\n## 1.1.0\n```\n\n## 1.1.0\n\n- Old\n";
        assert_eq!(
            sections_for(text, "1.2.0"),
            ["### Added\n\n- One\n\n```md\n## 1.1.0\n```"]
        );
        assert_eq!(sections_for(text, "1.1.0"), ["- Old"]);
        assert!(sections_for(text, "1.2").is_empty());
        assert_eq!(sections_for("## 1.0.0\r\n\r\n## 0.9.0\r\n", "1.0.0"), [""]);
        assert_eq!(
            sections_for("## 1.0.0\nA\n## 1.0.0\nB\n", "1.0.0"),
            ["A", "B"]
        );
    }
}
