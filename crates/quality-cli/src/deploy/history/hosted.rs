use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::Sample;

#[derive(Deserialize)]
struct Run {
    id: u64,
    head_sha: String,
    run_attempt: u32,
    conclusion: String,
}
#[derive(Deserialize)]
struct Step {
    name: String,
    conclusion: Option<String>,
    start: Option<u64>,
    end: Option<u64>,
}
#[derive(Deserialize)]
struct Job {
    start: Option<u64>,
    end: Option<u64>,
    steps: Vec<Step>,
}

fn query<T: DeserializeOwned>(root: &Path, path: &str, filter: &str) -> Result<T> {
    let result = crate::gh::command(Path::new("gh"), root)
        .args(["api", path, "--jq", filter])
        .output()
        .context("deploy history requires gh with Actions read access")?;
    ensure!(
        result.status.success(),
        "could not read Actions history at {path}"
    );
    Ok(serde_json::from_slice(&result.stdout)?)
}

fn component(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.len() <= 160
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn classify(name: &str) -> Option<&'static str> {
    let s = name.to_ascii_lowercase();
    if s.starts_with("post ") {
        return None;
    }
    if s.contains("playwright install") || s.contains("install playwright browsers") {
        Some("browser-install")
    } else if s.contains("dry-run") || s.contains("bundle without") {
        Some("worker-dry-run")
    } else if matches!(
        s.as_str(),
        "deploy"
            | "publish, verify the live revision and record success"
            | "build, deploy and check the website"
    ) || s.starts_with("deploy ")
        || s.starts_with("deploy, check, and record ")
        || s.starts_with("build and deploy")
        || s.starts_with("run quality deploy run")
        || s.starts_with("upload website")
    {
        Some("publish")
    } else if s.starts_with("wait for the documented versions") {
        Some("npm-readiness")
    } else if s.starts_with("verify the release cli") {
        Some("verify-cli")
    } else if s.contains("setup-pnpm")
        || s.contains("setup-node")
        || s.contains("setup-quality")
        || s.contains("rust-toolchain")
        || s.contains("pnpm install")
        || s.contains("set up pnpm workspace")
        || s.starts_with("set up the pnpm workspace")
        || s.starts_with("set up node.js")
        || s.starts_with("install ")
    {
        Some("install")
    } else if s.contains("actions/checkout")
        || s.starts_with("check out ")
        || s.starts_with("checkout ")
    {
        Some("checkout")
    } else if s.starts_with("build and check the website")
        || s.starts_with("verify the production build")
        || s.starts_with("run santi020k/quality/actions/verify-website@")
    {
        Some("site-check")
    } else if s.contains("upload-artifact")
        || s.starts_with("upload ")
        || s.starts_with("transfer ")
    {
        // Generic artifact transfers. Publishing uploads matched above.
        Some("upload")
    } else if s.contains("download-artifact")
        || s.starts_with("download ")
        || s.starts_with("retrieve ")
        || (s.starts_with("restore ") && s.contains("artifact"))
    {
        Some("download")
    } else if s.contains("inspect-metadata")
        || s.contains("inspect the live")
        || (s.starts_with("inspect ") && s.contains("metadata"))
    {
        Some("inspect")
    } else if s.starts_with("build ")
        || s.contains(" run build")
        || (s.starts_with("run pnpm ") && s.ends_with(" build"))
    {
        Some("build")
    } else if s.starts_with("test ") || s.contains(" run test") {
        Some("test")
    } else if s.contains("last deployment")
        || s.contains("last recorded deployment")
        || s.contains("plan deployment")
    {
        Some("plan")
    } else {
        None
    }
}

