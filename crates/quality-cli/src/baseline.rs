use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::diagnostics::Diagnostic;
use crate::runner::{RunReport, Status, ToolResult};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Baseline {
    version: u8,
    findings: Vec<BaselineFinding>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct BaselineFinding {
    fingerprint: String,
    tool: String,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    rule: Option<String>,
    message: String,
    occurrences: usize,
}

#[derive(Clone, Debug)]
pub struct BaselineSummary {
    pub findings: usize,
    pub occurrences: usize,
}

pub fn create(report: &RunReport, path: &Path, force: bool) -> Result<BaselineSummary> {
    if path.exists() && !force {
        anyhow::bail!(
            "{} already exists; pass --force to replace it",
            path.display()
        );
    }
    // A skipped task reported nothing, so a baseline would be missing its findings.
    if !report.skipped.is_empty() {
        let skipped: Vec<_> = report
            .skipped
            .iter()
            .map(|task| format!("{} ({})", task.name, task.reason))
            .collect();
        anyhow::bail!(
            "cannot create a complete baseline because these tasks did not run: {}; fix the failures that blocked them first",
            skipped.join(", ")
        );
    }
    // Unreadable structured output fails even after a successful exit, so
    // incomplete findings are refused here rather than recorded as complete.
    let unsafe_failures: Vec<_> = report
        .results
        .iter()
        .filter(|result| {
            (matches!(result.status, Status::Missing) && result.guidance.is_some())
                || (matches!(result.status, Status::Failed)
                    && (!result.baseline_safe || !result.diagnostics.iter().any(eligible)))
        })
        .map(|result| result.name.as_str())
        .collect();
    if !unsafe_failures.is_empty() {
        anyhow::bail!(
            "cannot create a safe baseline because these tools did not produce complete file findings: {}; run `quality check` to see why and fix their execution first",
            unsafe_failures.join(", ")
        );
    }

    let mut findings: BTreeMap<String, BaselineFinding> = BTreeMap::new();
    let mut occurrences = 0;
    for diagnostic in report
        .results
        .iter()
        .filter(|result| !result.owns_baseline)
        .flat_map(|result| &result.diagnostics)
        .filter(|diagnostic| eligible(diagnostic))
    {
        occurrences += 1;
        let fingerprint = fingerprint(diagnostic);
        findings
            .entry(fingerprint.clone())
            .and_modify(|finding| finding.occurrences += 1)
            .or_insert_with(|| BaselineFinding {
                fingerprint,
                tool: diagnostic.tool.clone(),
                path: diagnostic.path.clone().unwrap_or_default(),
                rule: diagnostic.rule.clone(),
                message: diagnostic.message.clone(),
                occurrences: 1,
            });
    }
    let baseline = Baseline {
        version: 1,
        findings: findings.into_values().collect(),
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("could not create baseline directory {}", parent.display()))?;
    }
    save(path, &baseline)?;
    Ok(BaselineSummary {
        findings: baseline.findings.len(),
        occurrences,
    })
}

fn save(path: &Path, baseline: &Baseline) -> Result<()> {
    // End with a newline, as formatters and `.editorconfig` expect of a committed file.
    let mut contents = serde_json::to_vec_pretty(&baseline)?;
    contents.push(b'\n');
    crate::atomic::write(path, &contents)
        .with_context(|| format!("could not write baseline to {}", path.display()))?;
    Ok(())
}

