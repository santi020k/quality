//! Find literal invocations in scripts and workflow steps without executing shell code.
use std::fs;
use std::path::Path;

use serde_json::Value;

use super::Finding;

pub(super) fn audit(root: &Path, files: &[(String, String)]) -> Vec<Finding> {
    let mut findings = Vec::new();
    if let Some(manifest) = fs::read_to_string(root.join("package.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    {
        for (name, script) in manifest["scripts"].as_object().into_iter().flatten() {
            if let Some(text) = script.as_str() {
                inspect(&mut findings, &format!("package.json scripts.{name}"), text);
            }
        }
    }
    if let Some(config) = fs::read_to_string(root.join("quality.yml"))
        .ok()
        .and_then(|text| super::Config::parse_effective(&text, root).ok())
    {
        for (event, hook) in config.hooks {
            for (index, step) in hook.steps.iter().enumerate() {
                inspect_args(
                    &mut findings,
                    &format!("quality.yml hooks.{event} step {}", index + 1),
                    &step.command,
                    &step.args,
                );
            }
        }
        for (name, task) in config.tasks {
            inspect_args(
                &mut findings,
                &format!("quality.yml tasks.{name}"),
                &task.command,
                &task.args,
            );
        }
    }
    for (path, text) in files {
        let Ok(workflow) = yaml_serde::from_str::<Value>(text) else {
            continue;
        };
        for (name, job) in workflow["jobs"].as_object().into_iter().flatten() {
            for (index, step) in job["steps"].as_array().into_iter().flatten().enumerate() {
                if let Some(text) = step["run"].as_str() {
                    inspect(
                        &mut findings,
                        &format!("{path} job {name} step {}", index + 1),
                        text,
                    );
                }
            }
        }
    }
    findings
}

fn inspect(findings: &mut Vec<Finding>, location: &str, text: &str) {
    for segment in text.replace("\\\n", " ").split(['&', '|', ';', '\n']) {
        let words: Vec<_> = segment
            .split_whitespace()
            .map(|word| word.trim_matches(['\'', '"']))
            .skip_while(|word| {
                word.contains('=') || matches!(*word, "pnpm" | "exec" | "npx" | "bunx" | "yarn")
            })
            .take_while(|word| !word.starts_with('#') && *word != "--")
            .collect();
        let Some((program, args)) = words.split_first() else {
            continue;
        };
        if program.rsplit(['/', '\\']).next() != Some("quality") {
            continue;
        }
        inspect_quality(findings, location, args);
    }
}

fn inspect_args(findings: &mut Vec<Finding>, location: &str, program: &Path, args: &[String]) {
    if program.file_stem().is_some_and(|name| name == "quality") {
        let words: Vec<_> = args
            .iter()
            .map(String::as_str)
            .take_while(|arg| *arg != "--")
            .collect();
        inspect_quality(findings, location, &words);
    }
}

fn inspect_quality(findings: &mut Vec<Finding>, location: &str, args: &[&str]) {
    let args = match args {
        ["--root", _, rest @ ..] => rest,
        [first, rest @ ..] if first.starts_with("--root=") => rest,
        other => other,
    };
    let flag = match args {
        ["check" | "format" | "fix", ..] => "--sarif",
        ["ci", "local", ..] => "--json",
        ["doctor", ..]
            if args.contains(&"--format=sarif")
                || args.windows(2).any(|w| w == ["--format", "sarif"]) =>
        {
            findings.push(Finding::action(
                "cli",
                format!("{location} requests SARIF from doctor."),
                "Use `quality doctor --format json` for the doctor report.",
            ));
            return;
        }
        _ => return,
    };
    if args
        .iter()
        .any(|arg| *arg == "--report" || arg.starts_with("--report="))
    {
        findings.push(Finding::action(
            "cli",
            format!("{location} uses the removed `--report` option."),
            format!("Replace `--report` with `{flag}` and keep the destination path."),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_direct_quality_commands_in_hooks_and_tasks() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("quality.yml"), "tasks:\n  lint:\n    command: quality\n    args: [check, --report, result.sarif]\nhooks:\n  pre-push:\n    steps:\n      - command: quality\n        args: [ci, local, --report, result.json]\n").unwrap();
        let found = audit(directory.path(), &[]);
        assert_eq!(found.len(), 2);
        assert!(found[0].message.contains("hooks.pre-push"));
        assert!(found[1].message.contains("tasks.lint"));
    }

    #[test]
    fn distinguishes_report_paths_from_thresholds_and_unrelated_commands() {
        let mut found = Vec::new();
        inspect(
            &mut found,
            "fixture",
            "pnpm exec quality check --report=a && quality ci local --report b\nquality doctor --format sarif\nquality check --report-level error; echo quality check --report a; other --report",
        );
        assert_eq!(found.len(), 3);
        for (item, expected) in found.iter().zip(["--sarif", "--json", "--format json"]) {
            assert!(item.fix.as_deref().unwrap().contains(expected));
        }
    }
}
