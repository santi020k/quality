//! Quality 6 runs a policy without `profile` as `recommended` and requires a documented
//! `reason` for every disabled task and built-in tool. This audit previews the automatic checks
//! the resolved policy runs, without running them or any project code, and lists opt-outs that
//! still need a reason. It never writes a reason: only the repository owner knows why a check
//! is off.

use std::path::Path;

use yaml_serde::Value;

use super::Finding;
use crate::cli::PresetProfile;
use crate::config::{Config, Legacy};
use crate::project::Project;

const AREA: &str = "defaults";

pub(super) fn audit(root: &Path, text: &str) -> Vec<Finding> {
    // Quality 5 input loads without reasons; an invalid policy is reported by the config check.
    let Ok(config) = Config::from_text_with(text, &root.join("quality.yml"), Legacy::Accept) else {
        return Vec::new();
    };
    let mut findings = Vec::new();
    let undocumented = config.undocumented_opt_outs();
    if let Some(first) = undocumented.first() {
        let names: Vec<String> = undocumented.iter().map(|id| format!("`{id}`")).collect();
        findings.push(Finding::action(
            AREA,
            format!(
                "{} {} disabled without a reason, which Quality 6 rejects.",
                names.join(", "),
                if names.len() == 1 { "is" } else { "are" }
            ),
            format!(
                "Replace `off` or `enabled: false` with `{{ enabled: false, reason: \"…\" }}` and write why the check is off, for example `{first}: {{ enabled: false, reason: \"…\" }}`. `quality migrate --write` does not fill in reasons."
            ),
        ));
    }
    findings.extend(automatic(root, text, config));
    findings
}

fn automatic(root: &Path, text: &str, mut config: Config) -> Option<Finding> {
    let local = yaml_serde::from_str::<Value>(text)
        .ok()?
        .get("profile")
        .is_some();
    if local || config.profile == Some(PresetProfile::Minimal) {
        return None;
    }
    preview(root, &mut config, false)
}

pub(super) fn audit_missing(root: &Path) -> Option<Finding> {
    preview(root, &mut Config::default(), true)
}

fn preview(root: &Path, config: &mut Config, missing: bool) -> Option<Finding> {
    let inherited = match (config.profile, &config.inherited) {
        (None, _) => None,
        (Some(profile), Some(preset)) => Some(format!(
            "quality.yml inherits `profile: {profile}` from `extends: {}`",
            preset.reference
        )),
        (Some(_), None) => return None,
    };
    let project = Project::discover(root).ok()?;
    let commands = match applicable(&project, config) {
        Ok(commands) => commands,
        Err(error) => {
            return Some(Finding::action(
                AREA,
                format!("{error:#}"),
                "Review the automatic checks with `quality check --dry-run`.",
            ));
        }
    };
    Some(match (inherited, commands.is_empty()) {
        (Some(source), true) => Finding::ready(
            AREA,
            format!("{source}, which adds no automatic checks here."),
        ),
        (Some(source), false) => Finding::ready(
            AREA,
            format!(
                "{source}, which adds these automatic checks (not run by this audit): {}.",
                commands.join("; ")
            ),
        ),
        (None, true) if missing => Finding::ready(
            AREA,
            "Without quality.yml, Quality 6 runs the defaults as `recommended`, which adds no automatic checks here.",
        ),
        (None, false) if missing => Finding::review(
            AREA,
            format!(
                "No quality.yml, so Quality 6 runs the defaults as `recommended` and adds these automatic checks (not run by this audit): {}.",
                commands.join("; ")
            ),
            "Keep them, or create quality.yml and opt out of one with `tasks.<id>: { enabled: false, reason: \"…\" }`, or of all with `profile: minimal` and `profile_reason: \"…\"`.",
        ),
        (None, true) => Finding::ready(
            AREA,
            "quality.yml has no `profile`; Quality 6 runs it as `recommended`, which adds no automatic checks here.",
        ),
        (None, false) => Finding::review(
            AREA,
            format!(
                "quality.yml has no `profile`, so Quality 6 runs it as `recommended` and adds these automatic checks (not run by this audit): {}.",
                commands.join("; ")
            ),
            "Keep them, or opt out of one with `tasks.<id>: { enabled: false, reason: \"…\" }`, or of all with `profile: minimal` and `profile_reason: \"…\"`. Record the choice with `quality init --upgrade`.",
        ),
    })
}

