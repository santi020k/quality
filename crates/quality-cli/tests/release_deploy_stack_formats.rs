//! `--format json` for `release version`, `sync`, `notes`, and `init`, `deploy build`, `run`,
//! and `record`, and `stack update`: standard output is exactly one JSON report that matches
//! its published schema, and the readable output stays as it was.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

const RELEASE_SCHEMA: &str =
    include_str!("../../../apps/site/public/quality-release-local.schema.json");
const DEPLOY_SCHEMA: &str =
    include_str!("../../../apps/site/public/quality-deploy-run.schema.json");
const STACK_SCHEMA: &str =
    include_str!("../../../apps/site/public/quality-stack-update.schema.json");

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn read(root: &Path, path: &str) -> String {
    fs::read_to_string(root.join(path)).unwrap()
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.hooksPath="])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn quality(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quality"));
    command
        .env("QUALITY_AGENT", "0")
        .env_remove("GITHUB_REPOSITORY")
        .env_remove("GITHUB_OUTPUT")
        .env_remove("GITHUB_RUN_ID")
        .arg("--root")
        .arg(root)
        .args(args);
    command
}

/// The one JSON document on standard output, checked against `schema`.
fn report(output: &Output, code: i32, schema: &str) -> Value {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    let value: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!("standard output is not one JSON document: {error}: {output:?}")
    });
    let schema: Value = serde_json::from_str(schema).unwrap();
    if let Err(error) = validate(&value, &schema, &schema, "$") {
        panic!("{error}\n{value:#}");
    }
    assert_eq!(value["schema_version"], 1, "{value:#}");
    assert!(value["ok"].is_boolean(), "{value:#}");
    value
}

/// The parts of JSON Schema that the published report schemas use.
fn validate(value: &Value, schema: &Value, root: &Value, at: &str) -> Result<(), String> {
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        let pointer = reference
            .strip_prefix('#')
            .ok_or_else(|| format!("{at}: only local references are supported: {reference}"))?;
        let target = root
            .pointer(pointer)
            .ok_or_else(|| format!("{at}: missing reference {reference}"))?;
        return validate(value, target, root, at);
    }
    if let Some(options) = schema.get("oneOf").and_then(Value::as_array) {
        let matched = options
            .iter()
            .filter(|option| validate(value, option, root, at).is_ok())
            .count();
        if matched != 1 {
            return Err(format!("{at}: matches {matched} of the oneOf schemas"));
        }
    }
    if let Some(expected) = schema.get("const") {
        if value != expected {
            return Err(format!("{at}: {value} is not {expected}"));
        }
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        if !values.contains(value) {
            return Err(format!("{at}: {value} is not one of {values:?}"));
        }
    }
    if let Some(kind) = schema.get("type") {
        let kinds: Vec<&Value> = kind
            .as_array()
            .map_or_else(|| vec![kind], |kinds| kinds.iter().collect());
        let matches = kinds.iter().any(|kind| match kind.as_str() {
            Some("object") => value.is_object(),
            Some("array") => value.is_array(),
            Some("string") => value.is_string(),
            Some("boolean") => value.is_boolean(),
            Some("integer") => value.is_i64() || value.is_u64(),
            Some("number") => value.is_number(),
            Some("null") => value.is_null(),
            _ => false,
        });
        if !matches {
            return Err(format!("{at}: {value} is not {kind}"));
        }
    }
    if let (Some(text), Some(pattern)) = (
        value.as_str(),
        schema.get("pattern").and_then(Value::as_str),
    ) {
        if !regex::Regex::new(pattern).unwrap().is_match(text) {
            return Err(format!("{at}: `{text}` does not match {pattern}"));
        }
    }
    if let (Some(number), Some(minimum)) = (
        value.as_f64(),
        schema.get("minimum").and_then(Value::as_f64),
    ) {
        if number < minimum {
            return Err(format!("{at}: {number} is below {minimum}"));
        }
    }
    if let Some(object) = value.as_object() {
        for key in schema
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !object.contains_key(key) {
                return Err(format!("{at}: missing {key}"));
            }
        }
        let properties = schema.get("properties").and_then(Value::as_object);
        for (key, child) in object {
            match properties.and_then(|properties| properties.get(key)) {
                Some(child_schema) => validate(child, child_schema, root, &format!("{at}.{key}"))?,
                None if schema.get("additionalProperties") == Some(&Value::Bool(false)) => {
                    return Err(format!("{at}: unexpected {key}"));
                }
                None => {}
            }
        }
    }
    if let Some(items) = value.as_array() {
        if let Some(minimum) = schema.get("minItems").and_then(Value::as_u64) {
            if (items.len() as u64) < minimum {
                return Err(format!("{at}: fewer than {minimum} items"));
            }
        }
        if let Some(item) = schema.get("items") {
            for (index, child) in items.iter().enumerate() {
                validate(child, item, root, &format!("{at}[{index}]"))?;
            }
        }
    }
    Ok(())
}

