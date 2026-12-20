//! Advisory migrations only. Treat source text as private, including step names.
use serde::Serialize;
use serde_json::Value;

#[derive(Serialize)]
pub(super) struct Suggestion {
    pub location: String,
    pub replacement: &'static str,
}

pub(super) fn candidates(kind: &str, text: &str) -> Vec<&'static str> {
    let mut result = Vec::new();
    if kind == "script file"
        && [
            "build-evidence.json",
            "GITHUB_RUN_ID",
            "GITHUB_SHA",
            "sha256",
            "index.html",
        ]
        .iter()
        .all(|needle| text.contains(needle))
    {
        result.push("quality deploy artifact create + verify");
    }
    if kind != "workflow" || text.contains("pull_request_target") {
        return result;
    }
    let Ok(document) = yaml_serde::from_str::<Value>(text) else {
        return result;
    };
    let Some(jobs) = document["jobs"].as_object() else {
        return result;
    };
    for job in jobs.values() {
        let Some(steps) = job["steps"].as_array() else {
            continue;
        };
        let uses = |s: &Value, action: &str| {
            s["uses"]
                .as_str()
                .is_some_and(|name| name.starts_with(action))
        };
        let command = |pattern: &str| {
            steps
                .iter()
                .any(|s| s["run"].as_str().is_some_and(|cmd| cmd.contains(pattern)))
        };
        if command("quality commit check --message")
            && steps.iter().any(|s| {
                uses(s, "actions/checkout@")
                    && s["with"]["ref"]
                        .as_str()
                        .is_some_and(|r| r.contains("pull_request.base.sha"))
            })
        {
            result.push("actions/check-pr-title");
        }
        if command("test:e2e:built")
            && command("check:seo")
            && command("wrangler deploy --dry-run")
            && steps.iter().any(|s| {
                uses(s, "actions/upload-artifact@")
                    && s["with"]["path"]
                        .as_str()
                        .is_some_and(|p| p.trim_end_matches('/') == "apps/website/dist")
            })
        {
            result.push("actions/verify-website + actions/restore-website");
        }
        for step in steps {
            let inputs = &step["with"];
            if steps.len() == 2
                && uses(step, "Infisical/secrets-action@")
                && inputs["method"] == "oidc"
                && inputs["env-slug"] == "dev"
                && inputs["secret-path"] == "/"
                && inputs["recursive"] == true
                && inputs.as_object().is_some_and(|map| map.len() == 6)
                && steps[1]["run"]
                    .as_str()
                    .is_some_and(|cmd| cmd.starts_with("echo "))
            {
                result.push("actions/check-infisical");
            }
            if uses(step, "actions/dependency-review-action@")
                && inputs == &serde_json::json!({"fail-on-severity":"moderate"})
            {
                result.push("actions/check-dependencies");
            }
        }
    }
    result.sort_unstable();
    result.dedup();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_specialized_policies_and_never_echoes_workflow_content() {
        let file = "jobs:\n  review:\n    steps:\n      - uses: actions/dependency-review-action@private-pin\n        with:\n          fail-on-severity: moderate\n";
        assert_eq!(candidates("workflow", file), ["actions/check-dependencies"]);
        for extra in ["deny-licenses: GPL", "allow-ghsas: [private]"] {
            assert!(candidates("workflow", &format!("{file}          {extra}\n")).is_empty());
        }
        assert!(candidates("workflow", &format!("on: pull_request_target\n{file}")).is_empty());
        assert!(candidates("script file", "GITHUB_RUN_ID sha256").is_empty());
        assert_eq!(
            candidates(
                "script file",
                "GITHUB_RUN_ID sha256 GITHUB_SHA build-evidence.json index.html"
            ),
            ["quality deploy artifact create + verify"]
        );
    }
}