/// The automatic tasks that `quality check` adds to the resolved policy, described as
/// `` `id`: `command` ``. Discovery only reads files. Existing tasks, including disabled ones,
/// keep their IDs, so an opt-out is never previewed.
fn applicable(project: &Project, config: &mut Config) -> anyhow::Result<Vec<String>> {
    let added = crate::workflow::expand(project, config, false)?;
    Ok(added
        .iter()
        .map(|id| {
            let task = &config.tasks[id];
            let command = std::iter::once(task.command.display().to_string())
                .chain(task.args.iter().cloned())
                .collect::<Vec<_>>()
                .join(" ");
            match &task.working_directory {
                Some(directory) => format!("`{id}`: `{command}` in {}", directory.display()),
                None => format!("`{id}`: `{command}`"),
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrate::Status;

    fn audited(files: &[(&str, &str)]) -> Vec<Finding> {
        let directory = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = directory.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let policy = files
            .iter()
            .find(|(path, _)| *path == "quality.yml")
            .unwrap()
            .1;
        audit(directory.path(), policy)
    }

    const PACKAGE: (&str, &str) = (
        "package.json",
        r#"{"packageManager":"pnpm@10.0.0","scripts":{"test":"vitest run"}}"#,
    );

    #[test]
    fn lists_disabled_tasks_and_tools_without_a_reason() {
        let policy = "version: 1\nprofile: minimal\ntools:\n  eslint: off\n  biome: {required: false, check: false}\n  knip: {enabled: false, reason: Exports are public API.}\ntasks:\n  a: off\n  b:\n    enabled: false\n  c:\n    enabled: false\n    reason: '  '\n  d:\n    enabled: false\n    reason: Runs in CI only.\n  e:\n    command: make\n";
        let findings = audited(&[("quality.yml", policy)]);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].status, Status::Action);
        assert!(
            findings[0]
                .message
                .starts_with("`tasks.a`, `tasks.b`, `tasks.c`, `tools.eslint` are disabled"),
            "{}",
            findings[0].message
        );
    }

    #[test]
    fn explicit_profile_needs_no_preview() {
        assert!(audited(&[("quality.yml", "version: 1\nprofile: minimal\n")]).is_empty());
        assert!(
            audited(&[
                ("quality.yml", "version: 1\nprofile: recommended\n"),
                PACKAGE
            ])
            .is_empty()
        );
    }

    #[test]
    fn undocumented_opt_out_still_previews_and_never_invents_reasons() {
        let findings = audited(&[
            ("quality.yml", "version: 1\ntasks:\n  lint: off\n"),
            PACKAGE,
        ]);
        assert_eq!(findings.len(), 2, "{findings:?}");
        assert!(findings[0].message.contains("`tasks.lint` is disabled"));
        assert!(
            findings[0]
                .fix
                .as_deref()
                .unwrap()
                .contains("does not fill in reasons")
        );
        assert_eq!(findings[1].status, Status::Review);
        assert!(
            findings[1].message.contains("`auto-test`: `pnpm"),
            "{}",
            findings[1].message
        );
    }

    #[test]
    fn a_policy_without_profile_previews_what_recommended_adds_except_opt_outs() {
        let findings = audited(&[("quality.yml", "version: 1\n"), PACKAGE]);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].status, Status::Review);
        assert!(findings[0].message.contains("runs it as `recommended`"));
        let fix = findings[0].fix.as_deref().unwrap();
        assert!(
            fix.contains("`profile: minimal` and `profile_reason: \"…\"`")
                && fix.contains("enabled: false, reason:"),
            "{fix}"
        );
        assert!(
            findings[0].message.contains("`auto-test`"),
            "{}",
            findings[0].message
        );

        let opted_out =
            "version: 1\ntasks:\n  auto-test: {enabled: false, reason: Tests run in CI.}\n";
        let findings = audited(&[("quality.yml", opted_out), PACKAGE]);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(
            !findings[0].message.contains("auto-test"),
            "{}",
            findings[0].message
        );
    }

    #[test]
    fn an_inherited_profile_previews_the_tasks_that_apply() {
        let files = [
            ("quality.yml", "version: 1\nextends: team.yml\n"),
            (
                "team.yml",
                "profile: recommended\ntools:\n  eslint: {enabled: false, reason: Pawl lints it.}\n",
            ),
            PACKAGE,
        ];
        let findings = audited(&files);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].status, Status::Ready);
        let message = &findings[0].message;
        assert!(
            message.contains("inherits `profile: recommended` from `extends: team.yml`"),
            "{message}"
        );
        assert!(message.contains("`auto-test`"), "{message}");

        let files = [
            ("quality.yml", "version: 1\nextends: team.yml\n"),
            ("team.yml", "profile: minimal\n"),
            PACKAGE,
        ];
        assert!(audited(&files).is_empty());
    }
}
