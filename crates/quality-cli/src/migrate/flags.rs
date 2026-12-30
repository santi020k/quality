//! Find literal invocations in scripts and workflow steps without executing shell code.
use std::fs;
use std::path::Path;

use serde_json::Value;

use super::Finding;

pub(super) fn audit(root: &Path, files: &[(String, String)], major: u64) -> Vec<Finding> {
    let v6 = major >= 6;
    let mut findings = Vec::new();
    if let Some(manifest) = fs::read_to_string(root.join("package.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    {
        for (name, script) in manifest["scripts"].as_object().into_iter().flatten() {
            if let Some(text) = script.as_str() {
                inspect(
                    &mut findings,
                    &format!("package.json scripts.{name}"),
                    text,
                    v6,
                );
            }
        }
    }
    if let Some(mut config) = fs::read_to_string(root.join("quality.yml"))
        .ok()
        .and_then(|text| {
            super::Config::parse_effective_with(&text, root, super::Legacy::Accept).ok()
        })
    {
        // Quality 4 `custom` adapters run as tasks, so audit their commands too. An invalid
        // adapter stays unconverted and is reported by the `custom` audit instead.
        let _ = config.absorb_legacy_custom();
        for (event, hook) in config.hooks {
            for (index, step) in hook.steps.iter().enumerate() {
                inspect_args(
                    &mut findings,
                    &format!("quality.yml hooks.{event} step {}", index + 1),
                    &step.command,
                    &step.args,
                    v6,
                );
            }
        }
        for (name, task) in config.tasks {
            inspect_args(
                &mut findings,
                &format!("quality.yml tasks.{name}"),
                &task.command,
                &task.args,
                v6,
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
                        v6,
                    );
                }
            }
        }
    }
    findings
}

fn inspect(findings: &mut Vec<Finding>, location: &str, text: &str, v6: bool) {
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
        inspect_quality(findings, location, args, v6);
    }
}

fn inspect_args(
    findings: &mut Vec<Finding>,
    location: &str,
    program: &Path,
    args: &[String],
    v6: bool,
) {
    if program.file_stem().is_some_and(|name| name == "quality") {
        let words: Vec<_> = args
            .iter()
            .map(String::as_str)
            .take_while(|arg| *arg != "--")
            .collect();
        inspect_quality(findings, location, &words, v6);
    }
}

fn inspect_quality(findings: &mut Vec<Finding>, location: &str, args: &[&str], v6: bool) {
    let args = match args {
        ["--root", _, rest @ ..] => rest,
        [first, rest @ ..] if first.starts_with("--root=") => rest,
        other => other,
    };
    if let ["deploy", "migrate", rest @ ..] = args {
        let command = if rest.contains(&"--write") {
            "quality deploy migrate --write"
        } else {
            "quality deploy migrate"
        };
        let state = if v6 {
            "was removed in Quality 6"
        } else {
            "is deprecated and removed in Quality 6"
        };
        findings.push(super::legacy(
            "cli",
            v6,
            format!("{location} runs `{command}`, which {state}."),
            "Replace it with `quality migrate`, which covers deployment markers, `custom` adapters and Way aliases. Preview its report before running `quality migrate --write`.",
        ));
        return;
    }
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
        let found = audit(directory.path(), &[], 5);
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
            false,
        );
        assert_eq!(found.len(), 3);
        for (item, expected) in found.iter().zip(["--sarif", "--json", "--format json"]) {
            assert!(item.fix.as_deref().unwrap().contains(expected));
        }
    }

    #[test]
    fn reports_deploy_migrate_everywhere_by_release() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("package.json"),
            r#"{"scripts":{"markers":"quality --root app deploy migrate --write"}}"#,
        )
        .unwrap();
        fs::write(directory.path().join("quality.yml"), "version: 1\ntasks:\n  markers:\n    command: quality\n    args: [--root=app, deploy, migrate]\nhooks:\n  pre-push:\n    steps:\n      - command: quality\n        args: [deploy, migrate, --write]\ncustom:\n  acme:\n    name: ACME\n    command: quality\n    extensions: [md]\n    check_args: [deploy, migrate]\n").unwrap();
        let workflow = (
            ".github/workflows/ci.yml".to_owned(),
            "jobs:\n  build:\n    steps:\n      - run: pnpm exec quality deploy migrate --write\n"
                .to_owned(),
        );
        use super::super::Status;
        for (major, status) in [(5, Status::Review), (6, Status::Action)] {
            let found = audit(directory.path(), std::slice::from_ref(&workflow), major);
            let locations = [
                "scripts.markers",
                "hooks.pre-push step 1",
                "tasks.acme",
                "tasks.markers",
                "ci.yml job build step 1",
            ];
            assert_eq!(found.len(), locations.len(), "{major}");
            for (item, location) in found.iter().zip(locations) {
                assert!(item.message.contains(location), "{}", item.message);
                assert_eq!(item.status, status, "{location}");
                let fix = item.fix.as_deref().unwrap();
                assert!(fix.contains("quality migrate --write") && fix.contains("Preview"));
            }
            assert!(
                found[0]
                    .message
                    .contains("`quality deploy migrate --write`")
            );
            assert!(found[3].message.contains("`quality deploy migrate`,"));
        }
    }

    #[test]
    fn ignores_text_that_does_not_run_deploy_migrate() {
        let mut found = Vec::new();
        inspect(
            &mut found,
            "fixture",
            "quality migrate --write; echo quality deploy migrate; quality deploy status; quality check -- deploy migrate; other deploy migrate # quality deploy migrate",
            true,
        );
        assert!(found.is_empty(), "{found:?}");
    }
}
