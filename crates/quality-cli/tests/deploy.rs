use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

const CONFIG: &str = r#"version: 1
deploy:
  shared: [brand]
  ignore: ["**/*.test.ts"]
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
        - name: Upload
          command: sh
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

  apps/web:
    dependencies:
      next:
        specifier: ^16.0.0
        version: 16.0.0

packages:

  hono@4.0.0:
    resolution: {integrity: sha512-hono}

  next@16.0.0:
    resolution: {integrity: sha512-next}

snapshots:

  hono@4.0.0: {}

  next@16.0.0: {}
";

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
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

fn commit(root: &Path, message: &str) -> String {
    git(root, &["add", "--all"]);
    git(root, &["commit", "--quiet", "--message", message]);
    git(root, &["rev-parse", "HEAD"])
}

fn fixture() -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    for (path, text) in [
        ("quality.yml", CONFIG),
        ("pnpm-lock.yaml", LOCK),
        (
            "pnpm-workspace.yaml",
            "packages: ['apps/*', 'packages/*']\ncatalog: {next: ^16.0.0}\n",
        ),
        (
            "package.json",
            r#"{"name":"root","version":"1.0.0","private":true,"packageManager":"pnpm@11.0.0"}"#,
        ),
        (
            "turbo.json",
            "{\n  // Shared by every build.\n  \"globalDependencies\": [\"tsconfig.json\"],\n  \"tasks\": {\n    \"build\": { \"dependsOn\": [\"^build\"] },\n    \"@app/web#build\": { \"inputs\": [\"$TURBO_DEFAULT$\", \"$TURBO_ROOT$/content/**\"] },\n  },\n}\n",
        ),
        ("tsconfig.json", "{}"),
        (
            "apps/api/package.json",
            r#"{"name":"@app/api","dependencies":{"@app/db":"workspace:*","hono":"^4.0.0"}}"#,
        ),
        (
            "apps/web/package.json",
            r#"{"name":"@app/web","dependencies":{"@app/ui":"workspace:*","next":"catalog:"}}"#,
        ),
        ("packages/db/package.json", r#"{"name":"@app/db"}"#),
        (
            "packages/ui/package.json",
            r#"{"name":"@app/ui","devDependencies":{"@app/tokens":"workspace:*"}}"#,
        ),
        ("packages/tokens/package.json", r#"{"name":"@app/tokens"}"#),
        ("packages/cli/package.json", r#"{"name":"@app/cli"}"#),
        ("README.md", "# App\n"),
        ("manual/index.md", "# Manual\n"),
        (
            "steps.sh",
            "echo \"live $1 $QUALITY_DEPLOY_TARGET $QUALITY_DEPLOY_ENVIRONMENT $QUALITY_DEPLOY_REVISION\"\necho '::add-mask::secret'\n[ -z \"${FAKE:-}\" ] || echo \"step $1\" >> \"$FAKE/calls\"\n[ ! -e \"${FAKE:-none}/fail-$1\" ]\n",
        ),
    ] {
        write(root, path, text);
    }
    git(root, &["init", "--quiet", "--initial-branch", "main"]);
    commit(root, "Start");
    directory
}

fn command(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quality"));
    command
        .env("QUALITY_AGENT", "0")
        .env_remove("GITHUB_REPOSITORY")
        .env_remove("GITHUB_OUTPUT")
        .env_remove("GITHUB_RUN_ID")
        .arg("--root")
        .arg(root)
        .arg("deploy")
        .args(args);
    command
}

fn error(output: &Output) -> String {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    String::from_utf8(output.stderr.clone()).unwrap()
}

/// The plan against the previous commit, as `(target, causes)` for each selected target.
fn selected(root: &Path) -> Vec<(String, Vec<String>)> {
    let output = command(root, &["plan", "--base", "HEAD~1", "--format", "json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    plan["targets"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|target| target["deploy"] == true)
        .map(|target| {
            let causes = target["causes"].as_array().unwrap().iter();
            let causes = causes.map(|cause| {
                let kind = cause["kind"].as_str().unwrap();
                let name = cause["path"].as_str().or(cause["name"].as_str());
                format!("{kind} {}", name.unwrap_or_default())
                    .trim()
                    .to_owned()
            });
            (target["id"].as_str().unwrap().to_owned(), causes.collect())
        })
        .collect()
}

fn ids(root: &Path) -> Vec<String> {
    selected(root).into_iter().map(|(id, _)| id).collect()
}

#[test]
fn selects_the_targets_that_a_change_reaches() {
    let repository = fixture();
    let root = repository.path();
    for (path, expected) in [
        ("apps/api/src/index.ts", &["api"][..]),
        ("packages/db/schema.sql", &["api"]),
        // Through @app/ui.
        ("packages/tokens/color.json", &["web"]),
        // Named by turbo.json as an input outside the package.
        ("content/post.md", &["web"]),
        ("manual/index.md", &["docs"]),
        // Shared by Turbo, or by the configuration.
        ("tsconfig.json", &["api", "web"]),
        (".npmrc", &["api", "web"]),
        ("brand/logo.svg", &["api", "docs", "web"]),
        // No target uses these.
        ("packages/cli/index.ts", &[]),
        ("README.md", &[]),
        (".github/workflows/ci.yml", &[]),
        ("apps/web/page.test.ts", &[]),
        // A name that only starts like a package directory.
        ("apps/web-old/index.ts", &[]),
    ] {
        write(root, path, "changed");
        commit(root, path);
        assert_eq!(ids(root), expected, "{path}");
    }
    // Removing a file is a change too.
    fs::remove_file(root.join("apps/api/src/index.ts")).unwrap();
    commit(root, "Remove");
    assert_eq!(ids(root), ["api"]);
}

#[test]
fn plans_a_past_commit_with_head() {
    let repository = fixture();
    let root = repository.path();
    write(root, "manual/index.md", "changed");
    let docs = commit(root, "docs");
    write(root, "README.md", "changed");
    commit(root, "readme");
    let output = command(
        root,
        &[
            "plan",
            "--base",
            &format!("{docs}~1"),
            "--head",
            &docs,
            "--format",
            "json",
        ],
    )
    .output()
    .unwrap();
    assert!(output.status.success(), "{output:?}");
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["head"], docs);
    let deployed: Vec<_> = plan["targets"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|target| target["deploy"] == true)
        .map(|target| target["id"].as_str().unwrap())
        .collect();
    assert_eq!(deployed, ["docs"]);
    assert!(
        error(
            &command(root, &["plan", "--force", "--head", "missing"])
                .output()
                .unwrap()
        )
        .contains("not a commit in this checkout")
    );
}

#[test]
fn compares_root_manifests_by_what_they_change() {
    let repository = fixture();
    let root = repository.path();

    let updated = LOCK
        .replace("16.0.0", "16.1.0")
        .replace("sha512-next", "sha512-next2");
    write(root, "pnpm-lock.yaml", &updated);
    write(
        root,
        "pnpm-workspace.yaml",
        "packages: ['apps/*', 'packages/*']\ncatalog: {next: ^16.1.0}\n",
    );
    commit(root, "Update next");
    assert_eq!(
        selected(root),
        [(
            "web".to_owned(),
            vec![
                "dependency next@16.0.0".to_owned(),
                "dependency next@16.1.0".to_owned()
            ]
        )]
    );

    let manifest = |version, manager| {
        format!(
            r#"{{"name":"root","version":"{version}","private":true,"packageManager":"pnpm@{manager}"}}"#
        )
    };
    write(root, "package.json", &manifest("1.1.0", "11.0.0"));
    commit(root, "Release");
    assert!(ids(root).is_empty());
    write(root, "package.json", &manifest("1.1.0", "11.1.0"));
    commit(root, "Update pnpm");
    assert_eq!(ids(root), ["api", "web"]);

    write(
        root,
        "pnpm-lock.yaml",
        &updated.replace("autoInstallPeers: true", "autoInstallPeers: false"),
    );
    commit(root, "Change lockfile settings");
    assert_eq!(ids(root), ["api", "web"]);

    write(
        root,
        "quality.yml",
        &CONFIG.replace("name: Upload", "name: Publish"),
    );
    commit(root, "Change how web is deployed");
    assert_eq!(
        selected(root),
        [("web".to_owned(), vec!["settings".to_owned()])]
    );
}

#[test]
fn installed_presets_leave_deployment_history_in_git() {
    let repository = fixture();
    let root = repository.path();
    write(root, ".gitignore", "node_modules/\n");
    write(
        root,
        "node_modules/@team/preset/quality.yml",
        "version: 1\n",
    );
    let policy = format!("extends: '@team/preset'\n{CONFIG}");
    write(root, "quality.yml", &policy);
    commit(root, "Adopt an installed policy");
    assert!(ids(root).is_empty());
    write(
        root,
        "quality.yml",
        &policy.replace("name: Upload", "name: Publish"),
    );
    commit(root, "Change how web is deployed");
    assert_eq!(
        selected(root),
        [("web".to_owned(), vec!["settings".to_owned()])]
    );
}

#[test]
fn compares_inherited_target_settings_at_each_commit() {
    let repository = fixture();
    let root = repository.path();
    write(root, "quality.yml", "version: 1\nextends: ./team.yml\n");
    write(root, "team.yml", CONFIG);
    commit(root, "Move deploy policy to a preset");
    assert!(ids(root).is_empty());
    write(
        root,
        "team.yml",
        &CONFIG.replace("name: Upload", "name: Publish"),
    );
    commit(root, "Change how web is deployed in the preset");
    assert_eq!(
        selected(root),
        [("web".to_owned(), vec!["settings".to_owned()])]
    );
}

#[test]
fn reads_old_way_aliases_in_history_under_v6() {
    let repository = fixture();
    let root = repository.path();
    write(
        root,
        "quality.yml",
        &format!("extends: santi020k\n{CONFIG}"),
    );
    commit(root, "Use the old Way alias");
    let current = format!("extends: \"@santi020k/way@1\"\n{CONFIG}");
    write(root, "quality.yml", &current);
    commit(root, "Migrate to the canonical Way name");
    write(
        root,
        "quality.yml",
        &current.replace("name: Upload", "name: Publish"),
    );
    commit(root, "Change how web is deployed");
    // Renaming the preset alone changes no settings. A later change still selects web.
    for (head, expected) in [("HEAD~1", &[][..]), ("HEAD", &["web"][..])] {
        let output = command(
            root,
            &[
                "plan", "--base", "HEAD~2", "--head", head, "--format", "json",
            ],
        )
        .output()
        .unwrap();
        assert!(output.status.success(), "{head}: {output:?}");
        assert!(
            !String::from_utf8_lossy(&output.stderr).contains("deprecated"),
            "{output:?}"
        );
        let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
        let deployed: Vec<_> = plan["targets"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|target| target["deploy"] == true)
            .map(|target| target["id"].as_str().unwrap())
            .collect();
        assert_eq!(deployed, expected, "{head}");
    }
}

#[test]
fn explains_problems_before_deploying() {
    let repository = fixture();
    let root = repository.path();
    let run = |args: &[&str]| error(&command(root, args).output().unwrap());
    assert!(run(&["plan", "--force", "--target", "ios"]).contains("Targets: api, docs, web"));
    assert!(run(&["plan", "--base", "missing"]).contains("not a commit in this checkout"));
    assert!(run(&["plan", "--force", "--environment", "a\"b"]).contains("not a valid environment"));
    assert!(run(&["plan", "--force", "--github-output"]).contains("GITHUB_OUTPUT"));

    write(root, "README.md", "edited");
    assert!(run(&["run", "--force", "--no-record"]).contains("commit or stash"));

    for (from, to, expected) in [
        ("@app/api", "@app/gone", "not a workspace package"),
        (
            "      steps:\n        - command: sh\n          args: [steps.sh, api]\n",
            "",
            "has no `deploy` script",
        ),
        (
            "      package: \"@app/api\"\n",
            "      package: \"@app/api\"\n      build: bundle\n",
            "turbo.json does not define",
        ),
    ] {
        write(root, "quality.yml", &CONFIG.replacen(from, to, 1));
        let message = run(&["plan", "--force"]);
        assert!(message.contains(expected), "{message}");
    }

    write(root, "quality.yml", "version: 1\n");
    write(
        root,
        "apps/web/package.json",
        r#"{"name":"@app/web","scripts":{"deploy":"wrangler deploy"}}"#,
    );
    assert!(run(&["plan"]).contains("targets:\n    web:\n      package: \"@app/web\""));
}

#[cfg(unix)]
mod remote {
    use std::io::Write;
    use std::process::Stdio;

    use super::*;

    /// Writes an executable fake tool from a child process, so this process never holds it open
    /// for writing. Tests run on threads, and a child that another thread is starting inherits
    /// this process's open files until it execs. On Linux, running a file that such a child
    /// still holds open for writing fails with "Text file busy".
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

    /// `deployments` holds one `environment task state commit` line each, oldest first.
    const GH: &str = r#"#!/bin/sh
set -eu
body=$(cat)
[ ! -e "$FAKE/gh-down" ] || { echo "gh: HTTP 503" >&2; exit 1; }
# Targets finish together, and this state is a plain file.
# On Linux let the kernel release the lock when the fake client exits.
# macOS has no stock flock command, so keep the portable directory lock there.
if command -v flock >/dev/null 2>&1; then
    exec 9>"$FAKE/deployments.lock"
    flock -x 9
else
    until mkdir "$FAKE/lock" 2>/dev/null; do sleep 0.01; done
    trap 'rmdir "$FAKE/lock"' EXIT
fi
# Like gh, color the output on a pipe when a variable forces a terminal.
if [ -n "${GH_FORCE_TTY:-}" ] || [ "${CLICOLOR_FORCE:-0}" != 0 ]; then printf '\033[1;37m'; fi
field() { printf '%s' "$body" | sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p"; }
case "$2" in
  graphql)
    echo "read" >> "$FAKE/calls"
    index=0; separator=
    printf '{"data":{"repository":{'
    for environment in $(printf '%s' "$body" | grep -o 'environments: \[\\"[^\\]*' | sed 's/.*"//'); do
      printf '%s"t%s":{"nodes":[' "$separator" "$index"
      awk -v name="$environment" '$1 == name { line[++count] = $0 } END { for (i = count; i > 0; i--) { split(line[i], part, " "); printf "%s{\"task\":\"%s\",\"state\":\"%s\",\"commitOid\":\"%s\"}", (i < count ? "," : ""), part[2], part[3], part[4] } }' "$FAKE/deployments"
      printf ']}'
      index=$((index + 1)); separator=,
    done
    printf '}}}' ;;
  --method)
    case "$4" in
      repos/owner/app/git/ref/heads/main)
        printf '{"object":{"sha":"%s"}}' "$FAKE_MAIN" ;;
      repos/owner/app/deployments)
        [ ! -e "$FAKE/no-record" ] || { echo "gh: HTTP 403" >&2; exit 1; }
        echo "$(field environment) $(field task) PENDING $(field ref)" >> "$FAKE/deployments"
        echo "{\"id\":$(wc -l < "$FAKE/deployments")}" ;;
      repos/owner/app/deployments/*/statuses)
        id=${4#repos/owner/app/deployments/}; id=${id%/statuses}
        sed "${id}s/PENDING/ACTIVE/" "$FAKE/deployments" > "$FAKE/next"
        mv "$FAKE/next" "$FAKE/deployments"
        echo "record $(sed -n "${id}p" "$FAKE/deployments" | cut -d' ' -f1)" >> "$FAKE/calls"
        echo '{}' ;;
      *) exit 1 ;;
    esac ;;
  *) exit 1 ;;
esac
"#;
    const TURBO: &str =
        "#!/bin/sh\necho \"turbo $*\" >> \"$FAKE/calls\"\n[ ! -e \"$FAKE/fail-build\" ]\n";

    /// Answers with the files `live-status`, `live-body`, and the last argument.
    const CURL: &str = r#"#!/bin/sh
for url; do :; done
echo "check $url" >> "$FAKE/calls"
cat "$FAKE/live-body"
printf '\n%s %s' "$(cat "$FAKE/live-status")" "$url"
"#;

    struct Remote {
        tools: tempfile::TempDir,
        repository: tempfile::TempDir,
    }

    impl Remote {
        fn new() -> Self {
            let tools = tempfile::tempdir().unwrap();
            for (name, script) in [("gh", GH), ("turbo", TURBO), ("curl", CURL)] {
                write_tool(&tools.path().join(name), script);
            }
            for name in ["calls", "deployments"] {
                fs::write(tools.path().join(name), "").unwrap();
            }
            Self {
                tools,
                repository: fixture(),
            }
        }

        fn root(&self) -> &Path {
            self.repository.path()
        }

        fn prepare(&self, args: &[&str]) -> Command {
            self.prepare_in(self.root(), args)
        }

        fn prepare_in(&self, root: &Path, args: &[&str]) -> Command {
            let path = std::env::var("PATH").unwrap();
            let mut command = command(root, args);
            command
                .env("PATH", format!("{}:{path}", self.tools.path().display()))
                .env("FAKE", self.tools.path())
                .env("GITHUB_REPOSITORY", "owner/app");
            command
        }

        fn run(&self, args: &[&str]) -> Output {
            self.prepare(args).output().unwrap()
        }

        fn ok(&self, args: &[&str]) -> String {
            let output = self.run(args);
            assert!(output.status.success(), "{args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap()
        }

        fn failed(&self, args: &[&str]) -> String {
            let output = self.run(args);
            assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap()
        }

        fn set(&self, name: &str) {
            fs::write(self.tools.path().join(name), "").unwrap();
        }

        fn unset(&self, name: &str) {
            fs::remove_file(self.tools.path().join(name)).unwrap();
        }

        /// What happened since the last look.
        fn calls(&self) -> Vec<String> {
            let path = self.tools.path().join("calls");
            let calls = fs::read_to_string(&path).unwrap();
            fs::write(path, "").unwrap();
            calls.lines().map(str::to_owned).collect()
        }

        fn change(&self, path: &str) -> String {
            write(self.root(), path, path);
            commit(self.root(), path)
        }
    }

    #[test]
    fn retry_verifies_the_original_publication_without_a_second_upload() {
        let remote = Remote::new();
        let root = remote.root();
        write(root, "quality.yml", &CONFIG.replace(
            "      after: [api]",
            "      after: [api]\n      revision_file: apps/web/dist/release.json\n      check: {revision_url: https://example.com/release.json}",
        ));
        let sha = commit(root, "Publish the verified directory");
        write(root, "apps/web/dist/index.html", "checked bytes");
        let output = remote.tools.path().join("digest");
        let create = remote
            .prepare(&["artifact", "create", "apps/web/dist"])
            .env("GITHUB_OUTPUT", &output)
            .env("GITHUB_SHA", &sha)
            .env("GITHUB_RUN_ID", "42")
            .output()
            .unwrap();
        assert!(create.status.success(), "{create:?}");
        let evidence = fs::read_to_string(output).unwrap();
        let digest = evidence.trim().strip_prefix("digest=").unwrap();
        let run = |args: &[&str]| {
            let mut cmd = remote.prepare(&["run", "--force", "--format", "json"]);
            cmd.args(args)
                .env("GITHUB_SHA", &sha)
                .env("GITHUB_RUN_ID", "42")
                .env("QUALITY_ARTIFACT_DIGEST", digest)
                .env("GITHUB_REPOSITORY", "owner/app")
                .env("GITHUB_RUN_ATTEMPT", "1")
                .env("FAKE_MAIN", &sha)
                .env(
                    "QUALITY_DEPLOY_RECEIPT_DIR",
                    remote.tools.path().join("receipts"),
                );
            cmd
        };
        let web = ["--target", "web"];
        write(remote.tools.path(), "live-status", "403");
        write(remote.tools.path(), "live-body", "");
        assert!(!run(&web).status().unwrap().success());
        fs::remove_file(root.join("apps/web/dist/release.json")).unwrap();
        let retry = || {
            let mut cmd = run(&web);
            cmd.arg("--verify-only").env("GITHUB_RUN_ATTEMPT", "2");
            cmd
        };
        assert!(
            !retry()
                .env("FAKE_MAIN", "d".repeat(40))
                .output()
                .unwrap()
                .status
                .success()
        );
        write(remote.tools.path(), "live-status", "200");
        write(
            remote.tools.path(),
            "live-body",
            &format!(r#"{{"revision":"{sha}"}}"#),
        );
        for _ in 0..2 {
            let output = retry().output().unwrap();
            assert!(output.status.success(), "{output:?}");
        }
        let calls = remote.calls();
        assert_eq!(calls.iter().filter(|v| v.starts_with("step ")).count(), 1);
        assert_eq!(calls.iter().filter(|v| v.starts_with("record ")).count(), 1);
        assert_eq!(calls.iter().filter(|v| v.starts_with("check ")).count(), 3);
    }

    #[test]
    fn v6_uses_verified_site_bytes_once_and_refuses_stale_or_ambiguous_evidence() {
        let remote = Remote::new();
        let root = remote.root();
        write(root, "quality.yml", &CONFIG.replace(
            "      after: [api]",
            "      after: [api]\n      revision_file: apps/web/dist/release.json\n      check: {revision_url: https://example.com/release.json}",
        ));
        let sha = commit(root, "Publish the verified directory");
        write(root, "apps/web/dist/index.html", "checked bytes");
        let output = remote.tools.path().join("digest");
        let create = remote
            .prepare(&["artifact", "create", "apps/web/dist"])
            .env("GITHUB_OUTPUT", &output)
            .env("GITHUB_SHA", &sha)
            .env("GITHUB_RUN_ID", "42")
            .output()
            .unwrap();
        assert!(create.status.success(), "{create:?}");
        let evidence = fs::read_to_string(output).unwrap();
        let digest = evidence.trim().strip_prefix("digest=").unwrap();
        let run = |args: &[&str]| {
            let mut cmd = remote.prepare(&["run", "--force", "--format", "json"]);
            cmd.args(args)
                .env("GITHUB_SHA", &sha)
                .env("GITHUB_RUN_ID", "42")
                .env("QUALITY_ARTIFACT_DIGEST", digest);
            cmd
        };
        let web = ["--target", "web"];
        assert!(error(&run(&[]).output().unwrap()).contains("exactly one"));
        assert!(
            error(
                &run(&web)
                    .env("GITHUB_SHA", "f".repeat(40))
                    .output()
                    .unwrap()
            )
            .contains("GITHUB_SHA")
        );
        assert!(
            error(&run(&web).env("GITHUB_RUN_ID", "43").output().unwrap()).contains("artifact")
        );
        write(root, "apps/web/dist/index.html", "wrong");
        assert!(error(&run(&web).arg("--skip-build").output().unwrap()).contains("artifact"));
        assert!(remote.calls().is_empty());
        write(root, "apps/web/dist/index.html", "checked bytes");
        write(remote.tools.path(), "live-status", "200");
        write(
            remote.tools.path(),
            "live-body",
            &format!(r#"{{"revision":"{sha}"}}"#),
        );
        let out = run(&web).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let json: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(json["build"], "prebuilt");
        assert_eq!(
            remote.calls(),
            [
                "step web",
                "check https://example.com/release.json",
                "record production-web"
            ]
        );
    }

    #[test]
    fn a_shared_build_omits_prebuilt_targets_from_its_timing() {
        let remote = Remote::new();
        let log = remote.tools.path().join("timing.jsonl");
        let output = remote
            .prepare(&["build", "--force"])
            .env("QUALITY_DEPLOY_TIMINGS", &log)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let rows: Vec<Value> = fs::read_to_string(log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .filter(|row: &Value| row["phase"] == "build")
            .collect();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0]["target"], "docs");
        assert_eq!(rows[0]["skip_reason"], "no-build-task");
        assert_eq!(rows[1]["targets"], serde_json::json!(["api", "web"]));
        assert!(rows[1]["duration_ms"].is_number());
    }

    #[test]
    fn warn_after_reports_a_slow_step_on_stderr_without_its_arguments() {
        let remote = Remote::new();
        let root = remote.root();
        write(
            root,
            "quality.yml",
            &CONFIG.replace(
                "args: [steps.sh, docs]",
                "args: [slow.sh, --token=hidden-value]",
            ),
        );
        write(
            root,
            "slow.sh",
            "sleep 2\necho \"[ok] $QUALITY_DEPLOY_TARGET\"\n",
        );
        commit(root, "Slow docs upload");
        let output = remote.run(&[
            "run",
            "--force",
            "--target",
            "docs",
            "--no-record",
            "--format",
            "json",
            "--warn-after",
            "1",
        ]);
        assert!(output.status.success(), "{output:?}");
        let json: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(json["ok"], true, "{json}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        let notices: Vec<&str> = stderr
            .lines()
            .filter(|line| line.contains("Still running"))
            .collect();
        assert!(!notices.is_empty(), "{stderr}");
        for notice in &notices {
            assert!(
                notice.starts_with("[docs] Still running publish step 1 after "),
                "{notice}"
            );
            assert!(!notice.contains("hidden-value") && !notice.contains("slow.sh"));
        }
        assert!(stderr.contains("[docs] [ok] docs"), "{stderr}");

        let quiet = remote.run(&["run", "--force", "--target", "docs", "--no-record"]);
        assert!(quiet.status.success(), "{quiet:?}");
        assert!(
            !String::from_utf8(quiet.stderr)
                .unwrap()
                .contains("Still running")
        );
        let zero = remote.run(&["run", "--warn-after", "0"]);
        assert!(!zero.status.success(), "{zero:?}");
        assert!(
            String::from_utf8(zero.stderr)
                .unwrap()
                .contains("--warn-after")
        );
    }

    #[test]
    fn deploys_everything_once_and_then_only_changes() {
        let remote = Remote::new();
        let output = remote.ok(&["run"]);
        assert!(output.contains("no recorded deployment"), "{output}");
        let head = git(remote.root(), &["rev-parse", "HEAD"]);
        assert!(
            output.contains(&format!("[web] live web web production {head}")),
            "{output}"
        );
        // GitHub only masks a value when the command starts the line.
        assert!(output.lines().any(|line| line == "::add-mask::secret"));
        let calls = remote.calls();
        assert_eq!(
            calls[..2],
            [
                "read",
                "turbo run build --filter=@app/api --filter=@app/web"
            ]
        );
        let at = |call: &str| calls.iter().position(|other| other == call).unwrap();
        assert!(at("record production-api") < at("step web"), "{calls:?}");
        assert!(at("step docs") < at("record production-docs"), "{calls:?}");

        assert!(remote.ok(&["run"]).contains("Nothing to deploy"));
        assert_eq!(remote.calls(), ["read"]);

        remote.change("packages/tokens/color.json");
        remote.ok(&["run"]);
        assert_eq!(
            remote.calls(),
            [
                "read",
                "turbo run build --filter=@app/web",
                "step web",
                "record production-web"
            ]
        );
        // Another environment has its own history.
        assert!(
            remote
                .ok(&["plan", "--environment", "staging"])
                .contains("no recorded deployment")
        );
    }

    #[test]
    fn records_a_deployment_of_an_earlier_commit() {
        let remote = Remote::new();
        let served = git(remote.root(), &["rev-parse", "HEAD"]);
        remote.change("apps/web/index.ts");
        let output = remote.ok(&["record", "--target", "web", "--revision", &served]);
        assert!(
            output.contains(&format!("Recorded web at {served}.")),
            "{output}"
        );
        // The next plan compares with the commit that production serves.
        let plan = remote.ok(&["plan", "--target", "web"]);
        assert!(
            plan.contains(&format!("deploy  web: changed since {}", &served[..12])),
            "{plan}"
        );
    }

    /// A shell can force `gh` to color its output, which then no longer parses.
    #[test]
    fn ignores_variables_that_force_colored_output() {
        let remote = Remote::new();
        let forced = |args: &[&str]| {
            let output = remote
                .prepare(args)
                .env("CLICOLOR_FORCE", "1")
                .env("GH_FORCE_TTY", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        forced(&["run"]);
        assert!(remote.calls().contains(&"record production-web".to_owned()));
        assert!(forced(&["plan"]).contains("Nothing to deploy"));
    }

    #[test]
    fn a_failed_target_stays_pending_after_unrelated_commits() {
        let remote = Remote::new();
        remote.ok(&["run"]);
        remote.calls();
        remote.change("apps/api/index.ts");
        remote.change("apps/web/index.ts");
        remote.change("manual/page.md");
        remote.set("fail-api");
        let output = remote.failed(&["run"]);
        assert!(
            output.contains("web: skipped, because api was not deployed"),
            "{output}"
        );
        assert!(output.contains("Still to deploy: api, web"), "{output}");
        let calls = remote.calls();
        assert!(!calls.contains(&"step web".to_owned()), "{calls:?}");
        // The independent target finished, so it is not repeated.
        assert!(calls.contains(&"record production-docs".to_owned()));

        remote.unset("fail-api");
        remote.change("README.md");
        remote.ok(&["run"]);
        assert_eq!(
            remote.calls()[2..],
            [
                "step api",
                "record production-api",
                "step web",
                "record production-web"
            ]
        );
    }

    #[test]
    fn a_failed_build_deploys_nothing() {
        let remote = Remote::new();
        remote.set("fail-build");
        remote.failed(&["run"]);
        assert_eq!(remote.calls().len(), 2);
        remote.unset("fail-build");
        remote.ok(&["build"]);
        remote.calls();
        remote.ok(&["run", "--skip-build", "--target", "web"]);
        assert_eq!(
            remote.calls(),
            ["read", "step web", "record production-web"]
        );
    }

    #[test]
    fn never_puts_an_older_commit_back_by_accident() {
        let remote = Remote::new();
        let old = git(remote.root(), &["rev-parse", "HEAD"]);
        remote.change("apps/web/index.ts");
        remote.ok(&["run"]);
        git(remote.root(), &["checkout", "--quiet", &old]);
        let output = remote.ok(&["run", "--target", "web"]);
        assert!(output.contains("is already deployed"), "{output}");
        // An intended rollback is possible, and the next commit is compared with it.
        remote.ok(&["run", "--target", "web", "--force"]);
        git(remote.root(), &["checkout", "--quiet", "main"]);
        assert!(remote.ok(&["plan"]).contains("deploy  web: changed since"));
    }

    #[test]
    fn an_unknown_history_is_an_error_and_not_a_first_deployment() {
        let remote = Remote::new();
        remote.set("gh-down");
        assert!(error(&remote.run(&["run"])).contains("could not read the last deployments"));
        remote.unset("gh-down");

        // A workflow job with an environment also creates deployments, and a deployment
        // without a result did not finish.
        let head = git(remote.root(), &["rev-parse", "HEAD"]);
        let gone = "a".repeat(40);
        let record = |lines: &str| {
            fs::write(remote.tools.path().join("deployments"), lines).unwrap();
            remote.ok(&["plan", "--target", "web"])
        };
        let plan = record(&format!(
            "production-web deploy ACTIVE {head}\nproduction-web quality-deploy PENDING {head}\n"
        ));
        assert!(plan.contains("no recorded deployment"), "{plan}");
        let plan = record(&format!("production-web quality-deploy INACTIVE {head}\n"));
        assert!(plan.contains("no changes since"), "{plan}");
        let plan = record(&format!("production-web quality-deploy ACTIVE {gone}\n"));
        assert!(plan.contains("no longer exists"), "{plan}");

        let shallow = tempfile::tempdir().unwrap();
        let url = format!("file://{}", remote.root().display());
        remote.change("README.md");
        let target = shallow.path().join("clone");
        let target = target.to_str().unwrap();
        git(
            remote.root(),
            &["clone", "--quiet", "--depth=1", &url, target],
        );
        let mut command = remote.prepare_in(Path::new(target), &["plan", "--target", "web"]);
        assert!(error(&command.output().unwrap()).contains("fetch-depth: 0"));
    }

    #[test]
    fn a_deployment_that_cannot_be_recorded_fails() {
        let remote = Remote::new();
        remote.set("no-record");
        let output = remote.failed(&["run", "--target", "docs"]);
        assert!(output.contains("deployed, but not recorded"), "{output}");
        remote.ok(&["run", "--target", "docs", "--no-record"]);
        remote.unset("no-record");
        remote.ok(&["record", "--target", "docs"]);
        assert!(remote.ok(&["plan"]).contains("docs: no changes"));
    }

    #[test]
    fn a_link_outside_the_build_stops_publication() {
        let remote = Remote::new();
        let outside = tempfile::tempdir().unwrap();
        write(
            remote.root(),
            "quality.yml",
            r#"version: 1
deploy:
  targets:
    docs:
      inputs: [manual]
      revision_file: dist/release.json
      steps: [{command: sh, args: [steps.sh, docs]}]
"#,
        );
        commit(remote.root(), "Check the build path");
        std::os::unix::fs::symlink(outside.path(), remote.root().join("dist")).unwrap();
        assert!(remote.failed(&["run"]).contains("could not write revision"));
        assert!(!outside.path().join("release.json").exists());
        assert_eq!(remote.calls(), ["read"]);
    }

    #[test]
    fn revision_is_written_after_a_custom_build_and_before_upload() {
        let remote = Remote::new();
        write(
            remote.root(),
            "quality.yml",
            r#"version: 1
deploy:
  targets:
    docs:
      inputs: [manual]
      revision_file: dist/release.json
      revision_before_step: 2
      steps:
        - command: mkdir
          args: [dist]
        - command: sh
          args: [-c, 'grep -q "$QUALITY_DEPLOY_REVISION" dist/release.json']
"#,
        );
        let head = commit(remote.root(), "Build then publish");
        remote.ok(&["run"]);
        let file = fs::read(remote.root().join("dist/release.json")).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&file).unwrap(),
            serde_json::json!({"revision":head})
        );
    }

    #[test]
    fn a_target_is_recorded_only_after_its_production_check() {
        let remote = Remote::new();
        write(
            remote.root(),
            "quality.yml",
            "version: 1\ndeploy:\n  targets:\n    docs:\n      inputs: [manual]\n      external_revision: true\n      steps: [{command: sh, args: [steps.sh, docs]}]\n      check:\n        urls: [https://docs.test/]\n        revision_url: https://docs.test/release.json\n",
        );
        let head = commit(remote.root(), "Check the site");
        let live = |status: &str, revision: &str| {
            fs::write(remote.tools.path().join("live-status"), status).unwrap();
            let body = format!("{{\"revision\":\"{revision}\"}}");
            fs::write(remote.tools.path().join("live-body"), body).unwrap();
        };
        let run = |args: &[&str]| {
            let mut command = remote.prepare(args);
            command.env("QUALITY_DEPLOY_WAIT_SECONDS", "0");
            let output = command.output().unwrap();
            let text = String::from_utf8(output.stdout).unwrap();
            (output.status.code(), text)
        };
        let requests = [
            "check https://docs.test/",
            "check https://docs.test/release.json",
        ];

        // The URLs belong to production, so another environment cannot use them.
        live("503", "old");
        let (code, output) = run(&["run", "--environment", "staging"]);
        assert_eq!(code, Some(0), "{output}");
        assert_eq!(remote.calls(), ["read", "step docs", "record staging-docs"]);

        live("200", "old");
        let (code, output) = run(&["run"]);
        assert_eq!(code, Some(1), "{output}");
        assert!(output.contains("still serves \"old\""), "{output}");
        assert!(output.contains("Still to deploy: docs"), "{output}");
        assert_eq!(remote.calls()[2..], requests);

        live("200", &head);
        let (code, output) = run(&["run"]);
        assert_eq!(code, Some(0), "{output}");
        assert_eq!(remote.calls()[2..4], requests);
        assert!(remote.ok(&["plan"]).contains("docs: no changes"));
    }

    #[test]
    fn writes_the_selection_for_later_workflow_jobs() {
        let remote = Remote::new();
        remote.ok(&["run"]);
        let written = |remote: &Remote| {
            let path = remote.tools.path().join("output");
            let _ = fs::remove_file(&path);
            let mut command = remote.prepare(&["plan", "--github-output"]);
            assert!(
                command
                    .env("GITHUB_OUTPUT", &path)
                    .status()
                    .unwrap()
                    .success()
            );
            fs::read_to_string(path).unwrap()
        };
        assert_eq!(
            written(&remote),
            "any=false\ntargets=[]\napi=false\ndocs=false\nweb=false\n"
        );
        remote.change("tsconfig.json");
        assert_eq!(
            written(&remote),
            "any=true\ntargets=[\"api\",\"web\"]\napi=true\ndocs=false\nweb=true\n"
        );
    }
}

#[test]
fn phase_timings_preserve_plan_json_and_protected_deploys_fail_before_publish() {
    let dir = fixture();
    let root = dir.path();
    let log = dir.path().join(".git/timing.jsonl");
    let out = command(root, &["plan", "--base", "HEAD", "--format", "json"])
        .env("QUALITY_DEPLOY_TIMINGS", &log)
        .env("GITHUB_RUN_ID", "987")
        .env("GITHUB_RUN_ATTEMPT", "2")
        .env("QUALITY_ARTIFACT_DIGEST", "a".repeat(64))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let _: Value = serde_json::from_slice(&out.stdout).unwrap();
    let rows: Vec<Value> = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows[0]["schema_version"], 1);
    assert_eq!(rows[0]["run_id"], 987);
    assert_eq!(rows[0]["attempt"], 2);
    assert_eq!(rows[0]["artifact_digest"], "a".repeat(64));
    assert_eq!(rows[0]["target_count"], 0);
    assert_eq!(rows[1]["skip_reason"], "unchanged");
    let output = command(
        root,
        &[
            "run",
            "--force",
            "--skip-build",
            "--require-revision-check",
            "--no-record",
        ],
    )
    .output()
    .unwrap();
    assert!(error(&output).contains("revision_url"));
}

#[test]
fn site_evidence_is_external_and_binds_every_file_to_revision_and_run() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "dist/index.html", "hello");
    write(root, "dist/.well-known/id", "hidden");
    let evidence = root.join("outputs");
    let run = |mode: &str| {
        let mut cmd = command(
            root,
            &["artifact", mode, "dist", "--require", ".well-known/id"],
        );
        cmd.env("GITHUB_SHA", "a".repeat(40))
            .env("GITHUB_RUN_ID", "123")
            .env("GITHUB_OUTPUT", &evidence);
        cmd
    };
    let out = run("create").output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let text = fs::read_to_string(&evidence).unwrap();
    let digest = text.trim().strip_prefix("digest=").unwrap();
    // Keep the digest compatible with artifacts produced by earlier CLI versions.
    assert_eq!(
        digest,
        "b392247c91df2badc2e2528148390640fb922412574f57acee9b74b1b8d99ef9"
    );
    let verify = || {
        let mut cmd = run("verify");
        cmd.env("QUALITY_ARTIFACT_DIGEST", digest);
        cmd
    };
    assert!(verify().output().unwrap().status.success());
    assert!(
        !verify()
            .env("GITHUB_RUN_ID", "124")
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        !verify()
            .env("GITHUB_SHA", "b".repeat(40))
            .output()
            .unwrap()
            .status
            .success()
    );
    write(root, "dist/.well-known/id", "changed");
    assert!(!verify().output().unwrap().status.success());
    fs::remove_file(root.join("dist/.well-known/id")).unwrap();
    assert!(!run("create").output().unwrap().status.success());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            root.join("dist/index.html"),
            root.join("dist/.well-known/id"),
        )
        .unwrap();
        assert!(!run("create").output().unwrap().status.success());
    }
}

#[test]
fn migrate_recovers_a_legacy_config_before_normal_validation() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("quality.yml");
    let source = include_str!("fixtures/deploy/legacy.yml");
    fs::write(&file, source).unwrap();
    let invalid = command(root.path(), &["plan", "--force"]).output().unwrap();
    let reason = error(&invalid);
    assert!(
        reason.contains("docs") && reason.contains("quality migrate"),
        "{reason}"
    );

    // A pin must not hand this removed command to an older binary that can still write.
    let pin = root.path().join(".quality-version");
    fs::write(&pin, "5.3.0\n").unwrap();
    for args in [&["migrate"][..], &["migrate", "--write"]] {
        let removed = command(root.path(), args).output().unwrap();
        assert_eq!(removed.status.code(), Some(2), "{removed:?}");
        let reason = error(&removed);
        assert!(reason.contains("removed in Quality 6"), "{reason}");
        assert!(reason.contains("quality migrate --write"), "{reason}");
        assert!(!reason.contains("deprecated"), "{reason}");
        assert_eq!(fs::read_to_string(&file).unwrap(), source);
    }

    // `quality migrate` previews and then converts the same markers.
    let migrate = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_quality"))
            .env("QUALITY_AGENT", "0")
            .arg("--root")
            .arg(root.path())
            .arg("migrate")
            .args(args)
            .output()
            .unwrap()
    };
    let preview = migrate(&["--format", "json"]);
    let report: Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(report["dry_run"], true, "{report}");
    assert_eq!(report["target_major"], 6, "{report}");
    assert_eq!(fs::read_to_string(&file).unwrap(), source);
    let first = migrate(&["--write", "--format", "json"]);
    let report: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(first.status.code(), Some(1), "{report}");
    assert_eq!(fs::read_to_string(&pin).unwrap(), "5.3.0\n");
    assert_eq!(report["written"].as_array().unwrap().len(), 1, "{report}");
    let migrated = fs::read_to_string(&file).unwrap();
    assert!(migrated.contains("# Preserve the workspace build and upload order."));
    let mut expected: Value = yaml_serde::from_str(source).unwrap();
    let docs = &mut expected["deploy"]["targets"]["docs"];
    docs["steps"].as_array_mut().unwrap().remove(1);
    docs["revision_file"] = "apps/docs/dist/release.json".into();
    docs["revision_before_step"] = 2.into();
    assert_eq!(yaml_serde::from_str::<Value>(&migrated).unwrap(), expected);
    // A second write has nothing left to convert.
    let again = migrate(&["--write", "--format", "json"]);
    let report: Value = serde_json::from_slice(&again.stdout).unwrap();
    assert!(report["written"].as_array().unwrap().is_empty(), "{report}");
    assert_eq!(fs::read_to_string(file).unwrap(), migrated);
}

#[test]
fn migration_leaves_custom_marker_commands_untouched() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("quality.yml");
    let original = include_str!("fixtures/deploy/legacy.yml");
    for source in [
        original.replace("printf ", "prepare && printf "),
        original.replace("release.json']", "release.json && notify']"),
        original.replace("apps/docs/dist", "$OUTPUT"),
        original.replace("command: sh", "command: custom-script"),
    ] {
        assert_ne!(source, original);
        fs::write(&file, &source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_quality"))
            .arg("--root")
            .arg(root.path())
            .args(["migrate", "--write"])
            .output()
            .unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), source);
        let feedback = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            feedback.contains("docs") && feedback.contains("revision_file"),
            "{feedback}"
        );
    }
}

#[test]
fn compact_preview_writes_true_only_for_exact_generated_root_steps() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let wrangler = "        - name: Deploy to Cloudflare Workers\n          command: wrangler\n          args: [deploy]\n";
    let build = "        - name: Build the Worker with OpenNext\n          command: pnpm\n          args: [exec, opennextjs-cloudflare, build]\n";
    let ship = "        - name: Deploy to Cloudflare Workers\n          command: pnpm\n          args: [exec, opennextjs-cloudflare, deploy]\n";
    let target = |id: &str, steps: &str| {
        format!(
            "    {id}:\n      inputs: [{id}]\n      steps:\n{steps}      revision_file: {id}/release.json\n"
        )
    };
    let original = [
        "version: 1\ndeploy:\n  targets:\n".to_owned(),
        target("root", wrangler),
        target("next", &format!("{build}{ship}")),
        target(
            "folder",
            &format!("{wrangler}          working_directory: apps/web\n"),
        ),
        // Near misses keep every step and option.
        target(
            "unnamed",
            "        - command: wrangler\n          args: [deploy]\n",
        ),
        target(
            "renamed",
            &wrangler.replace("Cloudflare Workers", "Workers"),
        ),
        target("extra", &format!("{wrangler}{wrangler}")),
        target("swapped", &format!("{ship}{build}")),
        target(
            "partial",
            &format!("{build}{ship}          working_directory: apps/web\n"),
        ),
    ]
    .concat();
    write(root, "quality.yml", &original);
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_quality"))
            .env("QUALITY_AGENT", "0")
            .arg("--root")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let show = || run(&["config", "show", "--format", "json"]);
    let preview = || run(&["config", "simplify", "--compact"]);
    let before = show();
    let short = preview();
    let preview_yaml: Value = yaml_serde::from_str(&short).unwrap();
    let targets = &preview_yaml["deploy"]["targets"];
    assert_eq!(targets["root"]["worker"], true);
    assert_eq!(targets["next"]["open_next"], true);
    assert_eq!(targets["folder"]["worker"], "apps/web");
    for id in ["unnamed", "renamed", "extra", "swapped", "partial"] {
        assert!(
            targets[id]["steps"].is_array(),
            "{id} lost steps in {short}"
        );
    }
    assert_eq!(
        fs::read_to_string(root.join("quality.yml")).unwrap(),
        original
    );
    write(root, "quality.yml", &short);
    assert_eq!(show(), before);
    assert_eq!(preview(), short);
}

#[test]
fn compact_preview_shortens_only_exact_same_origin_checks() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let target = |id: &str, check: &str| {
        format!(
            "    {id}:\n      inputs: [{id}]\n      steps: [{{command: wrangler, args: [deploy]}}]\n      revision_file: {id}/release.json\n      check:\n{check}"
        )
    };
    let revision = "        revision_url: https://example.com/release.json\n";
    let original = [
        "version: 1\ndeploy:\n  targets:\n".to_owned(),
        target(
            "paths",
            &format!("        urls: ['https://example.com/', 'https://example.com/docs/?a=1']\n{revision}"),
        ),
        target("marker", revision),
        // Near misses keep the long form.
        target(
            "other",
            &format!("        urls: ['https://example.com/', 'https://other.example/']\n{revision}"),
        ),
        target(
            "sibling",
            &format!("        urls: ['https://example.com.evil/']\n{revision}"),
        ),
        target(
            "double",
            &format!("        urls: ['https://example.com//docs']\n{revision}"),
        ),
        "    no-marker:\n      inputs: [no-marker]\n      steps: [{command: wrangler, args: [deploy]}]\n      check:\n        urls: ['https://example.com/', 'https://example.com/docs/']\n".to_owned(),
    ]
    .concat();
    write(root, "quality.yml", &original);
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_quality"))
            .env("QUALITY_AGENT", "0")
            .arg("--root")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let show = || run(&["config", "show", "--format", "json"]);
    let preview = || run(&["config", "simplify", "--compact"]);
    let before = show();
    let short = preview();
    let preview_yaml: Value = yaml_serde::from_str(&short).unwrap();
    let targets = &preview_yaml["deploy"]["targets"];
    let url = "https://example.com/release.json";
    assert_eq!(targets["paths"]["revision_url"], url, "{short}");
    assert_eq!(
        targets["paths"]["check"],
        serde_json::json!(["/", "/docs/?a=1"]),
        "{short}"
    );
    assert_eq!(targets["marker"]["revision_url"], url, "{short}");
    assert!(targets["marker"].get("check").is_none(), "{short}");
    assert_eq!(
        targets["no-marker"]["check"]["origin"],
        "https://example.com"
    );
    for id in ["other", "sibling", "double"] {
        assert!(targets[id]["check"].is_object(), "{id} changed in {short}");
        assert!(
            targets[id].get("revision_url").is_none(),
            "{id} changed in {short}"
        );
    }
    assert_eq!(
        fs::read_to_string(root.join("quality.yml")).unwrap(),
        original
    );
    // The preview loads to the same configuration and is already as short as it gets.
    write(root, "quality.yml", &short);
    assert_eq!(show(), before);
    assert_eq!(preview(), short);
}

#[test]
fn target_revision_url_keeps_the_marker_requirements_of_the_long_form() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let load = |fields: &str| {
        write(
            root,
            "quality.yml",
            &format!(
                "version: 1\ndeploy:\n  targets:\n    docs:\n      inputs: [manual]\n      steps: [[wrangler, deploy]]\n{fields}"
            ),
        );
        Command::new(env!("CARGO_BIN_EXE_quality"))
            .env("QUALITY_AGENT", "0")
            .arg("--root")
            .arg(root)
            .args(["config", "show", "--format", "json"])
            .output()
            .unwrap()
    };
    let revision = "      revision_url: https://docs.test/release.json\n";
    let long = load(
        "      revision_file: dist/release.json\n      check:\n        urls: ['https://docs.test/']\n        revision_url: https://docs.test/release.json\n",
    );
    assert!(long.status.success(), "{long:?}");
    let short = load(&format!(
        "      revision_file: dist/release.json\n{revision}      check: [/]\n"
    ));
    assert!(short.status.success(), "{short:?}");
    assert_eq!(short.stdout, long.stdout);
    for fields in [
        revision.to_owned(),
        format!("{revision}      check: [/]\n"),
        format!(
            "{revision}      external_revision: true\n      revision_file: dist/release.json\n"
        ),
        format!(
            "{revision}      revision_file: dist/release.json\n      check: {{urls: ['https://docs.test/']}}\n"
        ),
        "      revision_file: dist/release.json\n      check: [/]\n".to_owned(),
    ] {
        let output = load(&fields);
        assert!(!output.status.success(), "{fields} loaded: {output:?}");
    }
    let external = load(&format!("{revision}      external_revision: true\n"));
    assert!(external.status.success(), "{external:?}");
}

#[test]
fn compact_deploy_syntax_preserves_the_plan_and_detects_changed_arguments() {
    let repository = fixture();
    let root = repository.path();
    let short = CONFIG.replace(
        "command: sh\n          args: [steps.sh, api]",
        "run: [sh, steps.sh, api]",
    );
    assert_ne!(CONFIG, short);
    write(root, "quality.yml", &short);
    commit(root, "Shorten the deploy step");
    assert!(ids(root).is_empty());
    write(
        root,
        "quality.yml",
        &short.replace("steps.sh, api", "other.sh, api"),
    );
    commit(root, "Replace the deploy script");
    assert!(ids(root).contains(&"api".to_owned()));
}

#[test]
fn v6_rejects_source_validation_before_deploy_or_release_and_reports_all_locations() {
    let temp = fixture();
    let root = temp.path();
    write(
        root,
        "package.json",
        r#"{"name":"app","version":"1.0.0","scripts":{"prepare-release":"pnpm run validate"}}"#,
    );
    write(
        root,
        "quality.yml",
        r#"version: 1
release:
  packages: {app: {version: package.json}}
  before_publish:
    - command: pnpm
      args: [run, prepare-release]
deploy:
  targets:
    docs:
      inputs: [manual]
      steps:
        - command: pnpm
          args: [test]
"#,
    );
    write(
        root,
        ".github/workflows/publish.yml",
        r#"jobs:
  ci:
    steps:
      - run: pnpm test
  deploy:
    needs: ci
    steps:
      - run: pnpm run lint --token private-value
      - run: quality deploy run --target docs
"#,
    );
    let audit = command(root, &["audit", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(audit.status.code(), Some(1), "{audit:?}");
    let data: Value = serde_json::from_slice(&audit.stdout).unwrap();
    assert_eq!(data["ok"], false);
    assert_eq!(data["findings"].as_array().unwrap().len(), 3, "{data}");
    let text = data.to_string();
    assert!(
        text.contains("docs") && text.contains("before_publish") && text.contains("publish.yml")
    );
    assert!(!text.contains("private-value"));

    for args in [
        &["deploy", "plan", "--force"][..],
        &["deploy", "build", "--force"],
        &["deploy", "run", "--force", "--skip-build", "--no-record"],
        &["release", "publish", "--dry-run"],
        &["release", "check"],
        &["check", "--quick", "--no-cache", "--format", "pretty"],
        &["check", "--dry-run"],
        &["ci", "local"],
        &["impact", "run", "--full"],
        &["doctor", "--format", "pretty"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_quality"))
            .arg("--root")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        if args[0] == "doctor" || (args[0] == "check" && !args.contains(&"--dry-run")) {
            assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
            let report = String::from_utf8_lossy(&out.stdout);
            for location in ["docs", "before_publish", "publish.yml"] {
                assert!(report.contains(location), "{args:?}: {report}");
            }
            assert!(!report.contains("private-value"));
            continue;
        }
        let message = error(&out);
        assert!(
            message.contains("deployment policy failed"),
            "{args:?}: {message}"
        );
    }
}

#[test]
fn v6_allows_separate_validation_and_keeps_live_checks_and_dry_runs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        ".github/workflows/deploy.yaml",
        r#"jobs:
  ci:
    steps:
      - run: pnpm test
      - run: pnpm exec wrangler deploy --dry-run
  publish:
    needs: ci
    steps:
      - run: pnpm run check:security
      - run: quality deploy run --target docs --skip-build
      - run: pnpm run test:smoke
      - run: curl --fail https://example.com
"#,
    );
    let output = command(root, &["audit", "--format", "json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let data: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(data["ok"], true);
    assert!(data["findings"].as_array().unwrap().is_empty());
}

#[test]
fn v6_audit_ignores_validation_that_cannot_run_with_publication() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let findings = |check: &str, publish: &str, extra: &str| {
        write(
            root,
            ".github/workflows/ci.yml",
            &format!(
                "jobs:
  ci:
    steps:
      - if: {check}
        run: quality check
      - if: {publish}
        run: npm publish
{extra}"
            ),
        );
        let out = command(root, &["audit", "--format", "json"])
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(out.status.success(), report["ok"] == true, "{out:?}");
        report["findings"].as_array().unwrap().len()
    };
    let pull = "github.event_name == 'pull_request'";
    let push = "github.event_name == 'push'";
    assert_eq!(findings(pull, push, ""), 0);
    assert_eq!(findings(&format!("\"${{{{ {pull} }}}}\""), push, ""), 0);
    assert_eq!(findings("\"github.event_name != 'push'\"", push, ""), 0);
    assert_eq!(findings(pull, "false", ""), 0);
    assert_eq!(findings(pull, "\"github.event_name == 'PUSH'\"", ""), 0);

    assert_eq!(findings(push, "\"github.event_name == 'PUSH'\"", ""), 1);
    assert_eq!(findings(pull, &format!("\"{push} || always()\""), ""), 1);
    assert_eq!(
        findings("\"env.KIND == 'a'\"", "\"env.KIND == 'b'\"", ""),
        1
    );
    assert_eq!(findings(pull, &format!("\"({push})\""), ""), 1);
    assert_eq!(findings(pull, push, "      - run: npm publish\n"), 1);
    assert_eq!(
        findings(
            pull,
            push,
            &format!("      - if: {pull}\n        run: npm publish\n")
        ),
        1
    );
}

#[test]
fn v6_prebuilt_runs_reject_tracked_edits_before_publishing() {
    let temp = fixture();
    let root = temp.path();
    let fake = root.join(".git");
    let run = || {
        command(
            root,
            &[
                "run",
                "--force",
                "--skip-build",
                "--no-record",
                "--target",
                "docs",
            ],
        )
        .env("FAKE", &fake)
        .output()
        .unwrap()
    };
    write(root, "README.md", "unstaged\n");
    assert!(error(&run()).contains("commit or stash"));
    git(root, &["add", "README.md"]);
    assert!(error(&run()).contains("commit or stash"));
    assert!(!fake.join("calls").exists());

    git(root, &["commit", "--quiet", "--message", "Update README"]);
    write(root, "dist/index.html", "built\n");
    let output = run();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        fs::read_to_string(fake.join("calls")).unwrap(),
        "step docs\n"
    );
}

#[test]
fn v6_audit_follows_package_scripts_once_and_respects_the_build_owner() {
    let temp = fixture();
    let root = temp.path();
    write(
        root,
        "apps/web/package.json",
        r#"{
      "name": "@app/web",
      "scripts": {
        "predeploy": "pnpm run verify-source",
        "verify-source": "pnpm run verify-source && pnpm exec quality check",
        "deploy": "pnpm run build && wrangler deploy"
      }
    }"#,
    );
    let inspect = |extra: &str| {
        write(
            root,
            "quality.yml",
            &format!(
                "version: 1\ndeploy:\n  targets:\n    web:\n      package: '@app/web'\n{extra}"
            ),
        );
        let out = command(root, &["audit", "--format", "json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        report["findings"].as_array().unwrap().len()
    };
    assert_eq!(inspect(""), 2);
    assert_eq!(inspect("      build: false\n"), 1);
}

#[test]
fn v6_prevents_hidden_quality_runs_from_deploy_scripts() {
    let temp = tempfile::tempdir().unwrap();
    for args in [
        &["check"][..],
        &["perf", "check"],
        &["ci", "local"],
        &["impact", "run", "--full"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_quality"))
            .arg("--root")
            .arg(temp.path())
            .args(args)
            .env("QUALITY_DEPLOY_REVISION", "a".repeat(40))
            .output()
            .unwrap();
        assert!(
            error(&output).contains("move source validation"),
            "{args:?}"
        );
    }
}

#[test]
fn deploy_policy_protects_plain_package_scripts_without_configuration() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "package.json",
        r#"{"scripts":{"deploy":"pnpm run bundle && wrangler deploy","bundle":"pnpm test && vite build"}}"#,
    );
    let audit = command(root, &["audit", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(audit.status.code(), Some(1), "{audit:?}");
    let report: Value = serde_json::from_slice(&audit.stdout).unwrap();
    assert!(
        report["findings"][0]
            .as_str()
            .unwrap()
            .contains("package.json")
    );
    write(
        root,
        "package.json",
        r#"{"scripts":{"deploy":"wrangler deploy && pnpm run test:smoke"}}"#,
    );
    assert!(command(root, &["audit"]).output().unwrap().status.success());
}

/// Run the audit and return its findings, asserting that the exit status agrees.
fn audit_findings(root: &Path) -> Vec<String> {
    let out = command(root, &["audit", "--format", "json"])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.success(), report["ok"] == true, "{out:?}");
    report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|finding| finding.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn v6_audits_root_deploy_scripts_alongside_unrelated_targets_once() {
    let temp = fixture();
    let root = temp.path();
    // The fixture's targets run their own steps and never reach the root scripts.
    write(
        root,
        "package.json",
        r#"{"name":"root","private":true,"scripts":{"deploy":"pnpm test && wrangler deploy"}}"#,
    );
    let findings = audit_findings(root);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("package.json"), "{findings:?}");

    let target = |manager: &str| {
        write(
            root,
            "quality.yml",
            &format!(
                "version: 1\ndeploy:\n  targets:\n    docs:\n      inputs: [manual]\n      steps:\n        - command: {manager}\n          args: [run, deploy]\n"
            ),
        );
        audit_findings(root)
    };
    // The target runs the same root script, so its finding already covers it.
    let findings = target("pnpm");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("`docs`"), "{findings:?}");

    write(
        root,
        "package.json",
        r#"{"name":"root","private":true,"scripts":{"predeploy":"pnpm test","deploy":"wrangler deploy"}}"#,
    );
    // npm runs predeploy with the target, so the target reports it once.
    let findings = target("npm");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("`docs`"), "{findings:?}");
    // pnpm does not, so the target is clean and the root lifecycle is reported.
    let findings = target("pnpm");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("package.json"), "{findings:?}");
}

#[test]
fn v6_follows_npm_lifecycle_scripts_of_nested_runs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let scripts = |run: &str| {
        write(
            root,
            "package.json",
            &format!(
                r#"{{"scripts":{{"deploy":"{run} ship","ship":"{run} ship && wrangler deploy","preship":"npm test","postship":"npm run deploy"}}}}"#
            ),
        );
        audit_findings(root)
    };
    // deploy -> npm run ship -> preship: npm test, through a cycle back to deploy.
    let findings = scripts("npm run");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("package.json"), "{findings:?}");
    assert_eq!(scripts("npm run-script").len(), 1);

    write(
        root,
        "package.json",
        r#"{"scripts":{"deploy":"npm run ship","ship":"wrangler deploy","postship":"npm test"}}"#,
    );
    assert_eq!(audit_findings(root).len(), 1);

    // Only infer npm lifecycle hooks when the invocation enables them.
    for run in [
        "pnpm run",
        "yarn run",
        "bun run",
        "npm --ignore-scripts run",
        "npm --ignore-scripts=true run",
    ] {
        assert_eq!(scripts(run), Vec::<String>::new(), "{run}");
    }
}

fn publishing_job(root: &Path, first: &str, last: &str) -> Vec<String> {
    write(
        root,
        ".github/workflows/publish.yml",
        &format!(
            "on: push\njobs:\n  publish:\n    runs-on: ubuntu-latest\n    steps:\n      - run: {first}\n      - run: {last}\n"
        ),
    );
    audit_findings(root)
}

#[test]
fn workflow_install_does_not_run_the_package_ci_script() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "package.json",
        r#"{"scripts":{"ci":"npm test","install":"echo installed"}}"#,
    );
    for install in ["npm ci", "npm ci --ignore-scripts", "npm --silent ci"] {
        assert!(
            publishing_job(root, install, "npm publish").is_empty(),
            "{install}"
        );
    }
    for check in ["npm run ci", "npm run-script ci"] {
        assert_eq!(
            publishing_job(root, check, "npm publish").len(),
            1,
            "{check}"
        );
    }
}

#[test]
fn workflow_scripts_use_the_selected_package_in_both_directions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "package.json",
        r#"{"private":true,"workspaces":["apps/*"],"scripts":{"verify:web":"echo ok","prepare:web":"npm test"}}"#,
    );
    git(root, &["init", "--quiet"]);
    write(root, "pnpm-workspace.yaml", "packages: ['apps/*']\n");
    write(
        root,
        "apps/web/package.json",
        r#"{"name":"@team/web","scripts":{"verify:web":"npm run unit","unit":"npm test","prepare:web":"echo ok","ship":"npm publish"}}"#,
    );
    for prefix in [
        "pnpm --dir apps/web",
        "pnpm --dir=apps/web",
        "pnpm --filter ./apps/web",
        "pnpm -C apps/web",
        "npm --prefix apps/web",
        "pnpm --filter @team/web",
        "npm --workspace @team/web",
        "yarn workspace @team/web",
    ] {
        let findings = publishing_job(root, &format!("{prefix} run verify:web"), "npm publish");
        assert_eq!(findings.len(), 1, "{prefix}: {findings:?}");
        assert!(
            publishing_job(root, &format!("{prefix} run prepare:web"), "npm publish").is_empty(),
            "{prefix}"
        );
        assert_eq!(
            publishing_job(root, "npm test", &format!("{prefix} run ship")).len(),
            1,
            "{prefix}"
        );
    }
    assert_eq!(
        publishing_job(
            root,
            "npm run verify:web --workspace=@team/web",
            "npm publish"
        )
        .len(),
        1
    );
    for prefix in ["pnpm --filter missing", "pnpm --dir missing"] {
        assert!(
            publishing_job(root, &format!("{prefix} run prepare:web"), "npm publish").is_empty(),
            "{prefix}"
        );
    }
}

#[test]
fn workflow_publication_follows_package_scripts_and_respects_guards() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "package.json",
        r#"{"scripts":{"ship":"npm run release:site","release:site":"npm publish","preview":"npm publish --dry-run","loop":"npm run loop"}}"#,
    );
    for publisher in ["npm run ship", "npm run release:site"] {
        let findings = publishing_job(root, "npm test", publisher);
        assert_eq!(findings.len(), 1, "{publisher}: {findings:?}");
        assert!(findings[0].contains("step 1"));
    }
    for script in ["npm run preview", "npm run loop", "echo npm publish"] {
        assert!(
            publishing_job(root, "npm test", script).is_empty(),
            "{script}"
        );
    }
    assert!(
        publishing_job(
            root,
            "npm test\n        if: github.event_name == 'pull_request'",
            "npm run ship\n        if: github.event_name == 'push'"
        )
        .is_empty()
    );
}
