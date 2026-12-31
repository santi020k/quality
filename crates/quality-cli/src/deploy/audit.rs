//! Keep source validation out of publication. Inspect the effective configuration
//! and workflow steps as data. Never run a project command to discover what it does.
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use self::condition::Guard;
use super::policy;
use crate::cli::{CiCommand, CiOutputFormat, Command, DeployCommand, ReleaseCommand};
use crate::config::Config;

mod condition;

pub(crate) fn preflight(root: &Path, command: &Command) -> Result<()> {
    // A custom deploy script can hide a nested Quality invocation from static inspection.
    let check = matches!(
        command,
        Command::Check(_)
            | Command::Perf {
                command: crate::cli::PerfCommand::Check(_)
            }
    );
    let validation = check
        || matches!(
            command,
            Command::Ci {
                command: CiCommand::Local { .. }
            } | Command::Impact {
                command: crate::cli::ImpactCommand::Run { .. }
            }
        );
    if validation && std::env::var_os("QUALITY_DEPLOY_REVISION").is_some() {
        bail!("move source validation to CI before deployment and publish its verified output");
    }
    // Check and doctor inspect their resolved configuration and include policy
    // findings in their own reports. The recursion guard above still applies.
    if check {
        return Ok(());
    }
    if !validation
        && !matches!(
            command,
            Command::Deploy {
                command: DeployCommand::Plan { .. }
                    | DeployCommand::Build { .. }
                    | DeployCommand::Run { .. }
            } | Command::Release {
                command: ReleaseCommand::Check { .. } | ReleaseCommand::Publish { .. }
            }
        )
    {
        return Ok(());
    }
    require_clean(root, &Config::load_or_default(root)?)
}

pub(crate) fn require_clean(root: &Path, config: &Config) -> Result<()> {
    enforce(&inspect(root, config)?)
}

pub(crate) fn enforce(findings: &[String]) -> Result<()> {
    if !findings.is_empty() {
        bail!("deployment policy failed:\n  {}", findings.join("\n  "));
    }
    Ok(())
}

pub(super) fn report(root: &Path, config: &Config, format: CiOutputFormat) -> Result<bool> {
    let findings = inspect(root, config)?;
    let ok = findings.is_empty();
    match format {
        CiOutputFormat::Pretty if ok => {
            println!("No repeated deployment checks or builds detected.")
        }
        CiOutputFormat::Pretty => {
            for finding in findings {
                println!("{finding}");
            }
        }
        CiOutputFormat::Json => println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "schema_version": 1, "ok": ok, "findings": findings,
            }))?
        ),
    }
    Ok(ok)
}

pub(crate) fn inspect(root: &Path, config: &Config) -> Result<Vec<String>> {
    // The root package lifecycle publishes regardless of the configured targets.
    // Skip the scripts that a target already reported.
    let (mut findings, inspected) = match &config.deploy {
        Some(settings) => policy::violations(root, settings)?,
        None => Default::default(),
    };
    if policy::root_deploy_validates(root, inspected)? {
        findings.push(
            "package.json deploy scripts run source validation. Move it to required CI before deployment.".to_owned(),
        );
    }
    if let Some(steps) = config
        .release
        .as_ref()
        .and_then(|release| release.before_publish.as_ref())
    {
        for (index, step) in steps.iter().enumerate() {
            if policy::validates(root, &step.command, &step.args)? {
                findings.push(format!("quality.yml release.before_publish step {} runs source validation. Move it to a required CI job before publication.", index + 1));
            }
        }
    }

    let directory = root.join(".github/workflows");
    let entries = match fs::read_dir(&directory) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(findings),
        result => result.with_context(|| format!("could not read {}", directory.display()))?,
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("yml" | "yaml")
        ) && entry.file_type()?.is_file()
        {
            paths.push(path);
        }
    }
    paths.sort();
    let mut scripts = policy::WorkflowScripts::new(root);
    for path in paths {
        let text =
            fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
        let workflow: Value = yaml_serde::from_str(&text)
            .with_context(|| format!("invalid workflow in {}", path.display()))?;
        let file = path.strip_prefix(root)?.display();
        for (job, data) in workflow["jobs"].as_object().into_iter().flatten() {
            if missing_ci_dependency(data) {
                findings.push(format!("{file} job `{job}` must pass `validated-sha` from a required CI job. Set `needs: ci` and use `${{{{ needs.ci.outputs.validated-sha }}}}`."));
            }
            let Some(steps) = data["steps"].as_array() else {
                continue;
            };
            // Each `run` script counts directly and through the package scripts
            // it runs from its working directory, for publication and validation alike.
            let effects = steps
                .iter()
                .map(|step| match step["run"].as_str() {
                    Some(run) => scripts.effects(
                        working_directory(root, &workflow, data, step).as_deref(),
                        run,
                    ),
                    None => Ok(policy::Effects::default()),
                })
                .collect::<Result<Vec<_>>>()?;
            // A validation step is safe only if it cannot run with any publisher in this job.
            let publishers: Vec<Guard<'_>> = steps
                .iter()
                .zip(&effects)
                .filter(|(_, effects)| effects.publication)
                .map(|(step, _)| condition::guard(step))
                .filter(|guard| !matches!(guard, Guard::Never))
                .collect();
            if publishers.is_empty() {
                continue;
            }
            for (index, (step, effects)) in steps.iter().zip(&effects).enumerate() {
                if !effects.validation {
                    continue;
                }
                let guard = condition::guard(step);
                if publishers
                    .iter()
                    .any(|publisher| !condition::exclusive(&guard, publisher))
                {
                    findings.push(format!("{file} job `{job}` step {} runs source validation alongside publication. Move it to a required CI job and reuse the verified build.", index + 1));
                }
            }
        }
    }
    Ok(findings)
}

