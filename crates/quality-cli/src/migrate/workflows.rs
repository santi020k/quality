//! Workflow references that keep a Quality 5 project on Quality 4: `santi020k/quality` Actions
//! and reusable workflows pinned to an older release tag, and `version` or `quality-version`
//! inputs that still name one. A valid `.quality-version` does not reach these.

use serde_json::Value;

use super::{Finding, TARGET_MAJOR, Version};

const AREA: &str = "workflows";
const OWNER: &str = "santi020k";
const NAME: &str = "quality";

pub(super) fn audit(files: &[(String, String)], target: &str) -> Vec<Finding> {
    let mut stale = Vec::new();
    let mut commits = Vec::new();
    for (path, text) in files {
        // Workflows that do not parse are GitHub's to reject; nothing in them runs.
        let Ok(workflow) = yaml_serde::from_str::<Value>(text) else {
            continue;
        };
        for (uses, with) in references(&workflow) {
            let Some((subpath, reference)) = quality_reference(uses) else {
                continue;
            };
            if is_commit(reference) {
                // The commit is authoritative; only its release comment can date it offline.
                if let Some(version) = comment(text, uses).filter(|version| older(version)) {
                    commits.push(format!("{path}: `{uses}` # {version}"));
                }
            } else if older(reference) {
                stale.push(format!("{path}: `{uses}`"));
            }
            let keys: &[&str] = if matches!(subpath, "" | "actions/setup-quality") {
                &["version", "quality-version"]
            } else {
                &["quality-version"]
            };
            let Some(with) = with.and_then(Value::as_object) else {
                continue;
            };
            for key in keys {
                if let Some(value) = with.get(*key).and_then(scalar).filter(|v| older(v)) {
                    stale.push(format!("{path}: `{key}: {value}` for `{uses}`"));
                }
            }
        }
    }
    let mut findings = Vec::new();
    if !stale.is_empty() {
        findings.push(Finding::action(
            AREA,
            format!(
                "Workflows still pin a release older than Quality {TARGET_MAJOR}:\n{}",
                stale.join("\n")
            ),
            format!(
                "Move each `{OWNER}/{NAME}` reference to the `v{target}` tag, or its full commit with a `# v{target}` comment, and align explicit Quality version inputs with .quality-version."
            ),
        ));
    }
    if !commits.is_empty() {
        findings.push(Finding::review(
            AREA,
            format!(
                "Commit pins whose comment names a release older than Quality {TARGET_MAJOR}:\n{}",
                commits.join("\n")
            ),
            format!(
                "Confirm each commit. If it is the commented release, replace it with the `v{target}` commit and update the comment."
            ),
        ));
    }
    if findings.is_empty() {
        findings.push(Finding::ready(
            AREA,
            format!(
                "No workflow pins a `{OWNER}/{NAME}` Action, reusable workflow or version input older than Quality {TARGET_MAJOR}."
            ),
        ));
    }
    findings
}

/// `uses` with its `with` inputs, for reusable workflow jobs and for steps.
fn references(workflow: &Value) -> Vec<(&str, Option<&Value>)> {
    let Some(jobs) = workflow.get("jobs").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for job in jobs.values() {
        let steps = job.get("steps").and_then(Value::as_array);
        for entry in std::iter::once(job).chain(steps.into_iter().flatten()) {
            if let Some(uses) = entry.get("uses").and_then(Value::as_str) {
                found.push((uses.trim(), entry.get("with")));
            }
        }
    }
    found
}

/// The path inside the repository and the ref, when `uses` names `santi020k/quality` itself.
fn quality_reference(uses: &str) -> Option<(&str, &str)> {
    let (target, reference) = uses.split_once('@')?;
    let mut parts = target.splitn(3, '/');
    let owner = parts.next()?;
    let name = parts.next()?;
    (owner.eq_ignore_ascii_case(OWNER) && name.eq_ignore_ascii_case(NAME)).then(|| {
        (
            parts.next().unwrap_or_default().trim_matches('/'),
            reference,
        )
    })
}

/// A full SHA-1 or SHA-256 commit.
fn is_commit(reference: &str) -> bool {
    matches!(reference.len(), 40 | 64) && reference.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The first word of the comment after `uses: <uses>` on a line that is not itself a comment.
fn comment<'a>(text: &'a str, uses: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        let line = line.trim_start();
        let line = line.strip_prefix('-').map_or(line, str::trim_start);
        let rest = line.strip_prefix("uses:")?.trim_start();
        let (value, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        if value.trim_matches(['"', '\'']) != uses {
            return None;
        }
        tail.trim_start()
            .strip_prefix('#')?
            .split_whitespace()
            .next()
    })
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// Whether a release tag or version such as `v4`, `4.7.0` or `v4.8.0-rc.1` is older than the
/// target major. Branches, expressions and `latest` are not versions.
fn older(text: &str) -> bool {
    let text = text.trim();
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let version = match text.matches('.').count() {
        0 => format!("{text}.0.0"),
        1 => format!("{text}.0"),
        _ => text.to_owned(),
    };
    Version::parse(&version).is_ok_and(|v| v.major < TARGET_MAJOR)
}