fn append(
    repository: &str,
    workflow: &str,
    target: &str,
    run: &Run,
    jobs: Vec<Job>,
    samples: &mut Vec<Sample>,
) {
    let base = |phase: &str| Sample {
        repository: repository.into(),
        revision: run.head_sha.clone(),
        workflow: workflow.into(),
        target: Some(target.into()),
        attempt: run.run_attempt,
        phase: phase.into(),
        ..Sample::default()
    };
    let start = jobs.iter().filter_map(|j| j.start).min();
    let mut last = None;
    let mut runner = 0;
    for job in jobs {
        if let Some((begin, end)) = job.start.zip(job.end) {
            runner += end.saturating_sub(begin);
        }
        for step in job.steps {
            let Some(phase) = classify(&step.name) else {
                continue;
            };
            let passed = step.conclusion.as_deref() == Some("success");
            let skipped = step.conclusion.as_deref() == Some("skipped");
            if phase == "publish" && passed {
                last = last.max(job.end);
            }
            let ms = step
                .start
                .zip(step.end)
                .map(|(a, b)| b.saturating_sub(a) * 1000);
            if ms.is_none() && passed {
                continue;
            }
            samples.push(Sample {
                duration_ms: ms,
                passed: Some(passed),
                skip_reason: skipped.then(|| "skipped".into()),
                ..base(phase)
            });
        }
    }
    let success = run.conclusion == "success";
    let elapsed = if target == "ci" {
        None
    } else {
        start.zip(last).map(|(a, b)| b.saturating_sub(a) * 1000)
    };
    samples.push(Sample {
        duration_ms: Some(runner * 1000),
        passed: Some(success),
        ..base("runner")
    });
    if target != "ci" {
        samples.push(Sample {
            duration_ms: elapsed,
            passed: Some(success),
            skip_reason: (success && elapsed.is_none()).then(|| "no publish step".into()),
            ..base("deployment")
        });
    }
}