/// The directory a `run` step starts in: the step's `working-directory`, else the
/// job's and then the workflow's `defaults.run.working-directory`, else the checkout.
/// An expression has no static value, so its package scripts are not followed.
fn working_directory(root: &Path, workflow: &Value, job: &Value, step: &Value) -> Option<PathBuf> {
    let configured = [
        &step["working-directory"],
        &job["defaults"]["run"]["working-directory"],
        &workflow["defaults"]["run"]["working-directory"],
    ]
    .into_iter()
    .find(|value| !value.is_null());
    match configured {
        None => Some(root.to_owned()),
        Some(value) => value
            .as_str()
            .filter(|path| !path.contains("${{"))
            .map(|path| root.join(path)),
    }
}

/// A caller passing its own SHA can match the build without ever running CI.
/// Check the wiring here. The protected caller defines which checks are required.
fn missing_ci_dependency(job: &Value) -> bool {
    let Some(reference) = job["uses"].as_str().and_then(|name| {
        name.strip_prefix("santi020k/quality/.github/workflows/reusable-deploy.yml@")
    }) else {
        return false;
    };
    let revision = &job["with"]["validated-sha"];
    // Older pins have no such input. GitHub requires it for v6 commit pins.
    if revision.is_null() && reference != "v6" && !reference.starts_with("v6.") {
        return false;
    }
    let Some(expression) = revision
        .as_str()
        .and_then(|value| value.trim().strip_prefix("${{"))
        .and_then(|value| value.strip_suffix("}}"))
    else {
        return true;
    };
    let parts: Vec<_> = expression.trim().split('.').collect();
    let ["needs", id, "outputs", output] = parts.as_slice() else {
        return true;
    };
    let identifier = |value: &str| {
        !value.is_empty()
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    };
    let needs = &job["needs"];
    !identifier(id)
        || !identifier(output)
        || !(needs == *id
            || needs
                .as_array()
                .is_some_and(|jobs| jobs.iter().any(|job| job == *id)))
}

#[cfg(test)]
mod tests {
    use super::{inspect, missing_ci_dependency};
    use crate::config::Config;
    use serde_json::json;
    use std::fs;
    use std::path::Path;

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn workflow_findings(root: &Path, workflow: &str) -> Vec<String> {
        write(root, ".github/workflows/release.yml", workflow);
        inspect(root, &Config::default()).unwrap()
    }

    #[test]
    fn v6_follows_package_scripts_run_by_a_publishing_workflow() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        write(
            root,
            "package.json",
            r#"{"scripts":{"ci":"npm run lint:all","lint:all":"eslint .","ship":"echo ok"}}"#,
        );
        write(root, "web/package.json", r#"{"scripts":{"ci":"echo ok"}}"#);
        let job = |extra: &str, run: &str| {
            format!(
                "{extra}jobs:\n  publish:\n    runs-on: ubuntu-latest\n    steps:\n      - run: {run}\n      - run: npm publish\n"
            )
        };
        let flagged = |findings: Vec<String>| findings.iter().any(|f| f.contains("step 1"));

        assert!(flagged(workflow_findings(root, &job("", "npm run ci"))));
        // Each script resolves in the directory where the step starts.
        assert!(!flagged(workflow_findings(
            root,
            &job(
                "defaults:\n  run:\n    working-directory: web\n",
                "npm run ci"
            )
        )));
        assert!(flagged(workflow_findings(
            root,
            "jobs:\n  publish:\n    runs-on: ubuntu-latest\n    defaults:\n      run:\n        working-directory: web\n    steps:\n      - run: npm run ci\n        working-directory: .\n      - run: npm publish\n"
        )));
        // Scripts without validation and unresolved directories are not findings.
        assert!(!flagged(workflow_findings(root, &job("", "npm run ship"))));
        assert!(!flagged(workflow_findings(
            root,
            &job(
                "defaults:\n  run:\n    working-directory: ${{ inputs.dir }}\n",
                "npm run ci"
            )
        )));
        // A manifest outside the repository is never read.
        let outside = tempfile::tempdir().unwrap();
        write(
            outside.path(),
            "package.json",
            r#"{"scripts":{"ci":"eslint ."}}"#,
        );
        let escape = outside.path().display().to_string();
        assert!(!flagged(workflow_findings(
            root,
            &job(
                &format!("defaults:\n  run:\n    working-directory: '{escape}'\n"),
                "npm run ci"
            )
        )));
    }

    #[test]
    fn shared_deploy_requires_a_revision_from_a_dependency() {
        let mut job = json!({"uses":"santi020k/quality/.github/workflows/reusable-deploy.yml@v6", "needs":"ci"});
        assert!(missing_ci_dependency(&job));
        for value in [
            "${{ github.sha }}",
            "${{ needs.other.outputs.sha }}",
            "${{ needs.ci.outputs.sha || github.sha }}",
        ] {
            job["with"]["validated-sha"] = json!(value);
            assert!(missing_ci_dependency(&job));
        }
        job["with"]["validated-sha"] = json!("${{ needs.ci.outputs.validated-sha }}");
        assert!(!missing_ci_dependency(&job));
        job["needs"] = json!(["plan", "ci"]);
        assert!(!missing_ci_dependency(&job));
    }
}