mod release {
    use super::*;

    const CONFIG: &str = r#"version: 1
release:
  packages:
    app:
      version:
        file: package.json
      sync:
        - file: README.md
          pattern: 'app@v{version}'
      changelog: CHANGELOG.md
      tag: v{version}
"#;
    const CHANGELOG: &str = "# Changelog\n\n## 1.0.0\n\n- First.\n";

    fn fixture() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        for (path, text) in [
            ("quality.yml", CONFIG),
            ("package.json", "{\"name\":\"app\",\"version\":\"1.0.0\"}\n"),
            ("README.md", "Install app@v1.0.0.\n"),
            ("CHANGELOG.md", CHANGELOG),
            (".changeset/README.md", "# Changes\n"),
        ] {
            write(root, path, text);
        }
        directory
    }

    fn release(root: &Path, args: &[&str]) -> Output {
        let mut command = quality(root, &["release"]);
        command.args(args).output().unwrap()
    }

    #[test]
    fn version_reports_the_planned_and_the_applied_release() {
        let directory = fixture();
        let root = directory.path();
        write(
            root,
            ".changeset/feature.md",
            "---\napp: minor\n---\n\nAdd a feature.\n",
        );

        let planned = report(
            &release(root, &["version", "--dry-run", "--format", "json"]),
            0,
            RELEASE_SCHEMA,
        );
        assert_eq!(planned["ok"], true);
        assert_eq!(planned["dry_run"], true);
        assert_eq!(planned["prerelease"], Value::Null);
        let only = &planned["releases"][0];
        assert_eq!(only["name"], "app");
        assert_eq!(only["bump"], "minor");
        assert_eq!(only["current"], "1.0.0");
        assert_eq!(only["next"], "1.1.0");
        assert_eq!(only["tag"], "v1.1.0");
        assert_eq!(
            only["changes"],
            serde_json::json!([".changeset/feature.md"])
        );
        assert_eq!(
            planned["files"],
            serde_json::json!(["CHANGELOG.md", "README.md", "package.json"])
        );
        assert_eq!(
            planned["removed_changes"],
            serde_json::json!([".changeset/feature.md"])
        );
        // A dry run changes nothing.
        assert!(read(root, "package.json").contains("1.0.0"));
        assert!(root.join(".changeset/feature.md").exists());

        let applied = report(
            &release(root, &["version", "--format", "json"]),
            0,
            RELEASE_SCHEMA,
        );
        assert_eq!(applied["dry_run"], false);
        assert_eq!(applied["releases"], planned["releases"]);
        assert_eq!(applied["files"], planned["files"]);
        assert!(read(root, "package.json").contains("1.1.0"));
        assert!(read(root, "CHANGELOG.md").contains("## 1.1.0"));
        assert!(!root.join(".changeset/feature.md").exists());
    }

    #[test]
    fn version_keeps_its_readable_output() {
        let directory = fixture();
        let root = directory.path();
        write(
            root,
            ".changeset/fix.md",
            "---\napp: patch\n---\n\nFix it.\n",
        );
        let output = release(root, &["version", "--dry-run"]);
        assert!(output.status.success(), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(
            text.starts_with("app 1.0.0 -> 1.0.1 (patch from 1 change)\n"),
            "{text}"
        );
        assert!(text.contains("Would update package.json\n"), "{text}");
    }

    #[test]
    fn sync_reports_the_files_that_disagree() {
        let directory = fixture();
        let root = directory.path();
        write(root, "README.md", "Install app@v0.9.0.\n");

        let checked = report(
            &release(root, &["sync", "--check", "--format", "json"]),
            1,
            RELEASE_SCHEMA,
        );
        assert_eq!(checked["ok"], false);
        assert_eq!(checked["check"], true);
        assert_eq!(checked["files"], serde_json::json!(["README.md"]));
        assert_eq!(checked["updated"], false);
        assert!(read(root, "README.md").contains("0.9.0"));

        let synced = report(
            &release(root, &["sync", "--format", "json"]),
            0,
            RELEASE_SCHEMA,
        );
        assert_eq!(synced["ok"], true);
        assert_eq!(synced["updated"], true);
        assert_eq!(read(root, "README.md"), "Install app@v1.0.0.\n");

        let agreed = report(
            &release(root, &["sync", "--check", "--format", "json"]),
            0,
            RELEASE_SCHEMA,
        );
        assert_eq!(agreed["files"], serde_json::json!([]));
        assert_eq!(agreed["updated"], false);
    }

    #[test]
    fn notes_carry_the_text_and_the_version() {
        let directory = fixture();
        let root = directory.path();
        let notes = report(
            &release(root, &["notes", "--format", "json"]),
            0,
            RELEASE_SCHEMA,
        );
        assert_eq!(notes["packages"], serde_json::json!(["app"]));
        assert_eq!(notes["version"], "1.0.0");
        assert_eq!(notes["notes"], "- First.\n");
        assert_eq!(notes["output"], Value::Null);

        let written = report(
            &release(root, &["notes", "--output", "notes.md", "--format", "json"]),
            0,
            RELEASE_SCHEMA,
        );
        assert_eq!(written["output"], "notes.md");
        assert_eq!(read(root, "notes.md"), "- First.\n");

        // The readable form is still only the notes.
        let output = release(root, &["notes"]);
        assert_eq!(String::from_utf8(output.stdout).unwrap(), "- First.\n");
    }

    #[test]
    fn init_reports_the_proposed_section() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        write(root, "quality.yml", "version: 1\n");
        write(
            root,
            "Cargo.toml",
            "[package]\nname=\"tool\"\nversion = \"0.2.0\"\n",
        );
        write(root, "Cargo.lock", "version = 4\n");
        git(root, &["init", "--quiet"]);

        let proposed = report(
            &release(root, &["init", "--dry-run", "--format", "json"]),
            0,
            RELEASE_SCHEMA,
        );
        assert_eq!(proposed["dry_run"], true);
        assert_eq!(proposed["written"], false);
        assert!(
            proposed["section"]
                .as_str()
                .unwrap()
                .starts_with("release:\n"),
            "{proposed:#}"
        );
        assert_eq!(proposed["packages"][0]["name"], "tool");
        assert_eq!(proposed["packages"][0]["version_file"], "Cargo.toml");
        assert_eq!(proposed["packages"][0]["changelog"], "CHANGELOG.md");
        assert!(
            proposed["after_version"]
                .as_array()
                .unwrap()
                .iter()
                .any(|step| step.as_str().unwrap().starts_with("cargo ")),
            "{proposed:#}"
        );
        assert_eq!(read(root, "quality.yml"), "version: 1\n");

        let written = report(
            &release(root, &["init", "--format", "json"]),
            0,
            RELEASE_SCHEMA,
        );
        assert_eq!(written["written"], true);
        assert_eq!(written["section"], proposed["section"]);
        assert!(read(root, "quality.yml").contains("\n    tool:\n"));
    }
}

