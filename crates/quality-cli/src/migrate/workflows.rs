//! Workflow references that keep a project on an older major than the audit's target: Quality 4
//! for Quality 5, and Quality 5 or older for Quality 6. That is, `santi020k/quality` Actions
//! and reusable workflows pinned to an older release tag, and `version` or `quality-version`
//! inputs that still name one. A valid `.quality-version` does not reach these. It also reports
//! inputs that Quality 5 Actions refuse: version inputs that are not one exact release (`latest`
//! included), inputs that Quality 5 renamed or removed, and an incremental-ci `full` input other
//! than `true` or `false`.

use serde_json::Value;

use super::{Finding, Version};

const AREA: &str = "workflows";
const OWNER: &str = "santi020k";
const NAME: &str = "quality";
const REUSABLE_PNPM: &str = ".github/workflows/reusable-pnpm-ci.yml";
const REUSABLE_TITLE: &str = ".github/workflows/reusable-pr-title.yml";
/// The references whose `version` input names the Quality CLI release they install.
const VERSIONED: [&str; 5] = [
    "",
    "actions/setup-quality",
    "actions/check-pr-title",
    REUSABLE_PNPM,
    REUSABLE_TITLE,
];

/// `target` is the release to suggest, and `major` the release line older pins are compared with.
pub(super) fn audit(files: &[(String, String)], target: &str, major: u64) -> Vec<Finding> {
    let older = |text: &str| older(text, major);
    let mut unnamed = Vec::new();
    let mut stale = Vec::new();
    let mut commits = Vec::new();
    let mut refused = Vec::new();
    let mut legacy = Vec::new();
    let mut full = Vec::new();
    for (path, text) in files {
        // Workflows that do not parse are GitHub's to reject; nothing in them runs.
        let Ok(workflow) = yaml_serde::from_str::<Value>(text) else {
            continue;
        };
        for (uses, with) in references(&workflow, path, &mut unnamed) {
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
            let Some(with) = with.and_then(Value::as_object) else {
                continue;
            };
            for key in with.keys() {
                if let Some(change) = legacy_input(subpath, key) {
                    legacy.push(format!("{path}: `{key}` for `{uses}` ({change})"));
                }
            }
            let versioned = VERSIONED.contains(&subpath);
            for key in ["version", "quality-version"] {
                if key == "version" && !versioned {
                    continue;
                }
                let Some(value) = with.get(key).and_then(scalar) else {
                    continue;
                };
                if older(&value) {
                    stale.push(format!("{path}: `{key}: {value}` for `{uses}`"));
                    continue;
                }
                // A renamed input is checked as the input it becomes.
                if versioned && !accepts_release(&value) {
                    let expects = if value.trim() == "latest" {
                        "Quality 5 removed `latest`"
                    } else {
                        "expects an exact release"
                    };
                    refused.push(format!("{path}: `{key}: {value}` for `{uses}` ({expects})"));
                }
            }
            let invalid_full = with.get("full").filter(|value| {
                subpath == "actions/incremental-ci"
                    && with
                        .get("command")
                        .and_then(Value::as_str)
                        .unwrap_or("plan")
                        == "plan"
                    && !full_accepted(value)
            });
            if let Some(value) = invalid_full {
                let shown = scalar(value).unwrap_or_else(|| value.to_string());
                full.push(format!("{path}: `full: {shown}` for `{uses}`"));
            }
        }
    }
    let mut findings = Vec::new();
    if !refused.is_empty() {
        findings.push(Finding::action(
            AREA,
            format!(
                "Quality {major} refuses these version inputs:\n{}",
                refused.join("\n")
            ),
            format!(
                "Write one exact release without leading zeros, such as `{target}` or `v{target}`; `latest` and ranges are not accepted. Remove the input to read .quality-version where the Action or workflow reads it."
            ),
        ));
    }
    if !legacy.is_empty() {
        findings.push(Finding::action(
            AREA,
            format!(
                "Quality 5 renamed or removed these inputs:\n{}",
                legacy.join("\n")
            ),
            "Rename `quality-version` to `version`, which takes one exact release, and use `version-file` for a pin other than .quality-version. Reusable workflows fail on inputs they do not declare.",
        ));
    }
    if !full.is_empty() {
        findings.push(Finding::action(
            AREA,
            format!(
                "The incremental-ci Action accepts only `true` or `false` for `full`:\n{}",
                full.join("\n")
            ),
            "Set `full` to `true` or `false`, or to an expression that evaluates to one of them.",
        ));
    }
    if !stale.is_empty() {
        findings.push(Finding::action(
            AREA,
            format!(
                "Workflows still pin a release older than Quality {major}:\n{}",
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
                "Commit pins whose comment names a release older than Quality {major}:\n{}",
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
                "No workflow pins a `{OWNER}/{NAME}` Action, reusable workflow or version input older than Quality {major}, or passes an input it refuses."
            ),
        ));
    }
    if !unnamed.is_empty() {
        findings.push(Finding::review(
            "workflow-names",
            format!("Action steps without a display name can show a full commit ID in the run log.\n{}", unnamed.join("\n")),
            "Add a descriptive `name` to each step, such as `Check out the repository`. Keep the full `uses` pin.",
        ));
    }
    findings
}

