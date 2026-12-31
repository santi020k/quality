//! The last deployed commit of each target, kept as GitHub deployments.
//!
//! GitHub is the only place that knows what finished. A workflow run, a branch, or a tag
//! says what was attempted.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::process::{Output, Stdio};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

/// Marks the deployments that Quality recorded. A workflow job with an `environment`
/// creates deployments too, and succeeds even when it deployed nothing.
const TASK: &str = "quality-deploy";
pub const PRODUCTION: &str = "production";
const SUCCEEDED: [&str; 3] = ["ACTIVE", "SUCCESS", "INACTIVE"];

pub struct GitHub<'a> {
    root: &'a Path,
    repository: String,
    environment: &'a str,
}

impl<'a> GitHub<'a> {
    pub fn new(root: &'a Path, configured: Option<&str>, environment: &'a str) -> Result<Self> {
        Ok(Self {
            root,
            repository: crate::release::github_repository(root, configured)?,
            environment,
        })
    }

    fn environment(&self, target: &str) -> String {
        format!("{}-{target}", self.environment)
    }

    /// One request for every target. Any failure is an error, because it does not say
    /// that a target was never deployed.
    pub fn deployed<'t>(
        &self,
        targets: impl Iterator<Item = &'t String>,
    ) -> Result<BTreeMap<String, String>> {
        let targets: Vec<&String> = targets.collect();
        let fields: Vec<String> = targets
            .iter()
            .enumerate()
            .map(|(index, target)| {
                // Target IDs and environment names have no characters that need escaping.
                format!(
                    "t{index}: deployments(environments: [\"{}\"], first: 50, orderBy: {{field: CREATED_AT, direction: DESC}}) {{ nodes {{ task state commitOid }} }} ",
                    self.environment(target)
                )
            })
            .collect();
        let (owner, name) = self
            .repository
            .split_once('/')
            .context("the repository must be `owner/name`")?;
        let fields = fields.concat();
        let query = format!(
            "query($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ {fields}}} }}"
        );
        let answer = self
            .request(
                &["graphql"],
                &json!({ "query": query, "variables": { "owner": owner, "name": name } }),
            )
            .context("could not read the last deployments from GitHub")?;
        let repository = &answer["data"]["repository"];
        let mut commits = BTreeMap::new();
        for (index, target) in targets.into_iter().enumerate() {
            let nodes = repository[format!("t{index}")]["nodes"]
                .as_array()
                .with_context(|| format!("GitHub returned no deployments list for `{target}`"))?;
            let last = nodes.iter().find(|node| {
                node["task"] == TASK
                    && node["state"]
                        .as_str()
                        .is_some_and(|state| SUCCEEDED.contains(&state))
            });
            if let Some(commit) = last.and_then(|node| node["commitOid"].as_str()) {
                commits.insert(target.clone(), commit.to_owned());
            }
        }
        Ok(commits)
    }

    /// Records a finished deployment, which becomes the target's next baseline.
    pub fn record(&self, target: &str, commit: &str) -> Result<()> {
        let environment = self.environment(target);
        let created = self
            .post(
                "deployments",
                &json!({
                    "ref": commit,
                    "task": TASK,
                    "environment": environment,
                    "production_environment": self.environment == PRODUCTION,
                    "auto_merge": false,
                    // The deployment already happened, so no check can block this.
                    "required_contexts": [],
                    "description": format!("{target}, deployed by Quality"),
                }),
            )
            .with_context(|| format!("could not record the deployment of `{target}`"))?;
        let id = created["id"]
            .as_u64()
            .with_context(|| format!("GitHub did not create a deployment for `{target}`"))?;
        let mut status = json!({ "state": "success" });
        if let Some(url) = run_url() {
            status["log_url"] = Value::String(url);
        }
        self.post(&format!("deployments/{id}/statuses"), &status)
            .with_context(|| format!("could not record the deployment of `{target}`"))?;
        Ok(())
    }

    /// `owner/name`, as configured or read from the checkout.
    pub fn repository(&self) -> &str {
        &self.repository
    }

    /// The commit at the tip of `branch` on GitHub, so a retry can tell that a newer
    /// commit has landed since it published.
    pub fn branch_tip(&self, branch: &str) -> Result<String> {
        let endpoint = format!("repos/{}/git/ref/heads/{branch}", self.repository);
        let answer = self
            .get(&endpoint)
            .with_context(|| format!("could not read the tip of `{branch}` from GitHub"))?;
        let sha = answer["object"]["sha"]
            .as_str()
            .filter(|sha| sha.len() == 40 && sha.bytes().all(|c| c.is_ascii_hexdigit()))
            .with_context(|| format!("GitHub returned no commit for `{branch}`"))?;
        Ok(sha.to_ascii_lowercase())
    }

    /// Whether Quality already recorded `target` at `commit`, so a retry does not record
    /// it twice.
    pub fn recorded_at(&self, target: &str, commit: &str) -> Result<bool> {
        let target = target.to_owned();
        let last = self.deployed(std::iter::once(&target))?;
        Ok(last
            .get(&target)
            .is_some_and(|recorded| recorded.eq_ignore_ascii_case(commit)))
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value> {
        let endpoint = format!("repos/{}/{path}", self.repository);
        self.request(&["--method", "POST", &endpoint], body)
    }

    fn get(&self, endpoint: &str) -> Result<Value> {
        self.call(&["--method", "GET", endpoint], None)
    }

    fn request(&self, args: &[&str], body: &Value) -> Result<Value> {
        self.call(args, Some(body))
    }

    fn call(&self, args: &[&str], body: Option<&Value>) -> Result<Value> {
        let program = which::which("gh").context(
            "the GitHub CLI `gh` is required to read and record deployments; use `--base <commit>` to plan without it",
        )?;
        let mut command = crate::gh::command(&program, self.root);
        command.arg("api").args(args);
        if body.is_some() {
            command.args(["--input", "-"]).stdin(Stdio::piped());
        } else {
            command.stdin(Stdio::null());
        }
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("could not start `gh`")?;
        if let Some(body) = body {
            child
                .stdin
                .take()
                .context("could not write to `gh`")?
                .write_all(body.to_string().as_bytes())?;
        }
        let output = child.wait_with_output()?;
        if !output.status.success() {
            bail!("gh failed: {}", reason(&output));
        }
        serde_json::from_slice(&output.stdout).context("GitHub returned invalid JSON")
    }
}

fn reason(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let text = if stderr.trim().is_empty() {
        String::from_utf8_lossy(&output.stdout)
    } else {
        stderr
    };
    text.trim().to_owned()
}

fn run_url() -> Option<String> {
    let variable = |name| {
        std::env::var(name)
            .ok()
            .filter(|value: &String| !value.is_empty())
    };
    Some(format!(
        "{}/{}/actions/runs/{}",
        variable("GITHUB_SERVER_URL")?,
        variable("GITHUB_REPOSITORY")?,
        variable("GITHUB_RUN_ID")?
    ))
}