#[cfg(unix)]
mod deploy {
    use std::io::Write as _;
    use std::process::Stdio;

    use super::*;

    const CONFIG: &str = r#"version: 1
deploy:
  targets:
    api:
      package: "@app/api"
      steps:
        - command: sh
          args: [steps.sh, api]
    web:
      package: "@app/web"
      after: [api]
      steps:
        - command: sh
          args: [steps.sh, web]
    docs:
      inputs: [manual]
      steps:
        - command: sh
          args: [steps.sh, docs]
"#;
    const LOCK: &str = "lockfileVersion: '9.0'

settings:
  autoInstallPeers: true

importers:

  .: {}

  apps/api:
    dependencies:
      hono:
        specifier: ^4.0.0
        version: 4.0.0

  apps/web: {}

packages:

  hono@4.0.0:
    resolution: {integrity: sha512-hono}

snapshots:

  hono@4.0.0: {}
";
    const STEPS: &str = "echo \"live $1\"\necho '::add-mask::secret'\n[ ! -e \"$FAKE/fail-$1\" ]\n";
    const TURBO: &str = "#!/bin/sh\necho \"turbo $*\"\n";
    /// Creates every deployment as id 1 and accepts its status.
    const GH: &str = "#!/bin/sh\ncat > /dev/null\necho \"gh $*\" >> \"$FAKE/calls\"\ncase \"$*\" in\n  *statuses*) echo '{}' ;;\n  *) echo '{\"id\":1}' ;;\nesac\n";

