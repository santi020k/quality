//! The root package.json can hold a project on an older Quality release: a direct
//! `@santi020k/quality` entry in `dependencies`, `devDependencies` or `optionalDependencies`
//! whose range only allows a major below the target, and npm scripts that run the copied
//! incremental CI planner, gate or planner tests with Node.js. Ranges this audit cannot read
//! exactly, such as `>=4`, `4 || 5`, `workspace:` or `catalog:`, are left alone.

use std::fs;
use std::path::Path;

use serde_json::Value;

use super::{Finding, Version};

const AREA: &str = "package";
const PACKAGE: &str = "@santi020k/quality";
const FIELDS: [&str; 3] = ["dependencies", "devDependencies", "optionalDependencies"];

/// Inspect only a readable root manifest. Never execute repository scripts.
/// `target` is the release to suggest, and `major` the release line older ranges are compared with.
pub(super) fn audit(root: &Path, target: &str, major: u64) -> Vec<Finding> {
    let Some(manifest) = fs::read_to_string(root.join("package.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    else {
        return Vec::new();
    };
    let dependencies: Vec<String> = FIELDS
        .iter()
        .filter_map(|field| {
            let spec = manifest.get(field)?.get(PACKAGE)?.as_str()?;
            older(spec, major).then(|| format!("package.json: `{field}.{PACKAGE}` is `{spec}`"))
        })
        .collect();
    let mut scripts: Vec<String> = manifest
        .get("scripts")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(name, command)| {
            let command = command.as_str()?;
            runs_copied_script(command).then(|| format!("package.json: `scripts.{name}`"))
        })
        .collect();
    scripts.sort();

    let mut findings = Vec::new();
    if !dependencies.is_empty() {
        findings.push(Finding::action(
            AREA,
            format!(
                "package.json depends on a release older than Quality {major}:\n{}",
                dependencies.join("\n")
            ),
            format!(
                "Set `{PACKAGE}` to the exact release in .quality-version (for example, `{target}`) and update the lockfile."
            ),
        ));
    }
    if !scripts.is_empty() {
        findings.push(Finding::action(
            AREA,
            format!(
                "npm scripts run a copied incremental CI script:\n{}",
                scripts.join("\n")
            ),
            "Replace them with `quality ci incremental plan`, `gate` and `test`, then remove the copied scripts. Node.js 20 or later is required.",
        ));
    }
    if findings.is_empty() {
        findings.push(Finding::ready(
            AREA,
            format!(
                "package.json neither pins `{PACKAGE}` older than Quality {major} nor runs a copied incremental CI script."
            ),
        ));
    }
    findings
}