/// `uses` with its `with` inputs, for reusable workflow jobs and for steps.
fn references<'a>(
    workflow: &'a Value,
    path: &str,
    unnamed: &mut Vec<String>,
) -> Vec<(&'a str, Option<&'a Value>)> {
    let Some(jobs) = workflow.get("jobs").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for (id, job) in jobs {
        let steps = job.get("steps").and_then(Value::as_array);
        for (index, entry) in std::iter::once(job)
            .chain(steps.into_iter().flatten())
            .enumerate()
        {
            if let Some(uses) = entry.get("uses").and_then(Value::as_str) {
                // Index zero is a reusable workflow call. Steps start at one in the report.
                if index > 0
                    && entry
                        .get("name")
                        .and_then(Value::as_str)
                        .is_none_or(|s| s.trim().is_empty())
                {
                    let action = uses.split_once('@').map_or(uses, |(name, _)| name);
                    unnamed.push(format!("{path}: job `{id}`, step {index} (`{action}`)"));
                }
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
        Value::Bool(value) => Some(value.to_string()),
        _ => None,
    }
}

/// How Quality 5 changed an input that a Quality 4 workflow may still pass.
fn legacy_input(subpath: &str, key: &str) -> Option<&'static str> {
    match (subpath, key) {
        ("actions/check-pr-title" | REUSABLE_PNPM | REUSABLE_TITLE, "quality-version") => {
            Some("renamed `version`")
        }
        (REUSABLE_TITLE, "quality-range") => {
            Some("removed; pin one release with `version` or .quality-version")
        }
        _ => None,
    }
}

/// Whether a Quality 5 Action or reusable workflow accepts an explicit release input: one exact
/// release with an optional `v`. Empty inputs fall back to the version file, and expressions are
/// only known at run time.
pub(super) fn accepts_release(value: &str) -> bool {
    if value.is_empty() || value.contains("${{") {
        return true;
    }
    Version::parse(value.strip_prefix('v').unwrap_or(value)).is_ok()
}

/// The incremental-ci Action fails unless `full` is exactly `true` or `false`.
fn full_accepted(value: &Value) -> bool {
    match value {
        Value::Bool(_) => true,
        Value::String(text) => matches!(text.as_str(), "true" | "false") || text.contains("${{"),
        _ => false,
    }
}

/// Whether a release tag or version such as `v4`, `4.7.0` or `v4.8.0-rc.1` is older than the
/// target major. Branches, expressions and `latest` are not versions.
fn older(text: &str, major: u64) -> bool {
    let text = text.trim();
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let version = match text.matches('.').count() {
        0 => format!("{text}.0.0"),
        1 => format!("{text}.0"),
        _ => text.to_owned(),
    };
    Version::parse(&version).is_ok_and(|v| v.major < major)
}

#[cfg(test)]
mod tests {
    use super::super::Status;
    use super::*;

    fn run(workflow: &str) -> Vec<Finding> {
        audit(&[("ci.yml".to_owned(), workflow.to_owned())], "5.0.0", 5)
    }

    #[test]
    fn quality_6_treats_quality_5_pins_as_stale() {
        let workflow = r#"jobs:
  quality:
    runs-on: ubuntu-latest
    steps:
      - name: Set up Quality
        uses: santi020k/quality/actions/setup-quality@v5.3.0
        with:
          version: 5.3.0
"#;
        let files = [("ci.yml".to_owned(), workflow.to_owned())];
        let ready = audit(&files, "5.3.0", 5);
        assert_eq!(ready.len(), 1, "{ready:?}");
        assert_eq!(ready[0].status, Status::Ready);
        let findings = audit(&files, "6.0.0", 6);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].status, Status::Action);
        assert!(findings[0].message.contains("older than Quality 6"));
        assert!(findings[0].message.contains("`version: 5.3.0`"));
        assert!(findings[0].fix.as_deref().unwrap().contains("`v6.0.0`"));
    }

    #[test]
    fn suggests_names_for_action_steps_without_exposing_the_pin() {
        let findings = run(r#"jobs:
  check:
    steps:
      - run: echo ok
      - uses: actions/checkout@aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
      - name: ' '
        uses: ./actions/setup
      - name: Install Node
        uses: actions/setup-node@v7
  shared:
    uses: owner/repo/.github/workflows/shared.yml@main
"#);
        let review = &findings[1];
        assert_eq!(review.area, "workflow-names");
        assert_eq!(review.status, Status::Review);
        assert!(
            review
                .message
                .contains("ci.yml: job `check`, step 2 (`actions/checkout`)")
        );
        assert!(review.message.contains("step 3 (`./actions/setup`)"));
        assert!(!review.message.contains('@'));
        assert_eq!(review.message.lines().count(), 3);
    }

    #[test]
    fn accepts_one_exact_release_with_an_optional_v() {
        for value in [
            "5.0.0",
            "v5.0.0",
            "5.0.0-rc.1+build.01",
            "",
            "${{ inputs.quality }}",
        ] {
            assert!(accepts_release(value), "{value}");
        }
        for value in [
            "latest",
            "v5",
            "5.0",
            "^5",
            "05.0.0",
            "V5.0.0",
            "vv5.0.0",
            "5.0.18446744073709551616",
        ] {
            assert!(!accepts_release(value), "{value}");
        }
    }

    #[test]
    fn refuses_latest_and_reports_renamed_inputs() {
        let findings = run(r#"jobs:
  quality:
    runs-on: ubuntu-latest
    steps:
      - uses: santi020k/quality@v5.0.0
        with:
          version: latest
      - uses: santi020k/quality@v5.0.0
        with:
          version: 5.0.0
          version-file: config/quality-version
      - uses: santi020k/quality/actions/check-pr-title@v5.0.0
        with:
          quality-version: 5.0.0
      - uses: santi020k/quality/actions/check-pr-title@v5.0.0
        with:
          version: v5
      - uses: santi020k/quality/actions/setup-pnpm@v5.0.0
        with:
          version: not-a-quality-release
  shared:
    uses: santi020k/quality/.github/workflows/reusable-pnpm-ci.yml@v5.0.0
    with:
      quality-version: 5.0.0
  title:
    uses: santi020k/quality/.github/workflows/reusable-pr-title.yml@v5.0.0
    with:
      quality-range: "5"
"#);
        assert_eq!(findings.len(), 3, "{findings:?}");
        let refused = &findings[0];
        assert_eq!(refused.status, Status::Action);
        for expected in [
            "`version: latest` for `santi020k/quality@v5.0.0` (Quality 5 removed `latest`)",
            "`version: v5` for `santi020k/quality/actions/check-pr-title@v5.0.0` (expects an exact release)",
        ] {
            assert!(refused.message.contains(expected), "{}", refused.message);
        }
        assert_eq!(refused.message.lines().count(), 3, "{}", refused.message);
        assert!(refused.fix.as_deref().unwrap().contains("`latest`"));

        let legacy = &findings[1];
        assert_eq!(legacy.status, Status::Action);
        for expected in [
            "`quality-version` for `santi020k/quality/actions/check-pr-title@v5.0.0` (renamed `version`)",
            "`quality-version` for `santi020k/quality/.github/workflows/reusable-pnpm-ci.yml@v5.0.0` (renamed `version`)",
            "`quality-range` for `santi020k/quality/.github/workflows/reusable-pr-title.yml@v5.0.0` (removed;",
        ] {
            assert!(legacy.message.contains(expected), "{}", legacy.message);
        }
        assert_eq!(legacy.message.lines().count(), 4, "{}", legacy.message);
        assert!(legacy.fix.as_deref().unwrap().contains("version-file"));
    }

    #[test]
    fn accepts_current_version_inputs() {
        let findings = run(r#"jobs:
  quality:
    runs-on: ubuntu-latest
    steps:
      - uses: santi020k/quality@v5.0.0
      - uses: santi020k/quality/actions/setup-quality@v5.0.0
        with:
          version: v5.0.0
      - uses: santi020k/quality/actions/check-pr-title@v5.0.0
        with:
          version: ${{ inputs.quality }}
          version-file: .config/quality-version
  shared:
    uses: santi020k/quality/.github/workflows/reusable-pnpm-ci.yml@v5.0.0
    with:
      version: 5.0.0
      version-file: .quality-version
"#);
        assert_eq!(findings.len(), 2, "{findings:?}");
        assert_eq!(findings[0].status, Status::Ready);
    }
}