    fn commit(root: &Path, message: &str) {
        git(root, &["add", "--all"]);
        git(root, &["commit", "--quiet", "--message", message]);
    }

    /// Writes an executable from a child process, so that no thread of this process holds it
    /// open for writing while another one starts a program ("Text file busy").
    fn write_tool(path: &Path, script: &str) {
        let mut child = Command::new("sh")
            .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
        assert!(child.wait().unwrap().success(), "{}", path.display());
    }

    struct Fixture {
        tools: tempfile::TempDir,
        repository: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let tools = tempfile::tempdir().unwrap();
            write_tool(&tools.path().join("turbo"), TURBO);
            write_tool(&tools.path().join("gh"), GH);
            fs::write(tools.path().join("calls"), "").unwrap();
            let repository = tempfile::tempdir().unwrap();
            let root = repository.path();
            for (path, text) in [
                ("quality.yml", CONFIG),
                ("pnpm-lock.yaml", LOCK),
                ("pnpm-workspace.yaml", "packages: ['apps/*']\n"),
                (
                    "package.json",
                    r#"{"name":"root","version":"1.0.0","private":true,"packageManager":"pnpm@11.0.0"}"#,
                ),
                (
                    "turbo.json",
                    "{\n  \"tasks\": {\n    \"build\": { \"dependsOn\": [\"^build\"] }\n  }\n}\n",
                ),
                (
                    "apps/api/package.json",
                    r#"{"name":"@app/api","dependencies":{"hono":"^4.0.0"}}"#,
                ),
                ("apps/web/package.json", r#"{"name":"@app/web"}"#),
                ("manual/index.md", "# Manual\n"),
                ("steps.sh", STEPS),
            ] {
                write(root, path, text);
            }
            git(root, &["init", "--quiet", "--initial-branch", "main"]);
            commit(root, "Start");
            Self { tools, repository }
        }

        fn root(&self) -> &Path {
            self.repository.path()
        }

        fn run(&self, args: &[&str]) -> Output {
            let path = std::env::var("PATH").unwrap();
            let mut command = quality(self.root(), &["deploy"]);
            command
                .args(args)
                .env("PATH", format!("{}:{path}", self.tools.path().display()))
                .env("FAKE", self.tools.path())
                .env("GITHUB_REPOSITORY", "owner/app")
                .output()
                .unwrap()
        }

        fn stderr(output: &Output) -> String {
            String::from_utf8(output.stderr.clone()).unwrap()
        }
    }

    #[test]
    fn build_reports_the_plan_and_moves_tool_output_to_standard_error() {
        let fixture = Fixture::new();
        let output = fixture.run(&["build", "--force", "--format", "json"]);
        let built = report(&output, 0, DEPLOY_SCHEMA);
        assert_eq!(built["operation"], "build");
        assert_eq!(built["ok"], true);
        assert_eq!(built["environment"], "production");
        assert_eq!(built["head"], git(fixture.root(), &["rev-parse", "HEAD"]));
        assert_eq!(built["selected"], serde_json::json!(["api", "docs", "web"]));
        assert_eq!(built["plan"]["targets"][0]["reason"], "forced");
        let stderr = Fixture::stderr(&output);
        assert!(stderr.contains("Building: turbo run build"), "{stderr}");
        assert!(stderr.contains("turbo run build"), "{stderr}");
    }

    #[test]
    fn run_reports_each_target() {
        let fixture = Fixture::new();
        let output = fixture.run(&["run", "--force", "--no-record", "--format", "json"]);
        let ran = report(&output, 0, DEPLOY_SCHEMA);
        assert_eq!(ran["operation"], "run");
        assert_eq!(ran["build"], "passed");
        assert_eq!(ran["record"], false);
        assert_eq!(ran["pending"], serde_json::json!([]));
        let targets = ran["targets"].as_array().unwrap();
        assert_eq!(targets.len(), 3, "{ran:#}");
        for target in targets {
            assert_eq!(target["status"], "deployed", "{ran:#}");
            assert!(target["duration_ms"].is_u64(), "{ran:#}");
        }
        // Step output, workflow commands included, goes to standard error.
        let stderr = Fixture::stderr(&output);
        assert!(stderr.contains("[api] live api"), "{stderr}");
        assert!(stderr.lines().any(|line| line == "::add-mask::secret"));

        let prebuilt = report(
            &fixture.run(&[
                "run",
                "--force",
                "--skip-build",
                "--no-record",
                "--format",
                "json",
            ]),
            0,
            DEPLOY_SCHEMA,
        );
        assert_eq!(prebuilt["build"], "prebuilt");
    }