pub(super) fn collect(
    root: &Path,
    repository: &str,
    workflows: &[String],
    limit: u8,
    samples: &mut Vec<Sample>,
) -> Result<()> {
    ensure!(
        repository.split('/').count() == 2 && repository.split('/').all(component),
        "expected OWNER/REPO"
    );
    let mut seen = std::collections::BTreeSet::new();
    for mapping in workflows {
        let (target, file) = mapping
            .split_once('=')
            .context("expected TARGET=WORKFLOW.yml")?;
        ensure!(
            component(target)
                && component(file)
                && (file.ends_with(".yml") || file.ends_with(".yaml")),
            "expected TARGET=WORKFLOW.yml"
        );
        ensure!(seen.insert(file), "duplicate workflow");
        let runs: Vec<Run> = query(
            root,
            &format!(
                "repos/{repository}/actions/workflows/{file}/runs?branch=main&status=completed&per_page={limit}"
            ),
            "[.workflow_runs[] | {id,head_sha,run_attempt,conclusion}]",
        )?;
        for run in runs.into_iter().rev() {
            let mut jobs = Vec::new();
            for page in 1.. {
                let path = format!(
                    "repos/{repository}/actions/runs/{}/attempts/{}/jobs?per_page=100&page={page}",
                    run.id, run.run_attempt
                );
                let batch: Vec<Job> = query(
                    root,
                    &path,
                    r#"[.jobs[]|{start:(.started_at | if . then fromdateiso8601 else null end),end:(.completed_at | if . then fromdateiso8601 else null end),steps:[.steps[]?|{name,conclusion,start:(.started_at | if . then fromdateiso8601 else null end),end:(.completed_at | if . then fromdateiso8601 else null end)}]}]"#,
                )?;
                let done = batch.len() < 100;
                jobs.extend(batch);
                if done {
                    break;
                }
            }
            append(repository, file, target, &run, jobs, samples);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recognizes_shared_publish_and_website_verification_steps() {
        let run = Run {
            id: 1,
            head_sha: "a".repeat(40),
            run_attempt: 1,
            conclusion: "success".into(),
        };
        let step = |name: &str| Step {
            name: name.into(),
            conclusion: Some("success".into()),
            start: Some(4),
            end: Some(6),
        };
        let mut samples = Vec::new();
        let job = Job {
            start: Some(1),
            end: Some(9),
            steps: vec![
                step("Run santi020k/quality/actions/verify-website@abc"),
                step("Publish, verify the live revision and record success"),
            ],
        };
        append("a/b", "deploy.yml", "site", &run, vec![job], &mut samples);
        assert_eq!(samples[0].phase, "site-check");
        assert_eq!(samples[1].phase, "publish");
        let deployment = samples.last().unwrap();
        assert_eq!(deployment.phase, "deployment");
        assert_eq!(deployment.duration_ms, Some(8000));
        assert!(deployment.skip_reason.is_none());
        for name in [
            "Deploy",
            "Deploy, check, and record website",
            "Build, deploy and check the website",
        ] {
            assert_eq!(classify(name), Some("publish"));
        }
        assert_eq!(classify("Report a pending Worker deployment"), None);
    }

    #[test]
    fn excludes_non_deployments_and_counts_parallel_work_separately() {
        let mut out = Vec::new();
        let run = Run {
            id: 1,
            head_sha: "b".repeat(40),
            run_attempt: 1,
            conclusion: "success".into(),
        };
        let job = || Job {
            start: Some(3),
            end: Some(15),
            steps: vec![],
        };
        append("a/b", "site.yml", "web", &run, vec![job()], &mut out);
        assert!(out.last().unwrap().skip_reason.is_some());
        let step = Step {
            name: "Deploy site".into(),
            conclusion: Some("success".into()),
            start: Some(8),
            end: Some(14),
        };
        append(
            "a/b",
            "site.yml",
            "web",
            &run,
            vec![
                job(),
                Job {
                    steps: vec![step],
                    ..job()
                },
            ],
            &mut out,
        );
        assert_eq!(out.last().unwrap().duration_ms, Some(12000));
        assert_eq!(out[out.len() - 2].duration_ms, Some(24000));
        assert_eq!(
            classify("Run pnpm --filter @org/web exec playwright install chromium"),
            Some("browser-install")
        );
        assert_eq!(classify("Post Run actions/checkout@abc"), None);
        assert!(!component("../other"));
    }

    #[test]
    fn classifies_current_deploy_workflow_labels_by_action() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows");
        for file in [
            "deploy-site.yml",
            "reusable-deploy.yml",
            "reusable-deploy-plan.yml",
        ] {
            let text = std::fs::read_to_string(root.join(file)).unwrap();
            let workflow: yaml_serde::Value = yaml_serde::from_str(&text).unwrap();
            let mut checked = 0;
            for job in workflow["jobs"].as_mapping().unwrap().values() {
                let Some(steps) = job["steps"].as_sequence() else {
                    continue;
                };
                for step in steps {
                    let Some(uses) = step["uses"].as_str() else {
                        continue;
                    };
                    let action = uses.split('@').next().unwrap_or(uses);
                    let phase = match action.rsplit('/').next().unwrap_or(action) {
                        "checkout" => "checkout",
                        "upload-artifact" => "upload",
                        "download-artifact" => "download",
                        "inspect-metadata" => "inspect",
                        "setup-node" | "setup-pnpm" | "setup-quality" | "rust-toolchain" => {
                            "install"
                        }
                        _ => continue,
                    };
                    let label = step["name"].as_str().unwrap_or(uses);
                    assert_eq!(classify(label), Some(phase), "{file}: {label}");
                    assert_eq!(classify(&format!("Post {label}")), None, "{file}: {label}");
                    checked += 1;
                }
            }
            assert!(checked > 0, "{file}: no classified steps");
        }
    }

    #[test]
    fn distinguishes_publishing_from_transfers_and_keeps_older_labels() {
        for (name, phase) in [
            ("Upload website", "publish"),
            ("Deploy to Cloudflare Workers", "publish"),
            ("Run actions/checkout@abc", "checkout"),
            ("Run actions/upload-artifact@abc", "upload"),
            ("Run actions/download-artifact@abc", "download"),
            ("Run ./actions/setup-pnpm", "install"),
            ("Set up pnpm workspace", "install"),
            ("Install lockfile-pinned deploy toolchain", "install"),
            ("Install Playwright browsers", "browser-install"),
            ("Run ./actions/inspect-metadata", "inspect"),
            ("Run pnpm --filter @quality/site build", "build"),
            ("Compare against the last recorded deployment", "plan"),
        ] {
            assert_eq!(classify(name), Some(phase), "{name}");
        }
        assert_eq!(classify("Restore Rust dependency cache"), None);
        assert_eq!(classify("Restore deploy tools"), None);
    }
}
