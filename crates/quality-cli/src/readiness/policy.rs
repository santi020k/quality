//! `quality-readiness.json`: the jobs, workflow, tools and environment that a release depends on.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

const SCHEMA_VERSION: u32 = 1;

fn default_max_age() -> u32 {
    24
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Policy {
    /// The JSON Schema that editors read. It does not affect the checks.
    #[serde(rename = "$schema", default, skip_serializing)]
    json_schema: Option<String>,
    pub(crate) schema_version: u32,
    pub(crate) workflow: WorkflowIdentity,
    #[serde(default = "default_max_age")]
    pub(crate) max_evidence_age_hours: u32,
    pub(crate) jobs: Vec<PolicyJob>,
    #[serde(default)]
    pub(crate) tools: Vec<PolicyTool>,
    #[serde(default)]
    pub(crate) environment: Vec<PolicyEnvironment>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkflowIdentity {
    pub(crate) name: String,
    pub(crate) path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) event: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PolicyJob {
    /// The job's display name in GitHub, including any matrix suffix.
    pub(crate) name: String,
    /// The local command, as argv, that reproduces the job.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) rerun: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) needs: Vec<String>,
    /// The job needs the hosted runner, such as signing or another operating system.
    #[serde(default)]
    pub(crate) hosted_only: bool,
    /// `false` makes the job diagnostic only: its failure is a warning with the commands that
    /// reproduce it, and a missing or skipped result does not block readiness. Jobs that need it
    /// stay required. Only an explicit `false` in the file sets this; generation never does.
    #[serde(default = "required_by_default", skip_serializing_if = "is_required")]
    pub(crate) required: bool,
}

fn required_by_default() -> bool {
    true
}

/// serde's `skip_serializing_if` passes the field by reference.
fn is_required(required: &bool) -> bool {
    *required
}

impl PolicyJob {
    pub(crate) fn rerun_argv(&self) -> Option<Vec<String>> {
        (!self.hosted_only && !self.rerun.is_empty()).then(|| self.rerun.clone())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum VersionMatch {
    Exact,
    Minor,
    #[default]
    Major,
}

impl VersionMatch {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Minor => "minor",
            Self::Major => "major",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PolicyTool {
    pub(crate) name: String,
    /// A required version prefix such as `22` or `1.92`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) compare: VersionMatch,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PolicyEnvironment {
    pub(crate) name: String,
    /// The required value. Without it, local and CI must agree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) value: Option<String>,
}

impl Policy {
    pub(crate) fn parse(text: &str) -> Result<Self> {
        let policy: Self = serde_json::from_str(text)?;
        policy.validate()?;
        Ok(policy)
    }

    pub(crate) fn job(&self, name: &str) -> Option<&PolicyJob> {
        self.jobs.iter().find(|job| job.name == name)
    }

    fn validate(&self) -> Result<()> {
        if self.schema_version != SCHEMA_VERSION {
            bail!(
                "schema_version {} is not supported; use {SCHEMA_VERSION}",
                self.schema_version
            );
        }
        if self.workflow.name.trim().is_empty() {
            bail!("workflow.name must not be empty");
        }
        let path = &self.workflow.path;
        if !path.starts_with(".github/workflows/")
            || !(path.ends_with(".yml") || path.ends_with(".yaml"))
            || path.contains("..")
        {
            bail!("workflow.path `{path}` must be a file in .github/workflows/");
        }
        if self.max_evidence_age_hours == 0 {
            bail!("max_evidence_age_hours must be at least 1");
        }
        if self.jobs.is_empty() {
            bail!("jobs must list at least one required job");
        }
        if !self.jobs.iter().any(|job| job.required) {
            bail!(
                "jobs must list at least one required job; every job sets `required: false`, so nothing would gate a release"
            );
        }
        let mut names = BTreeSet::new();
        for job in &self.jobs {
            if job.name.trim().is_empty() {
                bail!("a job name must not be empty");
            }
            if !names.insert(job.name.as_str()) {
                bail!("job `{}` is listed twice", job.name);
            }
            if job.hosted_only && !job.rerun.is_empty() {
                bail!(
                    "job `{}` is hosted_only, so it must not have a rerun command",
                    job.name
                );
            }
            if !job.hosted_only && job.rerun.is_empty() {
                bail!(
                    "job `{}` needs a rerun command, or set hosted_only when it cannot run locally",
                    job.name
                );
            }
            if job
                .rerun
                .first()
                .is_some_and(|program| program.trim().is_empty())
                || job.rerun.iter().any(|argument| argument.contains('\0'))
            {
                bail!("job `{}` has an invalid rerun command", job.name);
            }
        }
        for job in &self.jobs {
            for need in &job.needs {
                if need == &job.name {
                    bail!("job `{}` needs itself", job.name);
                }
                if !names.contains(need.as_str()) {
                    bail!(
                        "job `{}` needs `{need}`, which is not a listed job",
                        job.name
                    );
                }
            }
        }
        self.reject_cycles()?;
        let mut tools = BTreeSet::new();
        for tool in &self.tools {
            if tool.name.trim().is_empty() || !tools.insert(tool.name.as_str()) {
                bail!("tool `{}` is empty or listed twice", tool.name);
            }
            if tool
                .version
                .as_deref()
                .is_some_and(|version| super::checks::version_numbers(version).is_none())
            {
                bail!("tool `{}` has a version without numbers", tool.name);
            }
        }
        let mut variables = BTreeSet::new();
        for variable in &self.environment {
            if !is_variable_name(&variable.name) || !variables.insert(variable.name.as_str()) {
                bail!(
                    "environment variable `{}` is invalid or listed twice",
                    variable.name
                );
            }
        }
        Ok(())
    }

    fn reject_cycles(&self) -> Result<()> {
        #[derive(Clone, Copy, PartialEq)]
        enum Mark {
            Visiting,
            Done,
        }
        fn visit<'a>(
            name: &'a str,
            needs: &BTreeMap<&'a str, &'a [String]>,
            marks: &mut BTreeMap<&'a str, Mark>,
        ) -> Result<()> {
            match marks.get(name) {
                Some(Mark::Done) => return Ok(()),
                Some(Mark::Visiting) => bail!("job `{name}` is part of a needs cycle"),
                None => {}
            }
            marks.insert(name, Mark::Visiting);
            for need in needs.get(name).copied().unwrap_or_default() {
                visit(need, needs, marks)?;
            }
            marks.insert(name, Mark::Done);
            Ok(())
        }
        let needs: BTreeMap<&str, &[String]> = self
            .jobs
            .iter()
            .map(|job| (job.name.as_str(), job.needs.as_slice()))
            .collect();
        let mut marks = BTreeMap::new();
        for job in &self.jobs {
            visit(&job.name, &needs, &mut marks)?;
        }
        Ok(())
    }
}

fn is_variable_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(crate) const POLICY: &str = r#"{
        "$schema": "https://quality.santi020k.com/schemas/readiness.json",
        "schema_version": 1,
        "workflow": { "name": "CI", "path": ".github/workflows/ci.yml", "event": "pull_request" },
        "jobs": [
            { "name": "Rust", "rerun": ["cargo", "test", "--locked"] },
            { "name": "Site", "rerun": ["pnpm", "test:site"], "needs": ["Rust"] },
            { "name": "Windows", "hosted_only": true, "needs": ["Rust"] }
        ],
        "tools": [
            { "name": "node", "version": "22" },
            { "name": "rustc", "compare": "minor" }
        ],
        "environment": [ { "name": "TZ", "value": "UTC" }, { "name": "LANG" } ]
    }"#;

    pub(crate) fn policy() -> Policy {
        Policy::parse(POLICY).expect("fixture policy is valid")
    }

    /// Required `Build` and `Aggregate`, with optional lanes beside and before the aggregate.
    pub(crate) const OPTIONAL_POLICY: &str = r#"{
        "schema_version": 1,
        "workflow": { "name": "CI", "path": ".github/workflows/ci.yml", "event": "pull_request" },
        "jobs": [
            { "name": "Build", "rerun": ["cargo", "build", "--locked"] },
            { "name": "Lint", "rerun": ["pnpm", "lint"], "required": false },
            { "name": "Fuzz", "hosted_only": true, "required": false },
            { "name": "Aggregate", "hosted_only": true, "needs": ["Build", "Lint"] },
            { "name": "Docs", "rerun": ["pnpm", "docs"], "required": false },
            { "name": "Bench", "rerun": ["cargo", "bench"], "required": false, "needs": ["Build"] }
        ]
    }"#;

    pub(crate) fn optional_policy() -> Policy {
        Policy::parse(OPTIONAL_POLICY).expect("fixture policy is valid")
    }

    fn with_jobs(jobs: &str) -> Result<Policy> {
        Policy::parse(&format!(
            r#"{{"schema_version":1,"workflow":{{"name":"CI","path":".github/workflows/ci.yml"}},"jobs":{jobs}}}"#
        ))
    }

    #[test]
    fn parses_the_documented_policy() {
        let policy = policy();
        assert_eq!(policy.max_evidence_age_hours, 24);
        assert_eq!(policy.tools[0].compare, VersionMatch::Major);
        assert_eq!(policy.job("Windows").and_then(PolicyJob::rerun_argv), None);
        assert_eq!(
            policy.job("Rust").and_then(PolicyJob::rerun_argv),
            Some(vec!["cargo".into(), "test".into(), "--locked".into()])
        );
    }

    #[test]
    fn jobs_are_required_unless_a_policy_opts_out() {
        let policy = policy();
        assert!(policy.jobs.iter().all(|job| job.required));
        let text = serde_json::to_string(&policy).expect("policy serializes");
        assert!(
            !text.contains("required"),
            "a required job is written without the field: {text}"
        );

        let optional = with_jobs(
            r#"[{"name":"Lint","rerun":["pnpm","lint"],"required":false},
                {"name":"Fuzz","hosted_only":true,"required":false,"needs":["Lint"]},
                {"name":"Gate","hosted_only":true,"needs":["Lint","Fuzz"],"required":true}]"#,
        )
        .expect("optional jobs are valid next to a required one");
        let lint = optional.job("Lint").expect("listed");
        assert!(!lint.required);
        assert_eq!(lint.rerun_argv(), Some(vec!["pnpm".into(), "lint".into()]));
        assert!(optional.job("Gate").is_some_and(|job| job.required));
        // Round trip: an opt-out survives, and nothing else gains or loses the flag.
        let round_trip = Policy::parse(&serde_json::to_string(&optional).expect("serializes"))
            .expect("round trip");
        assert_eq!(round_trip, optional);
        let value = serde_json::to_value(&optional).expect("serializes");
        assert_eq!(value["jobs"][0]["required"], false);
        assert_eq!(value["jobs"][1]["required"], false);
        assert!(value["jobs"][2].get("required").is_none());
    }

    #[test]
    fn rejects_invalid_policies() {
        assert!(with_jobs("[]").is_err());
        assert!(with_jobs(r#"[{"name":"A"}]"#).is_err(), "rerun required");
        assert!(with_jobs(r#"[{"name":"A","hosted_only":true,"rerun":["x"]}]"#).is_err());
        assert!(with_jobs(r#"[{"name":"A","rerun":["x"]},{"name":"A","rerun":["x"]}]"#).is_err());
        assert!(with_jobs(r#"[{"name":"A","rerun":["x"],"needs":["B"]}]"#).is_err());
        assert!(with_jobs(r#"[{"name":"A","rerun":[""]}]"#).is_err());
        assert!(
            with_jobs(
                r#"[{"name":"A","rerun":["x"],"needs":["B"]},{"name":"B","rerun":["x"],"needs":["A"]}]"#
            )
            .is_err(),
            "cycle"
        );
        assert!(with_jobs(r#"[{"name":"A","rerun":["x"],"extra":1}]"#).is_err());
        assert!(with_jobs(r#"[{"name":"A","rerun":["x"]}]"#).is_ok());
        for malformed in [
            r#"[{"name":"A","rerun":["x"],"required":false}]"#,
            r#"[{"name":"A","rerun":["x"],"required":false},{"name":"B","hosted_only":true,"required":false}]"#,
            r#"[{"name":"A","rerun":["x"],"required":"false"}]"#,
            r#"[{"name":"A","rerun":["x"],"required":0}]"#,
            r#"[{"name":"A","rerun":["x"],"required":null}]"#,
            r#"[{"name":"A","rerun":["x"]},{"name":"B","required":false}]"#,
            r#"[{"name":"A","rerun":["x"]},{"name":"B","required":false,"hosted_only":true,"rerun":["y"]}]"#,
            r#"[{"name":"A","rerun":["x"],"needs":["B"]},{"name":"B","rerun":["y"],"required":false,"needs":["A"]}]"#,
            r#"[{"name":"A","rerun":["x"]},{"name":"B","rerun":["y"],"required":false,"needs":["C"]}]"#,
            r#"[{"name":"A","rerun":["x"]},{"name":"A","rerun":["y"],"required":false}]"#,
        ] {
            assert!(with_jobs(malformed).is_err(), "{malformed}");
        }
        assert!(
            Policy::parse(
                r#"{"schema_version":1,"workflow":{"name":"CI","path":"ci.yml"},"jobs":[{"name":"A","rerun":["x"]}]}"#
            )
            .is_err()
        );
        assert!(
            Policy::parse(
                r#"{"schema_version":2,"workflow":{"name":"CI","path":".github/workflows/ci.yml"},"jobs":[{"name":"A","rerun":["x"]}]}"#
            )
            .is_err()
        );
        assert!(
            Policy::parse(
                r#"{"schema_version":1,"workflow":{"name":"CI","path":".github/workflows/ci.yml"},"jobs":[{"name":"A","rerun":["x"]}],"environment":[{"name":"BAD-NAME"}]}"#
            )
            .is_err()
        );
    }
}