/// A rename may change only the rule. Replaying the old fingerprint with the
/// live severity checks a field that baseline v1 does not store separately.
pub fn migrate(report: &RunReport, path: &Path, tool: &str, write: bool) -> Result<()> {
    let original = fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
    let mut baseline: Baseline = serde_json::from_slice(&original)?;
    anyhow::ensure!(baseline.version == 1, "unsupported baseline version");
    let mut candidates = BTreeMap::new();
    for result in &report.results {
        for d in result.diagnostics.iter().filter(|d| d.tool == tool) {
            anyhow::ensure!(
                !result.owns_baseline
                    && !result.output_truncated
                    && (matches!(result.status, Status::Passed) || recordable(result))
                    && eligible(d),
                "incomplete findings from `{tool}`"
            );
            let (_, count) = candidates.entry(fingerprint(d)).or_insert((d, 0usize));
            *count += 1;
        }
    }
    let mut renames = BTreeMap::new();
    let mut reverse = BTreeMap::new();
    let mut used = std::collections::BTreeSet::new();
    let mut changed = 0;
    for old in baseline.findings.iter_mut().filter(|f| f.tool == tool) {
        let matches: Vec<_> = candidates
            .iter()
            .filter(|(_, (d, count))| {
                old.path == d.path.as_deref().unwrap_or_default()
                    && old.message == d.message
                    && old.occurrences == *count
                    && fingerprint(&Diagnostic {
                        rule: old.rule.clone(),
                        ..(*d).clone()
                    }) == old.fingerprint
            })
            .collect();
        let [(key, (d, _))] = matches.as_slice() else {
            anyhow::bail!(
                "unmatched or ambiguous finding in {} ({})",
                old.path,
                old.fingerprint
            );
        };
        anyhow::ensure!(used.insert(*key), "duplicate match in {}", old.path);
        let (Some(from), Some(to)) = (&old.rule, &d.rule) else {
            anyhow::bail!("missing rule in {}", old.path);
        };
        anyhow::ensure!(
            renames
                .insert(from.clone(), to.clone())
                .is_none_or(|v| v == *to)
                && reverse
                    .insert(to.clone(), from.clone())
                    .is_none_or(|v| v == *from),
            "rule mapping is not one-to-one in {}",
            old.path
        );
        if from != to {
            old.rule = d.rule.clone();
            old.fingerprint = (*key).clone();
            changed += 1;
        }
    }
    anyhow::ensure!(
        !used.is_empty() && used.len() == candidates.len(),
        "unmatched findings for `{tool}`"
    );
    for (from, to) in renames {
        if from != to {
            println!("{from} -> {to}");
        }
    }
    if write && changed > 0 {
        baseline
            .findings
            .sort_by(|a, b| a.fingerprint.cmp(&b.fingerprint));
        anyhow::ensure!(
            fs::read(path)? == original,
            "baseline changed during migration"
        );
        save(path, &baseline)?;
    }
    println!(
        "{}: {changed} rule changes in {} verified findings for {tool}",
        if write { "Migration" } else { "Dry run" },
        used.len()
    );
    Ok(())
}

/// Occurrences the baseline at `path` allows, by fingerprint; `None` without one.
fn allowances(path: &Path) -> Result<Option<BTreeMap<String, usize>>> {
    if !path.exists() {
        return Ok(None);
    }
    let bytes = fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
    let baseline: Baseline = serde_json::from_slice(&bytes)
        .with_context(|| format!("invalid baseline in {}", path.display()))?;
    if baseline.version != 1 {
        anyhow::bail!(
            "unsupported baseline version {} in {}; expected 1",
            baseline.version,
            path.display()
        );
    }
    Ok(Some(
        baseline
            .findings
            .into_iter()
            .map(|finding| (finding.fingerprint, finding.occurrences))
            .collect(),
    ))
}

/// The baseline applies after the run. A failed task whose findings it will
/// all suppress passes then, so its dependents must run now rather than be
/// skipped. Fingerprints name the tool, so each result is judged on its own.
pub fn settlement(path: &Path) -> Result<impl Fn(&ToolResult) -> bool + use<>> {
    let allowances = allowances(path)?.unwrap_or_default();
    Ok(move |result: &ToolResult| {
        let mut used: BTreeMap<String, usize> = BTreeMap::new();
        suppressible(result)
            && result.diagnostics.iter().all(|diagnostic| {
                let fingerprint = fingerprint(diagnostic);
                let allowed = allowances.get(&fingerprint).copied().unwrap_or(0);
                let count = used.entry(fingerprint).or_default();
                *count += 1;
                *count <= allowed
            })
    })
}