/// Whether an exact version or a simple `^`, `~` or `x` range such as `4.7.0`, `^4.7.0`, `~4.x`
/// or `4` only allows releases older than the target major. Anything else is not compared.
fn older(spec: &str, major: u64) -> bool {
    let target = major;
    let spec = spec.trim();
    let spec = spec.strip_prefix(['^', '~', '=']).unwrap_or(spec);
    let spec = spec.strip_prefix('v').unwrap_or(spec);
    if spec.is_empty() || spec.contains(char::is_whitespace) {
        return false;
    }
    if spec.contains(['-', '+']) {
        return Version::parse(spec).is_ok_and(|version| version.major < target);
    }
    let parts: Vec<&str> = spec.split('.').collect();
    if parts.len() > 3 || !parts[0].bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Ok(major) = parts[0].parse::<u64>() else {
        return false;
    };
    let rest_valid = parts[1..].iter().all(|part| {
        matches!(*part, "x" | "X" | "*")
            || (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    });
    rest_valid && major < target
}

/// Whether a shell command runs `node <path>/incremental-ci.mjs plan|gate` or
/// `node ... <path>/test-incremental-ci.mjs` in one of its `&&`, `||`, `;` or `|` segments.
fn runs_copied_script(command: &str) -> bool {
    command.split(['&', '|', ';']).any(|segment| {
        let mut tokens = segment
            .split_whitespace()
            .map(|token| token.trim_matches(['"', '\'']))
            // Leading `NAME=value` environment assignments.
            .skip_while(|token| {
                token
                    .split_once('=')
                    .is_some_and(|(name, _)| !name.is_empty() && !name.starts_with('-'))
            });
        if tokens.next() != Some("node") {
            return false;
        }
        let Some(script) = tokens.find(|token| !token.starts_with('-')) else {
            return false;
        };
        match script.rsplit(['/', '\\']).next() {
            Some("test-incremental-ci.mjs") => true,
            Some("incremental-ci.mjs") => matches!(tokens.next(), Some("plan" | "gate")),
            _ => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrate::Status;

    fn run(manifest: &str) -> Vec<Finding> {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("package.json"), manifest).unwrap();
        audit(directory.path(), "5.0.0", 5)
    }

    fn older(spec: &str) -> bool {
        super::older(spec, 5)
    }

    #[test]
    fn quality_6_flags_quality_5_ranges() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("package.json"),
            r#"{"devDependencies": {"@santi020k/quality": "^5.3.0"}}"#,
        )
        .unwrap();
        assert_eq!(audit(directory.path(), "5.3.0", 5)[0].status, Status::Ready);
        let findings = audit(directory.path(), "6.0.0", 6);
        assert_eq!(findings[0].status, Status::Action);
        assert!(findings[0].message.contains("older than Quality 6"));
        assert!(findings[0].fix.as_deref().unwrap().contains("`6.0.0`"));
        assert!(super::older("5.x", 6) && !super::older("^6.0.0", 6));
    }

    #[test]
    fn flags_older_dependency_pins() {
        let findings = run(r#"{"dependencies": {"@santi020k/quality": "~4.x"},
                "devDependencies": {"@santi020k/quality": "^4.7.0"}}"#);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].status, Status::Action);
        assert!(
            findings[0]
                .message
                .contains("`dependencies.@santi020k/quality` is `~4.x`")
        );
        assert!(
            findings[0]
                .message
                .contains("`devDependencies.@santi020k/quality` is `^4.7.0`")
        );
        assert!(findings[0].fix.as_deref().unwrap().contains("`5.0.0`"));
    }

    #[test]
    fn flags_older_optional_dependency() {
        let findings = run(r#"{"optionalDependencies": {"@santi020k/quality": "^4.7.0"}}"#);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].status, Status::Action);
        assert!(
            findings[0]
                .message
                .contains("`optionalDependencies.@santi020k/quality` is `^4.7.0`")
        );
        let ready = run(r#"{"optionalDependencies": {"@santi020k/quality": "^5.0.0"}}"#);
        assert_eq!(ready[0].status, Status::Ready);
    }

    #[test]
    fn reads_simple_ranges_only() {
        for spec in [
            "4",
            "4.7.0",
            "^4.7.0",
            "~4.7",
            "4.x",
            "~4.x",
            "v4.7.0",
            "=4.7.0",
            "^4.8.0-rc.1",
        ] {
            assert!(older(spec), "{spec}");
        }
        for spec in [
            "^5.0.0",
            "5.x",
            ">=4",
            "4 || 5",
            "4.7.0 - 5.0.0",
            "*",
            "latest",
            "workspace:^4.7.0",
            "catalog:",
            "npm:@santi020k/quality@4",
            "x",
            "",
            "4.7.0.1",
        ] {
            assert!(!older(spec), "{spec}");
        }
    }

    #[test]
    fn flags_copied_incremental_scripts() {
        let findings = run(r#"{"scripts": {
                "ci:plan": "node scripts/incremental-ci.mjs plan --base origin/main",
                "ci:gate": "CI=1 node ./scripts/incremental-ci.mjs gate",
                "test:ci": "pnpm build && node --test scripts/test-incremental-ci.mjs",
                "check": "quality ci incremental plan"
            }}"#);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].status, Status::Action);
        let message = &findings[0].message;
        assert!(message.contains("`scripts.ci:plan`"));
        assert!(message.contains("`scripts.ci:gate`"));
        assert!(message.contains("`scripts.test:ci`"));
        assert!(!message.contains("`scripts.check`"));
    }

    #[test]
    fn ignores_unrelated_mentions() {
        assert!(!runs_copied_script("node scripts/incremental-ci.mjs"));
        assert!(!runs_copied_script(
            "node scripts/incremental-ci.mjs validate"
        ));
        assert!(!runs_copied_script("cat scripts/test-incremental-ci.mjs"));
        assert!(!runs_copied_script("quality ci incremental test"));
        assert!(!runs_copied_script(
            "node lint.mjs scripts/test-incremental-ci.mjs"
        ));
        assert!(!runs_copied_script(
            "echo node scripts/incremental-ci.mjs plan"
        ));
    }

    #[test]
    fn ready_for_quality_5_manifest() {
        let findings = run(
            r#"{"devDependencies": {"@santi020k/quality": "^5.0.0", "knip": "^4.0.0"},
                "scripts": {"check": "quality check"}}"#,
        );
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].status, Status::Ready);
    }

    #[test]
    fn nothing_without_a_manifest() {
        let directory = tempfile::tempdir().unwrap();
        assert!(audit(directory.path(), "5.0.0", 5).is_empty());
        fs::write(directory.path().join("package.json"), "{").unwrap();
        assert!(audit(directory.path(), "5.0.0", 5).is_empty());
    }
}
