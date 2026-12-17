//! SARIF reports for code scanning.

use std::fmt::Write;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::json;

use super::{github_workspace, report_path};
use crate::cli::Severity;
use crate::runner::{FailureKind, RunReport, Status};

pub fn write_sarif(
    report: &RunReport,
    path: &Path,
    report_level: Severity,
    root: &Path,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("could not create report directory {}", parent.display()))?;
    }
    let serialized = serde_json::to_vec_pretty(&to_sarif(report, report_level, root))?;
    crate::atomic::write(path, &serialized)
        .with_context(|| format!("could not write SARIF report to {}", path.display()))?;
    Ok(())
}

fn artifact_uri(path: &str) -> String {
    let windows_drive = path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && path.as_bytes().get(1..3) == Some(b":/");
    let mut uri = if windows_drive {
        "file:///".to_owned()
    } else if path.starts_with("//") {
        "file:".to_owned()
    } else if path.starts_with('/') {
        "file://".to_owned()
    } else {
        String::new()
    };
    for (index, byte) in path.bytes().enumerate() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) || windows_drive && index == 1 {
            uri.push(char::from(byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri
}

pub(super) fn to_sarif(
    report: &RunReport,
    report_level: Severity,
    root: &Path,
) -> serde_json::Value {
    let workspace = github_workspace();
    let runs = report
        .results
        .iter()
        .map(|tool_result| {
            let results = tool_result
                .diagnostics
                .iter()
                .filter(|diagnostic| report_level.includes(&diagnostic.severity))
                .map(|diagnostic| {
                    let mut result = json!({
                        "level": sarif_level(&diagnostic.severity),
                        "message": { "text": diagnostic.message }
                    });
                    if let Some(rule) = &diagnostic.rule {
                        result["ruleId"] = json!(rule);
                    }
                    if let Some(path) = &diagnostic.path {
                        let mut region = json!({});
                        if let Some(line) = diagnostic.line.filter(|line| *line > 0) {
                            region["startLine"] = json!(line);
                        }
                        if let Some(column) = diagnostic.column.filter(|column| *column > 0) {
                            region["startColumn"] = json!(column);
                        }
                        result["locations"] = json!([{
                            "physicalLocation": {
                                "artifactLocation": {
                                    "uri": artifact_uri(&report_path(root, path, workspace.as_deref()))
                                },
                                "region": region
                            }
                        }]);
                    }
                    result
                })
                .collect::<Vec<_>>();
            let mut run = json!({
                "tool": {
                    "driver": {
                        "name": tool_result.name
                    }
                },
                "invocations": [{
                    "executionSuccessful": (tool_result.executed || tool_result.cached) && !tool_result.output_truncated && (
                        matches!(tool_result.status, Status::Passed) ||
                        tool_result.baseline_safe && matches!(tool_result.failure_kind, Some(FailureKind::Code))
                    ),
                    "commandLine": tool_result.command
                }],
                "results": results
            });
            let mut properties = json!({ "qualityExecuted": tool_result.executed });
            if tool_result.cached {
                properties["qualityCached"] = json!(true);
            }
            if let Some(scope) = &report.scope {
                properties["qualityScope"] = json!(scope);
            }
            run["properties"] = properties;
            run
        })
        .collect::<Vec<_>>();
    json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": runs
    })
}

fn sarif_level(severity: &str) -> &str {
    match severity {
        "error" => "error",
        "warning" => "warning",
        _ => "note",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::tests::tool_result;

    #[test]
    fn report_paths_rebase_nested_projects_and_encode_uri_bytes() {
        assert_eq!(artifact_uri("sample:part.ts"), "sample%3Apart.ts");
        assert_eq!(artifact_uri("/tmp/a b.ts"), "file:///tmp/a%20b.ts");
        assert_eq!(artifact_uri("C:/work/a.ts"), "file:///C:/work/a.ts");
        assert_eq!(
            artifact_uri("//server/share/a.ts"),
            "file://server/share/a.ts"
        );
        let workspace = std::env::temp_dir().join("quality-workspace");
        let root = workspace.join("packages/app");
        assert_eq!(
            report_path(&root, "src/file.ts", Some(&workspace)),
            "packages/app/src/file.ts"
        );
        assert_eq!(report_path(&root, "src/file.ts", None), "src/file.ts");
        assert_eq!(
            artifact_uri("src/café #1%.ts"),
            "src/caf%C3%A9%20%231%25.ts"
        );
    }

    #[test]
    fn sarif_distinguishes_complete_findings_from_execution_failure() {
        for (kind, safe, truncated, expected) in [
            (FailureKind::Code, true, false, true),
            (FailureKind::Code, false, false, false),
            (FailureKind::Code, true, true, false),
            (FailureKind::Environment, false, false, false),
        ] {
            let mut result = tool_result(true);
            result.status = Status::Failed;
            result.failure_kind = Some(kind);
            result.baseline_safe = safe;
            result.output_truncated = truncated;
            let report = RunReport::new(
                vec![result],
                None,
                crate::runner::ExecutionSettings::default(),
            );
            let sarif = to_sarif(&report, Severity::Info, Path::new("."));
            assert_eq!(
                sarif["runs"][0]["invocations"][0]["executionSuccessful"],
                expected
            );
        }
    }

    #[test]
    fn sarif_marks_each_run_with_whether_it_executed() {
        let executed_report = RunReport::new(
            vec![tool_result(true)],
            None,
            crate::runner::ExecutionSettings::default(),
        );
        let missing_report = RunReport::new(
            vec![tool_result(false)],
            None,
            crate::runner::ExecutionSettings::default(),
        );

        let executed_sarif = to_sarif(&executed_report, Severity::Info, Path::new("."));
        let missing_sarif = to_sarif(&missing_report, Severity::Info, Path::new("."));

        assert_eq!(
            executed_sarif["runs"][0]["properties"]["qualityExecuted"],
            json!(true)
        );
        assert_eq!(
            missing_sarif["runs"][0]["properties"]["qualityExecuted"],
            json!(false)
        );

        // A cache hit started no process, but its replayed pass succeeded.
        let mut cached = tool_result(false);
        cached.status = Status::Passed;
        cached.cached = true;
        cached.guidance = None;
        let cached_report = RunReport::new(
            vec![cached],
            None,
            crate::runner::ExecutionSettings::default(),
        );
        let cached_sarif = to_sarif(&cached_report, Severity::Info, Path::new("."));
        let run = &cached_sarif["runs"][0];
        assert_eq!(run["properties"]["qualityExecuted"], json!(false));
        assert_eq!(run["properties"]["qualityCached"], json!(true));
        assert_eq!(run["invocations"][0]["executionSuccessful"], json!(true));
        assert!(executed_sarif["runs"][0]["properties"]["qualityCached"].is_null());
    }

    #[test]
    fn sarif_properties_still_carry_the_scope_alongside_the_execution_marker() {
        let scope = crate::runner::RunScope {
            mode: Some("changed"),
            base: Some("origin/main".to_owned()),
            rerun_base: None,
            files: Some(3),
            only: vec!["eslint".to_owned()],
            exclude: Vec::new(),
        };
        let report = RunReport::new(
            vec![tool_result(true)],
            Some(scope),
            crate::runner::ExecutionSettings::default(),
        );

        let sarif = to_sarif(&report, Severity::Info, Path::new("."));

        assert_eq!(
            sarif["runs"][0]["properties"]["qualityExecuted"],
            json!(true)
        );
        assert_eq!(
            sarif["runs"][0]["properties"]["qualityScope"]["only"],
            json!(["eslint"])
        );
    }
}