/// A failure `create` records in full. `quality check` then passes it, so its
/// dependents run now and their findings are recorded too. Pawl keeps its own
/// baseline, and an execution failure has no findings to record.
pub fn recordable(result: &ToolResult) -> bool {
    suppressible(result) && result.diagnostics.iter().all(eligible)
}

fn suppressible(result: &ToolResult) -> bool {
    matches!(result.status, Status::Failed)
        && result.baseline_safe
        && !result.owns_baseline
        && !result.diagnostics.is_empty()
}

pub fn apply(report: &mut RunReport, path: &Path) -> Result<()> {
    let Some(mut remaining) = allowances(path)? else {
        return Ok(());
    };

    for result in &mut report.results {
        if result.owns_baseline
            || (matches!(result.status, Status::Failed) && !result.baseline_safe)
        {
            continue;
        }
        let before = result.diagnostics.len();
        result.diagnostics.retain(|diagnostic| {
            let fingerprint = fingerprint(diagnostic);
            let Some(count) = remaining.get_mut(&fingerprint) else {
                return true;
            };
            if *count == 0 {
                return true;
            }
            *count -= 1;
            false
        });
        let suppressed = before - result.diagnostics.len();
        report.suppressed += suppressed;
        if suppressed > 0
            && result.diagnostics.is_empty()
            && matches!(result.status, Status::Failed)
        {
            result.status = Status::Passed;
            result.failure_kind = None;
        }
    }
    report.refresh_summary();
    Ok(())
}

fn eligible(diagnostic: &Diagnostic) -> bool {
    diagnostic.path.is_some() && diagnostic.rule.as_deref() != Some("tool-not-installed")
}