    #[test]
    fn run_reports_failed_and_skipped_targets() {
        let fixture = Fixture::new();
        fs::write(fixture.tools.path().join("fail-api"), "").unwrap();
        let ran = report(
            &fixture.run(&["run", "--force", "--no-record", "--format", "json"]),
            1,
            DEPLOY_SCHEMA,
        );
        assert_eq!(ran["ok"], false);
        assert_eq!(ran["pending"], serde_json::json!(["api", "web"]));
        let status = |id: &str| {
            ran["targets"]
                .as_array()
                .unwrap()
                .iter()
                .find(|target| target["id"] == id)
                .unwrap()
                .clone()
        };
        assert_eq!(status("api")["status"], "failed");
        assert!(status("api")["reason"].is_string());
        assert_eq!(status("web")["status"], "skipped");
        assert_eq!(status("web")["blocked_by"], "api");
        assert_eq!(status("docs")["status"], "deployed");
    }

    #[test]
    fn run_keeps_its_readable_output() {
        let fixture = Fixture::new();
        let output = fixture.run(&["run", "--force", "--no-record"]);
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.contains("deploy  api: forced"), "{stdout}");
        assert!(stdout.contains("[api] live api"), "{stdout}");
        assert!(stdout.contains("api: deployed in"), "{stdout}");
    }

    #[test]
    fn record_reports_the_recorded_commit() {
        let fixture = Fixture::new();
        let head = git(fixture.root(), &["rev-parse", "HEAD"]);
        let output = fixture.run(&["record", "--target", "web", "--format", "json"]);
        let recorded = report(&output, 0, DEPLOY_SCHEMA);
        assert_eq!(recorded["operation"], "record");
        assert_eq!(recorded["revision"], head);
        assert_eq!(recorded["targets"], serde_json::json!(["web"]));
        assert!(Fixture::stderr(&output).contains(&format!("Recorded web at {head}.")));
        let calls = fs::read_to_string(fixture.tools.path().join("calls")).unwrap();
        assert!(calls.contains("repos/owner/app/deployments"), "{calls}");
    }
}

mod stack {
    use super::*;

    fn pawl() -> (String, String) {
        let stack: Value = serde_json::from_str(include_str!("../src/stack.json")).unwrap();
        let pawl = stack["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["id"] == "pawl")
            .unwrap();
        (
            pawl["name"].as_str().unwrap().to_owned(),
            pawl["recommended"].as_str().unwrap().to_owned(),
        )
    }

    #[test]
    fn update_reports_each_raised_version() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let manifest = r#"{"name":"demo","devDependencies":{"@santi020k/pawl":"1.0.0"}}"#;
        write(root, "package.json", manifest);
        let (name, recommended) = pawl();

        let planned = report(
            &quality(
                root,
                &["stack", "update", "pawl", "--dry-run", "--format", "json"],
            )
            .output()
            .unwrap(),
            0,
            STACK_SCHEMA,
        );
        assert_eq!(planned["ok"], true);
        assert_eq!(planned["dry_run"], true);
        assert_eq!(
            planned["updates"],
            serde_json::json!([{
                "tool": name,
                "from": "1.0.0",
                "to": recommended,
                "file": "package.json",
            }])
        );
        assert_eq!(planned["files"], serde_json::json!(["package.json"]));
        assert_eq!(planned["install"], true);
        assert!(
            planned["message"]
                .as_str()
                .unwrap()
                .starts_with("Would update"),
            "{planned:#}"
        );
        assert_eq!(read(root, "package.json"), manifest);

        let applied = report(
            &quality(root, &["stack", "update", "pawl", "--format", "json"])
                .output()
                .unwrap(),
            0,
            STACK_SCHEMA,
        );
        assert_eq!(applied["dry_run"], false);
        assert_eq!(applied["updates"], planned["updates"]);
        assert!(read(root, "package.json").contains(&recommended));
    }
}