fn fingerprint(diagnostic: &Diagnostic) -> String {
    // Stable FNV-1a. Lines and columns are intentionally excluded so harmless code
    // movement does not turn an existing finding into a new regression.
    let mut hash = 0xcbf29ce484222325_u64;
    for value in [
        Some(diagnostic.tool.as_str()),
        diagnostic.path.as_deref(),
        diagnostic.rule.as_deref(),
        Some(diagnostic.severity.as_str()),
        Some(diagnostic.message.as_str()),
    ] {
        for byte in value.unwrap_or("").bytes().chain(std::iter::once(0)) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::{FailureKind, RunReport, ToolResult};

    fn diagnostic(line: u64) -> Diagnostic {
        Diagnostic {
            tool: "swiftlint".to_owned(),
            path: Some("App.swift".to_owned()),
            line: Some(line),
            column: Some(1),
            severity: "warning".to_owned(),
            message: "Example".to_owned(),
            rule: Some("example".to_owned()),
        }
    }

    #[test]
    fn fingerprint_survives_line_movement() {
        assert_eq!(fingerprint(&diagnostic(2)), fingerprint(&diagnostic(200)));
    }

    #[test]
    fn migration_is_a_dry_run_until_every_rename_is_verified() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("baseline.json");
        let mut report = RunReport {
            schema_version: crate::runner::OK_REPORT_SCHEMA_VERSION,
            results: vec![result(vec![diagnostic(2)])],
            summary: Default::default(),
            validation: None,
            scope: None,
            suppressed: 0,
            skipped: Vec::new(),
            unchanged: Vec::new(),
            duration_ms: 0,
            execution: Default::default(),
        };
        create(&report, &path, false).unwrap();
        let bytes = fs::read(&path).unwrap();
        let tool = report.results[0].diagnostics[0].tool.clone();
        report.results[0].diagnostics[0].rule = Some("renamed".into());
        migrate(&report, &path, &tool, false).unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes);
        let mut changed = report.clone();
        changed.results[0].diagnostics[0].severity = "other".into();
        assert!(migrate(&changed, &path, &tool, true).is_err());
        changed.results[0]
            .diagnostics
            .push(report.results[0].diagnostics[0].clone());
        assert!(migrate(&changed, &path, &tool, true).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        migrate(&report, &path, &tool, true).unwrap();
        apply(&mut report, &path).unwrap();
        assert_eq!(report.suppressed, 1);
    }

    #[test]
    fn occurrence_counts_do_not_hide_new_duplicates() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("baseline.json");
        let initial = RunReport {
            schema_version: crate::runner::OK_REPORT_SCHEMA_VERSION,
            results: vec![result(vec![diagnostic(2)])],
            summary: Default::default(),
            validation: None,
            scope: None,
            suppressed: 0,
            skipped: Vec::new(),
            unchanged: Vec::new(),
            duration_ms: 0,
            execution: Default::default(),
        };
        create(&initial, &path, false).unwrap();

        let mut current = RunReport {
            schema_version: crate::runner::OK_REPORT_SCHEMA_VERSION,
            results: vec![result(vec![diagnostic(4), diagnostic(8)])],
            summary: Default::default(),
            validation: None,
            scope: None,
            suppressed: 0,
            skipped: Vec::new(),
            unchanged: Vec::new(),
            duration_ms: 0,
            execution: Default::default(),
        };
        apply(&mut current, &path).unwrap();
        assert_eq!(current.suppressed, 1);
        assert_eq!(current.results[0].diagnostics.len(), 1);
        assert!(matches!(current.results[0].status, Status::Failed));
    }

    #[test]
    fn unsafe_execution_failures_preserve_existing_findings() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("baseline.json");
        let mut report =
            RunReport::new(vec![result(vec![diagnostic(2)])], None, Default::default());
        create(&report, &path, false).unwrap();
        report.results[0].baseline_safe = false;

        apply(&mut report, &path).unwrap();

        assert_eq!(report.suppressed, 0);
        assert_eq!(report.results[0].diagnostics.len(), 1);
        assert!(report.failed());
        assert_eq!(report.summary.failed, 1);
    }

    #[test]
    fn fully_suppressed_failures_pass_without_a_failure_kind() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("baseline.json");
        let mut report =
            RunReport::new(vec![result(vec![diagnostic(2)])], None, Default::default());
        report.results[0].failure_kind = Some(FailureKind::Code);
        create(&report, &path, false).unwrap();

        apply(&mut report, &path).unwrap();

        assert!(matches!(report.results[0].status, Status::Passed));
        assert!(report.results[0].failure_kind.is_none());
        assert!(!report.failed());
    }

    #[test]
    fn incomplete_findings_never_become_a_baseline() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("baseline.json");
        let mut unreadable = result(vec![diagnostic(2)]);
        unreadable.name = "ESLint".to_owned();
        unreadable.baseline_safe = false;
        let report = RunReport::new(
            vec![result(vec![diagnostic(4)]), unreadable],
            None,
            Default::default(),
        );

        let error = create(&report, &path, false).unwrap_err().to_string();

        assert!(error.contains("cannot create a safe baseline"), "{error}");
        assert!(error.contains("ESLint"), "{error}");
        assert!(!error.contains("SwiftLint"), "{error}");
        assert!(!path.exists());
    }

    fn result(diagnostics: Vec<Diagnostic>) -> ToolResult {
        ToolResult {
            tool: "swiftlint".to_owned(),
            name: "SwiftLint".to_owned(),
            status: Status::Failed,
            failure_kind: None,
            duration_ms: 1,
            command: "swiftlint".to_owned(),
            diagnostics,
            output: String::new(),
            output_truncated: false,
            guidance: None,
            cached: false,
            owns_baseline: false,
            baseline_safe: true,
            executed: true,
        }
    }
}
