use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

const CONFIG: &str = r#"version: 1
release:
  packages:
    app:
      version:
        file: app/package.json
      sync:
        - file: package.json
        - file: Cargo.toml
          pattern: '^version = "([^"]+)"$'
        - file: README.md
          pattern: 'app@v{version}'
          every: true
      changelog: CHANGELOG.md
      tag: v{version}
      title: App {version}
    site:
      version:
        file: site/package.json
      changelog: site/CHANGELOG.md
"#;
const ROOT_MANIFEST: &str = "{\n    \"version\": \"1.0.0\",\n    \"name\": \"root\"\n}\n";
const CARGO_MANIFEST: &str = "[package]\nversion = \"1.0.0\"\nrust-version = \"1.85\"\n";
const CHANGELOG: &str =
    "# Changelog\n\n## Unreleased\n\n- No changes yet.\n\n## 1.0.0 - 2026-12-16\n\n- First\n";

fn command(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quality"));
    command
        .env("QUALITY_AGENT", "0")
        .env_remove("GITHUB_REPOSITORY")
        .arg("--root")
        .arg(root)
        .arg("release")
        .args(args);
    command
}

fn release(root: &Path, args: &[&str]) -> Output {
    command(root, args).output().unwrap()
}

fn succeeds(root: &Path, args: &[&str]) -> String {
    let output = release(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn fails(root: &Path, args: &[&str], code: i32) -> String {
    let output = release(root, args);
    assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
    String::from_utf8(output.stderr).unwrap()
}

fn write(root: &Path, path: &str, contents: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn read(root: &Path, path: &str) -> String {
    fs::read_to_string(root.join(path)).unwrap()
}

fn change(root: &Path, name: &str, packages: &str, summary: &str) {
    write(
        root,
        &format!(".changeset/{name}.md"),
        &format!("---\n{packages}\n---\n\n{summary}\n"),
    );
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=Release test",
            "-c",
            "user.email=release@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn commit_all(root: &Path, message: &str) -> String {
    git(root, &["add", "--all"]);
    git(root, &["commit", "--quiet", "--message", message]);
    git(root, &["rev-parse", "HEAD"])
}

fn fixture() -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    for (path, contents) in [
        ("quality.yml", CONFIG),
        ("app/package.json", "{\"version\":\"1.0.0\"}\n"),
        ("package.json", ROOT_MANIFEST),
        ("Cargo.toml", CARGO_MANIFEST),
        ("README.md", "Use app@v1.0.0 or app@v1.0.0.\n"),
        ("CHANGELOG.md", CHANGELOG),
        ("site/package.json", "{\"version\":\"0.1.0\"}\n"),
        (".changeset/README.md", "# Changes\n"),
    ] {
        write(directory.path(), path, contents);
    }
    directory
}

fn report(output: &str) -> Value {
    serde_json::from_str(output).unwrap_or_else(|error| panic!("{error}: {output}"))
}

fn rules(report: &Value) -> Vec<&str> {
    report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|finding| finding["rule"].as_str().unwrap())
        .collect()
}

#[test]
fn add_status_and_version_prepare_a_release_that_check_accepts() {
    let directory = fixture();
    let root = directory.path();
    assert_eq!(
        succeeds(
            root,
            &[
                "add",
                "minor",
                "-p",
                "app",
                "-m",
                "Add `--watch` to the runner."
            ]
        ),
        "Created .changeset/add-watch-to-the-runner.md for app\n"
    );
    change(
        root,
        "fix",
        "app: patch\nsite: patch",
        "Fix it.\n\nDetails.",
    );

    let status = report(&succeeds(root, &["status", "--format", "json"]));
    assert_eq!(status["releases"][0]["name"], "app");
    assert_eq!(status["releases"][0]["next"], "1.1.0");
    assert_eq!(status["releases"][0]["tag"], "v1.1.0");
    assert_eq!(status["releases"][1]["next"], "0.1.1");
    assert_eq!(status["releases"][1]["tag"], Value::Null);

    let before = read(root, "app/package.json");
    assert!(succeeds(root, &["version", "--dry-run"]).contains("Would update CHANGELOG.md"));
    assert_eq!(read(root, "app/package.json"), before);

    succeeds(root, &["version"]);
    assert_eq!(read(root, "app/package.json"), "{\"version\":\"1.1.0\"}\n");
    assert_eq!(
        read(root, "package.json"),
        ROOT_MANIFEST.replace("1.0.0", "1.1.0")
    );
    assert_eq!(
        read(root, "Cargo.toml"),
        CARGO_MANIFEST.replace("1.0.0", "1.1.0")
    );
    assert_eq!(
        read(root, "CHANGELOG.md"),
        CHANGELOG.replace(
            "## 1.0.0",
            "## 1.1.0\n\n### Minor Changes\n\n- Add `--watch` to the runner.\n\n### Patch Changes\n\n- Fix it.\n\n  Details.\n\n## 1.0.0"
        )
    );
    assert_eq!(
        read(root, "site/CHANGELOG.md"),
        "# site\n\n## 0.1.1\n\n### Patch Changes\n\n- Fix it.\n\n  Details.\n"
    );
    assert!(!root.join(".changeset/fix.md").exists());
    assert!(root.join(".changeset/README.md").exists());

    let checked = report(&succeeds(
        root,
        &["check", "--tag", "v1.1.0", "--format", "json"],
    ));
    assert_eq!(checked["schema_version"], 2);
    assert_eq!(checked["ok"], true);
    assert_eq!(checked["passed"], true);
    assert_eq!(checked["packages"][0]["tag"], "v1.1.0");
    assert!(succeeds(root, &["notes", "-p", "app"]).starts_with("### Minor Changes\n"));
    assert!(succeeds(root, &["status"]).contains("Nothing to release."));
}

#[test]
fn check_reports_every_problem_and_sync_repairs_versions() {
    let directory = fixture();
    let root = directory.path();
    write(root, "app/package.json", "{\"version\":\"1.2.0\"}\n");
    change(root, "late", "app: patch", "Late.");
    let output = release(root, &["check", "--tag", "v9.0.0", "--format", "json"]);
    assert_eq!(output.status.code(), Some(1));
    let checked = report(&String::from_utf8(output.stdout).unwrap());
    assert_eq!(
        rules(&checked),
        [
            "version-mismatch",
            "version-mismatch",
            "version-mismatch",
            "missing-notes",
            "tag-mismatch",
            "pending-change"
        ]
    );

    assert_eq!(release(root, &["sync", "--check"]).status.code(), Some(1));
    assert_eq!(read(root, "package.json"), ROOT_MANIFEST);
    succeeds(root, &["sync"]);
    succeeds(root, &["sync", "--check"]);
    assert_eq!(read(root, "README.md"), "Use app@v1.2.0 or app@v1.2.0.\n");
}

#[test]
fn an_invalid_entry_changes_nothing() {
    let directory = fixture();
    let root = directory.path();
    write(root, "README.md", "No reference\n");
    change(root, "fix", "app: patch", "Fix it.");
    assert!(fails(root, &["version"], 2).contains("README.md"));
    assert_eq!(read(root, "app/package.json"), "{\"version\":\"1.0.0\"}\n");
    assert_eq!(read(root, "CHANGELOG.md"), CHANGELOG);
    assert!(root.join(".changeset/fix.md").exists());

    change(root, "fix", "other: patch", "Fix it.");
    assert!(fails(root, &["status"], 2).contains("`other`"));
}

#[test]
fn prereleases_keep_changes_for_the_stable_version() {
    let directory = fixture();
    let root = directory.path();
    change(root, "next", "app: major", "Replace it.");
    for expected in ["2.0.0-rc.0", "2.0.0-rc.1"] {
        succeeds(root, &["version", "--prerelease", "rc"]);
        assert!(read(root, "app/package.json").contains(expected));
        // The pending file belongs to the stable version, not to this one.
        succeeds(root, &["check"]);
    }
    succeeds(root, &["version"]);
    assert!(read(root, "app/package.json").contains("\"2.0.0\""));
    assert!(!root.join(".changeset/next.md").exists());
    succeeds(root, &["check"]);
    assert!(fails(root, &["version", "--prerelease", "a.b"], 2).contains("prerelease name"));
}

#[test]
fn versions_follow_dependencies_and_groups() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(
        root,
        "quality.yml",
        "version: 1\nrelease:\n  packages:\n    '@x/a': { version: { file: a/package.json }, changelog: a/CHANGELOG.md }\n    b: { version: { file: b/package.json }, changelog: b/CHANGELOG.md }\n    c: { version: { file: c/package.json } }\n    d: { version: { file: d/package.json } }\n    e: { version: { file: e/package.json } }\n    f: { version: { file: f/package.json } }\n  fixed: [[d, e]]\n",
    );
    for (name, contents) in [
        ("a", r#"{"name":"@x/a","version":"1.0.0"}"#),
        (
            "b",
            r#"{"name":"b","version":"2.0.0","dependencies":{"@x/a":"^1.0.0"}}"#,
        ),
        (
            "c",
            r#"{"name":"c","version":"3.0.0","dependencies":{"b":"workspace:*"}}"#,
        ),
        ("d", r#"{"name":"d","version":"1.0.0"}"#),
        ("e", r#"{"name":"e","version":"1.4.0"}"#),
        (
            "f",
            r#"{"name":"f","version":"1.0.0","devDependencies":{"@x/a":"^1.0.0"}}"#,
        ),
    ] {
        write(root, &format!("{name}/package.json"), contents);
    }
    let next = |root: &Path| -> Vec<(String, String)> {
        report(&succeeds(root, &["status", "--format", "json"]))["releases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|release| {
                (
                    release["name"].as_str().unwrap().to_owned(),
                    release["next"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    };
    let pairs = |expected: &[(&str, &str)]| -> Vec<(String, String)> {
        expected
            .iter()
            .map(|(name, version)| ((*name).to_owned(), (*version).to_owned()))
            .collect()
    };

    // A minor version stays inside `^1.0.0`, so dependents do not move.
    change(root, "a", "'@x/a': minor", "Add.");
    assert_eq!(next(root), pairs(&[("@x/a", "1.1.0")]));
    change(root, "a", "'@x/a': major\nd: minor", "Replace.");
    assert_eq!(
        next(root),
        pairs(&[
            ("@x/a", "2.0.0"),
            ("b", "2.0.1"),
            ("c", "3.0.1"),
            ("d", "1.5.0"),
            ("e", "1.5.0"),
        ])
    );
    succeeds(root, &["version"]);
    assert!(read(root, "b/package.json").contains(r#""@x/a":"^2.0.0""#));
    assert!(read(root, "c/package.json").contains(r#""b":"workspace:*""#));
    // A development range follows without releasing its package.
    assert_eq!(
        read(root, "f/package.json"),
        r#"{"name":"f","version":"1.0.0","devDependencies":{"@x/a":"^2.0.0"}}"#
    );
    assert!(read(root, "b/CHANGELOG.md").contains("- Updated dependency: @x/a@2.0.0"));
}

/// Releases `lib` with one change and returns `app`'s manifest after each command.
fn app_after(lib: &str, app: &str, level: &str, commands: &[&[&str]]) -> Vec<String> {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(
        root,
        "quality.yml",
        "version: 1\nrelease:\n  packages:\n    lib: { version: { file: lib/package.json } }\n    app: { version: { file: app/package.json } }\n",
    );
    write(root, "lib/package.json", lib);
    write(root, "app/package.json", app);
    change(root, "lib", &format!("lib: {level}"), "Change.");
    commands
        .iter()
        .map(|command| {
            succeeds(root, command);
            read(root, "app/package.json")
        })
        .collect()
}

#[test]
fn dependents_become_stable_with_the_package_they_follow() {
    assert_eq!(
        app_after(
            r#"{"name":"lib","version":"1.0.0"}"#,
            r#"{"name":"app","version":"1.0.0","dependencies":{"lib":"^1.0.0"}}"#,
            "major",
            &[&["version", "--prerelease", "rc"], &["version"]],
        ),
        [
            r#"{"name":"app","version":"1.0.1-rc.0","dependencies":{"lib":"^2.0.0-rc.0"}}"#,
            r#"{"name":"app","version":"1.0.1","dependencies":{"lib":"^2.0.0"}}"#,
        ]
    );
}

#[test]
fn rewritten_ranges_keep_their_protocol_and_their_target() {
    assert_eq!(
        app_after(
            r#"{"name":"lib","version":"1.0.0"}"#,
            r#"{"name":"app","version":"1.0.0","dependencies":{"lib":"workspace:^1.0.0"}}"#,
            "major",
            &[&["version"]],
        ),
        [r#"{"name":"app","version":"1.0.1","dependencies":{"lib":"workspace:^2.0.0"}}"#]
    );
    // This range already points at an older published version.
    let pinned = r#"{"name":"app","version":"1.0.0","dependencies":{"lib":"^1.0.0"}}"#;
    assert_eq!(
        app_after(
            r#"{"name":"lib","version":"2.0.0"}"#,
            pinned,
            "patch",
            &[&["version"]],
        ),
        [pinned]
    );
}

#[test]
fn rejects_unclear_configuration() {
    let directory = fixture();
    let root = directory.path();
    let package = "{ version: { file: app/package.json }";
    for release in [
        "{ packages: {} }".to_owned(),
        format!("{{ packages: {{ a: {package}, tag: 'v{{version}}' }} }} }}"),
        format!("{{ packages: {{ a: {package}, changelog: C.md, tag: release }} }} }}"),
        format!("{{ packages: {{ a: {package}, changelog: C.md, tag: 'v {{version}}' }} }} }}"),
        format!("{{ packages: {{ a: {package}, major_tag: true }} }} }}"),
        format!("{{ packages: {{ a: {package}, changelog: ../C.md }} }} }}"),
        format!("{{ packages: {{ a: {package} }} }}, fixed: [[a, b]] }}"),
        format!("{{ packages: {{ a: {package} }} }}, fixed: [[a]], linked: [[a]] }}"),
        format!("{{ packages: {{ a: {package} }} }}, repository: name }}"),
        "{ packages: { a: { version: { file: ../a.json } } } }".to_owned(),
        "{ packages: { a: { version: { file: a.json, every: true } } } }".to_owned(),
    ] {
        write(
            root,
            "quality.yml",
            &format!("version: 1\nrelease: {release}\n"),
        );
        assert_eq!(release_code(root), Some(2), "{release}");
    }
    write(root, "quality.yml", "version: 1\n");
    assert!(fails(root, &["check"], 2).contains("release init"));
}

fn release_code(root: &Path) -> Option<i32> {
    release(root, &["check"]).status.code()
}

#[test]
fn status_since_requires_a_change_file_for_changed_packages() {
    let directory = fixture();
    let root = directory.path();
    git(root, &["init", "--quiet", "--initial-branch", "main"]);
    commit_all(root, "Start");
    succeeds(root, &["status", "--since", "main"]);
    write(root, "site/page.md", "New\n");
    let output = release(root, &["status", "--since", "main"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8(output.stderr).unwrap().contains("site"));
    succeeds(root, &["add", "--empty"]);
    succeeds(root, &["status", "--since", "main"]);
    commit_all(root, "Site");

    // Removing a change file does not describe anything.
    change(root, "old", "site: patch", "Old.");
    commit_all(root, "Old");
    fs::remove_file(root.join(".changeset/old.md")).unwrap();
    write(root, "site/page.md", "Newer\n");
    fails(root, &["status", "--since", "HEAD"], 1);
    git(root, &["checkout", "--quiet", "--", "."]);

    // A package can own several paths, and the most specific one wins.
    write(root, "action/main.ts", "export {};\n");
    succeeds(root, &["status", "--since", "HEAD"]);
    write(
        root,
        "quality.yml",
        &CONFIG.replace(
            "      title: App",
            "      paths: [., action]\n      title: App",
        ),
    );
    let missing = fails(root, &["status", "--since", "HEAD"], 1);
    assert!(missing.contains("in: app."), "{missing}");

    // A leading `./` names the same directory.
    let config = CONFIG.replace("release:\n", "release:\n  changes: ./.changeset\n");
    write(root, "quality.yml", &config);
    commit_all(root, "Dotted");
    write(root, "site/page.md", "Newest\n");
    fails(root, &["status", "--since", "HEAD"], 1);
    change(root, "page", "site: patch", "Newest page.");
    succeeds(root, &["status", "--since", "HEAD"]);
}

#[test]
fn init_reads_a_cargo_version() {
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
    succeeds(root, &["init"]);
    let config = read(root, "quality.yml");
    assert!(config.contains("\n    tool:\n"), "{config}");
    assert!(config.contains("command: cargo"), "{config}");
    succeeds(root, &["add", "minor", "--message", "Add."]);
    assert!(succeeds(root, &["status"]).contains("tool 0.2.0 -> 0.3.0"));
}

#[test]
fn changelog_entries_link_to_their_pull_request() {
    let directory = fixture();
    let root = directory.path();
    write(
        root,
        "quality.yml",
        &CONFIG.replace("release:\n", "release:\n  repository: owner/app\n"),
    );
    git(root, &["init", "--quiet", "--initial-branch", "main"]);
    change(root, "one", "app: patch", "Fix one.");
    commit_all(root, "fix: one (#12)");
    change(root, "two", "app: patch", "Fix two.");
    let commit = commit_all(root, "fix: two");
    succeeds(root, &["version"]);
    let changelog = read(root, "CHANGELOG.md");
    assert!(changelog.contains("- Fix one. ([#12](https://github.com/owner/app/pull/12))"));
    assert!(changelog.contains(&format!(
        "- Fix two. ([{}](https://github.com/owner/app/commit/{commit}))",
        &commit[..7]
    )));

    // A shallow clone cannot tell which commit added a file.
    let clone = tempfile::tempdir().unwrap();
    change(root, "three", "app: patch", "Fix three.");
    commit_all(root, "fix: three (#13)");
    write(root, "other.txt", "Other\n");
    commit_all(root, "fix: other (#14)");
    git(
        clone.path(),
        &[
            "clone",
            "--quiet",
            "--depth",
            "1",
            &format!(
                "file:///{}",
                root.to_str()
                    .unwrap()
                    .replace('\\', "/")
                    .trim_start_matches('/')
            ),
            "copy",
        ],
    );
    let copy = clone.path().join("copy");
    succeeds(&copy, &["version"]);
    assert!(read(&copy, "CHANGELOG.md").contains("- Fix three.\n"));
}

#[test]
fn a_link_closes_the_first_paragraph_and_skips_local_commits() {
    let directory = fixture();
    let root = directory.path();
    write(
        root,
        "quality.yml",
        &CONFIG.replace("release:\n", "release:\n  repository: owner/app\n"),
    );
    git(root, &["init", "--quiet", "--initial-branch", "main"]);
    change(
        root,
        "wrapped",
        "app: patch",
        "A summary wrapped\nover two lines.\n\nMore detail.",
    );
    commit_all(root, "fix: wrapped (#21)");
    // A remote branch that has the first commit, but not the next one.
    git(root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    change(root, "local", "app: patch", "Fix local.");
    commit_all(root, "fix: local");
    succeeds(root, &["version"]);
    let changelog = read(root, "CHANGELOG.md");
    assert!(
        changelog.contains(
            "- A summary wrapped\n  over two lines. ([#21](https://github.com/owner/app/pull/21))\n\n  More detail."
        ),
        "{changelog}"
    );
    assert!(changelog.contains("- Fix local.\n"), "{changelog}");
}

#[test]
fn init_converts_changesets_and_detects_tags() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    for (path, contents) in [
        ("quality.yml", "# Keep this comment\nversion: 1\n"),
        (
            "package.json",
            "{\"name\":\"root\",\"version\":\"0.0.0\",\"workspaces\":[\"packages/*\"],\"scripts\":{\"build\":\"tsc\"}}",
        ),
        (
            "packages/a/package.json",
            "{\"name\":\"@x/a\",\"version\":\"1.2.0\"}",
        ),
        (
            "packages/b/package.json",
            "{\"name\":\"@x/b\",\"version\":\"1.2.0\",\"private\":true}",
        ),
        (
            "packages/ignored/package.json",
            "{\"name\":\"@x/ignored\",\"version\":\"1.0.0\",\"private\":true}",
        ),
        (
            ".changeset/config.json",
            r#"{"changelog":["@changesets/changelog-github",{"repo":"x/repo"}],"fixed":[["@x/*"]],"ignore":["@x/ignored"],"privatePackages":{"version":true,"tag":false}}"#,
        ),
    ] {
        write(root, path, contents);
    }
    git(root, &["init", "--quiet", "--initial-branch", "main"]);
    commit_all(root, "Start");
    git(root, &["tag", "@x/a@1.2.0"]);
    assert!(succeeds(root, &["init", "--dry-run"]).starts_with("release:\n"));
    succeeds(root, &["init"]);
    let config = read(root, "quality.yml");
    assert!(config.starts_with("# Keep this comment\nversion: 1\nrelease:\n"));
    assert!(config.contains("repository: x/repo"));
    // The workspace finds the packages, so only what differs from its defaults is written.
    assert!(config.ends_with(
        "  workspace:\n    ignore:\n    - '@x/ignored'\n    private: true\n  fixed:\n  - - '@x/a'\n    - '@x/b'\n"
    ));
    change(root, "a", "'@x/a': minor", "Add.");
    let status = report(&succeeds(root, &["status", "--format", "json"]));
    assert_eq!(status["releases"][1]["name"], "@x/b");
    assert_eq!(status["releases"][1]["next"], "1.3.0");
    assert!(fails(root, &["init"], 2).contains("already has"));

    succeeds(root, &["workflow"]);
    let workflow = read(root, ".github/workflows/release.yml");
    assert!(!workflow.contains("__QUALITY"));
    assert!(workflow.contains("id-token: write"));
    assert!(workflow.contains(concat!("santi020k/quality v", env!("CARGO_PKG_VERSION"))));
    // Installing and building the project runs its dependencies' scripts, so no step before the
    // release steps can push: the checkout keeps no token, and only those two steps get GH_TOKEN.
    let release = &workflow[workflow.find("  release:\n").expect("release job")..];
    let setup = &release[..release
        .find("- name: Maintain the release pull request")
        .expect("pr step")];
    assert!(setup.contains("persist-credentials: false"));
    // `id-token: write` is a permission, not a token; the checkout takes none.
    assert!(!setup.contains("GH_TOKEN") && !setup.contains(" token:"));
    assert_eq!(
        release
            .matches("GH_TOKEN: ${{ secrets.RELEASE_TOKEN || github.token }}")
            .count(),
        2
    );
    assert!(release.contains("gh auth setup-git\n          quality release pr\n"));
    assert!(fails(root, &["workflow"], 2).contains("--force"));

    // The pin decides the release, and a release job installs no analyzers.
    // An earlier prerelease of the running major is accepted and differs from the default above.
    let pinned = concat!(
        env!("CARGO_PKG_VERSION_MAJOR"),
        ".",
        env!("CARGO_PKG_VERSION_MINOR"),
        ".",
        env!("CARGO_PKG_VERSION_PATCH"),
        "-rc.1"
    );
    assert_ne!(pinned, env!("CARGO_PKG_VERSION"));
    write(root, ".quality-version", &format!("{pinned}\n"));
    write(root, ".github/workflows/ci.yml", "on: push\n");
    succeeds(root, &["workflow", "--force"]);
    let workflow = read(root, ".github/workflows/release.yml");
    assert!(
        workflow.contains(&format!("santi020k/quality v{pinned}\n")),
        "{workflow}"
    );
    assert!(
        !workflow.contains(concat!(
            "santi020k/quality v",
            env!("CARGO_PKG_VERSION"),
            "\n"
        )),
        "{workflow}"
    );
    assert!(!workflow.contains("actionlint"), "{workflow}");
}

/// Two public packages that release together, like `@santi020k/pawl` and its policy.
const WORKSPACE: &str =
    "version: 1\nrelease:\n  workspace:\n    tag: v{version}\n  fixed: [['@x/*']]\n";

fn workspace() -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    for (path, contents) in [
        ("quality.yml", WORKSPACE),
        ("package.json", r#"{"name":"root","version":"0.0.0"}"#),
        (
            "pnpm-workspace.yaml",
            "packages: ['packages/*', 'apps/*']\n",
        ),
        (
            "packages/a-policy/package.json",
            r#"{"name":"@x/a-policy","version":"1.0.0","peerDependencies":{"@x/core":"^1.0.0"}}"#,
        ),
        (
            "packages/core/package.json",
            r#"{"name":"@x/core","version":"1.0.0"}"#,
        ),
        (
            "apps/docs/package.json",
            r#"{"name":"docs","version":"1.0.0","private":true,"dependencies":{"@x/core":"workspace:*"}}"#,
        ),
    ] {
        write(directory.path(), path, contents);
    }
    for name in ["a-policy", "core"] {
        write(
            directory.path(),
            &format!("packages/{name}/CHANGELOG.md"),
            &format!("# @x/{name}\n\n## 1.0.0\n\n- First {name}\n"),
        );
    }
    git(
        directory.path(),
        &["init", "--quiet", "--initial-branch", "main"],
    );
    directory
}

#[test]
fn a_workspace_needs_only_its_exceptions() {
    let directory = workspace();
    let root = directory.path();
    let packages = |root: &Path| -> Vec<(String, Value)> {
        report(&succeeds(root, &["check", "--format", "json"]))["packages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|package| {
                (
                    package["name"].as_str().unwrap().to_owned(),
                    package["tag"].clone(),
                )
            })
            .collect()
    };
    let expected = |pairs: &[(&str, Value)]| -> Vec<(String, Value)> {
        pairs
            .iter()
            .map(|(name, tag)| ((*name).to_owned(), tag.clone()))
            .collect()
    };
    assert_eq!(
        packages(root),
        expected(&[
            ("@x/a-policy", "v1.0.0".into()),
            ("@x/core", "v1.0.0".into())
        ])
    );
    assert!(succeeds(root, &["notes"]).starts_with("## @x/a-policy@1.0.0\n\n- First a-policy\n"));

    // Naming a private package adds it, and its settings replace the defaults.
    write(
        root,
        "quality.yml",
        "version: 1\nrelease:\n  workspace: true\n  packages:\n    docs: { changelog: false }\n    '@x/core': { tag: false, npm: [] }\n",
    );
    assert_eq!(
        packages(root),
        expected(&[
            ("@x/a-policy", "@x/a-policy@1.0.0".into()),
            ("@x/core", Value::Null),
            ("docs", Value::Null),
        ])
    );

    for (release, reason) in [
        ("{ workspace: true, fixed: [['@y/*']] }", "`@y/*`"),
        (
            "{ workspace: true, packages: { other: {} } }",
            "needs a `version`",
        ),
        ("{ workspace: { tag: 'v{version}' } }", "one `fixed` group"),
        ("{ workspace: { tag: true } }", "false to turn it off"),
        ("{ workspace: { tags: x } }", "tags"),
        ("{ workspace: false }", "workspace: true"),
        ("{ workspace: true, checks: [ci] }", "ci.yml"),
    ] {
        write(
            root,
            "quality.yml",
            &format!("version: 1\nrelease: {release}\n"),
        );
        let error = fails(root, &["check"], 2);
        assert!(error.contains(reason), "{release}: {error}");
    }
}

#[test]
fn a_workspace_reads_patterns_like_pnpm() {
    let directory = workspace();
    let root = directory.path();
    write(
        root,
        "quality.yml",
        "version: 1\nrelease: { workspace: true }\n",
    );
    for (patterns, expected) in [
        ("['!packages/core', 'packages/*']", "@x/a-policy"),
        ("['packages/*', '!**/core/**']", "@x/a-policy"),
        ("['packages/{core,other}']", "@x/core"),
        ("['packages/c?r[de]']", "@x/core"),
    ] {
        write(
            root,
            "pnpm-workspace.yaml",
            &format!("packages: {patterns}\n"),
        );
        let output = release(root, &["check", "--format", "json"]);
        let checked = report(&String::from_utf8(output.stdout).unwrap());
        assert_eq!(
            checked["packages"].as_array().unwrap().len(),
            1,
            "{patterns}"
        );
        assert_eq!(checked["packages"][0]["name"], expected, "{patterns}");
    }
}

#[test]
fn npm_workspaces_can_name_an_excluded_package_again() {
    let directory = workspace();
    let root = directory.path();
    std::fs::remove_file(root.join("pnpm-workspace.yaml")).unwrap();
    write(
        root,
        "quality.yml",
        "version: 1\nrelease: { workspace: true }\n",
    );
    for (patterns, expected) in [
        (r#""packages/*","!packages/core","packages/core""#, 2),
        (r#""!packages/core","packages/*""#, 1),
    ] {
        write(
            root,
            "package.json",
            &format!(r#"{{"private":true,"workspaces":[{patterns}]}}"#),
        );
        let output = release(root, &["check", "--format", "json"]);
        let checked = report(&String::from_utf8(output.stdout).unwrap());
        assert_eq!(
            checked["packages"].as_array().unwrap().len(),
            expected,
            "{patterns}"
        );
    }
}

#[test]
fn add_finds_the_changed_packages() {
    let directory = workspace();
    let root = directory.path();
    commit_all(root, "Start");
    assert!(fails(root, &["add", "patch", "-m", "Fix."], 2).contains("--package"));
    assert!(fails(root, &["add"], 2).contains("choose patch, minor, or major"));
    assert!(fails(root, &["add", "patch"], 2).contains("--message"));
    git(root, &["checkout", "--quiet", "-b", "work"]);
    write(root, "packages/core/index.js", "export {}\n");
    assert_eq!(
        succeeds(root, &["add", "patch", "-m", "Fix."]),
        "Created .changeset/fix.md for @x/core\n"
    );
    assert_eq!(
        read(root, ".changeset/fix.md"),
        "---\n\"@x/core\": patch\n---\n\nFix.\n"
    );
}

#[test]
fn previews_what_a_pull_request_releases() {
    let directory = workspace();
    let root = directory.path();
    commit_all(root, "Start");
    git(root, &["checkout", "--quiet", "-b", "work"]);
    write(root, "packages/core/index.js", "export {}\n");
    let preview = ["status", "--since", "main", "--format", "markdown"];
    let output = release(root, &preview);
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("**Missing change file.** This changes `@x/core`."));

    change(root, "add", "'@x/core': minor", "Add.");
    let text = succeeds(root, &preview);
    assert!(text.contains("After this merges"));
    assert!(text.contains("| `@x/core` | 1.0.0 → **1.1.0** | minor | npm, `v1.1.0` |"));
    commit_all(root, "Add");
    git(root, &["checkout", "--quiet", "main"]);
    git(root, &["merge", "--quiet", "work"]);

    // A release pull request removes the change files, and that is not a mistake.
    git(root, &["checkout", "--quiet", "-b", "release/next"]);
    write(
        root,
        "quality.yml",
        &format!("{WORKSPACE}  after_version: []\n"),
    );
    succeeds(root, &["version"]);
    commit_all(root, "Prepare");
    let text = succeeds(root, &preview);
    assert!(text.contains("Merging this pull request publishes:"));
    assert!(text.contains("| `@x/a-policy` | 1.0.0 → **1.1.0** | prepared |"));
    let status = report(&succeeds(
        root,
        &["status", "--since", "main", "--format", "json"],
    ));
    assert_eq!(status["schema_version"], 2);
    assert_eq!(status["ok"], true);
    assert_eq!(status["prepared"][1]["next"], "1.1.0");
    assert_eq!(status["missing"], serde_json::json!([]));
}

/// GitHub and npm as small stateful programs, so a test can interrupt and rerun a release.
#[cfg(unix)]
mod publishing {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    const GH: &str = r#"#!/bin/sh
# State: refs/<tag> holds a commit, objects/<sha> a tag object, releases/<tag>/ a release.
set -eu
echo "$*" >> "$FAKE/calls"
# Like gh, color the output on a pipe when a variable forces a terminal.
if [ -n "${GH_FORCE_TTY:-}" ] || [ "${CLICOLOR_FORCE:-0}" != 0 ]; then printf '\033[1;37m'; fi
reply() { printf 'HTTP/2.0 %s X\r\nA: b\r\n\r\n%s' "$1" "$2"; [ "$1" = 200 ] || { echo "gh: HTTP $1" >&2; exit 1; }; exit 0; }
release_json() {
  assets=; for file in "$FAKE/releases/$1/assets"/*; do [ -e "$file" ] && assets="$assets{\"name\":\"${file##*/}\"},"; done
  printf '{"tag_name":"%s","draft":%s,"assets":[%s]}' "$1" "$(cat "$FAKE/releases/$1/draft")" "${assets%,}"
}
if [ "$1 $2" = "api --include" ]; then
  path=${5#repos/owner/app/}
  if [ -e "$FAKE/fail" ] && case "$path" in *"$(cat "$FAKE/fail")"*) true;; *) false;; esac; then reply 503 '{}'; fi
  case "$path" in
    git/ref/tags/*) tag=${path#git/ref/tags/}; [ -e "$FAKE/refs/$tag" ] || reply 404 '{}'
      sha=$(cat "$FAKE/refs/$tag"); type=commit; [ -e "$FAKE/objects/$sha" ] && type=tag
      reply 200 "{\"object\":{\"sha\":\"$sha\",\"type\":\"$type\"}}" ;;
    git/tags/*) reply 200 "{\"object\":{\"sha\":\"$(cat "$FAKE/objects/${path#git/tags/}")\",\"type\":\"commit\"}}" ;;
    git/commits/*) [ -e "$FAKE/missing-commit" ] && reply 404 '{}'; reply 200 '{}' ;;
    contents/*) file=${path#contents/}; ref=${file#*ref=}; file=${file%%\?*}
      text=$(git show "$ref:$file" 2>/dev/null) || reply 404 '{}'
      reply 200 "$text" ;;
    releases/tags/*) tag=${path#releases/tags/}
      if [ -d "$FAKE/releases/$tag" ] && [ "$(cat "$FAKE/releases/$tag/draft")" = false ]; then reply 200 "$(release_json "$tag")"; fi
      reply 404 '{}' ;;
    releases/latest) [ -e "$FAKE/latest" ] || reply 404 '{}'; reply 200 "{\"tag_name\":\"$(cat "$FAKE/latest")\"}" ;;
    releases\?*) all=; for item in "$FAKE/releases"/*; do [ -d "$item" ] && all="$all$(release_json "${item##*/}"),"; done
      reply 200 "[${all%,}]" ;;
  esac
  reply 500 '{}'
fi
field() { printf '%s' "$body" | sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p"; }
if [ "$1 $2" = "api --method" ]; then
  body=$(cat); path=${6#repos/owner/app/}
  case "$3 $path" in
    "POST git/tags") sha=$(printf '%040d' "$(ls "$FAKE/objects" | wc -l)"); field object > "$FAKE/objects/$sha"; echo "{\"sha\":\"$sha\"}" ;;
    "POST git/refs") ref=$(field ref); field sha > "$FAKE/refs/${ref#refs/tags/}"; echo '{}' ;;
    "PATCH git/refs/tags/"*) field sha > "$FAKE/refs/${path#git/refs/tags/}"; echo '{}' ;;
    *) exit 1 ;;
  esac
  exit 0
fi
case "$1 $2" in
  "release create") mkdir -p "$FAKE/releases/$3/assets"; echo true > "$FAKE/releases/$3/draft"
    while [ $# -gt 1 ]; do [ "$1" = --notes-file ] && cp "$2" "$FAKE/notes"; shift; done ;;
  "release upload") [ -e "$FAKE/fail-upload" ] && exit 1; tag=$3; shift 6; cp "$@" "$FAKE/releases/$tag/assets/" ;;
  "release edit") case "$*" in *--draft=false*) echo false > "$FAKE/releases/$3/draft" ;; *--latest) echo "$3" > "$FAKE/latest" ;; esac ;;
  "pr list") cat "$FAKE/prs" ;;
  "pr create"|"pr edit") echo "https://github.com/owner/app/pull/7"
    while [ $# -gt 1 ]; do [ "$1" = --body-file ] && cp "$2" "$FAKE/body"; shift; done ;;
  "workflow run") [ ! -e "$FAKE/no-dispatch" ] ;;
  *) exit 1 ;;
esac
"#;
    const NPM: &str = r#"#!/bin/sh
set -eu
echo "npm $*" >> "$FAKE/calls"
case "$1" in
  view) [ -e "$FAKE/npm-down" ] && { echo "ETIMEDOUT" >&2; exit 1; }
    if [ "$3" = dist-tags.latest ]; then [ -e "$FAKE/npm-latest" ] && { echo "\"$(cat "$FAKE/npm-latest")\""; exit 0; }; fi
    [ -e "$FAKE/npm/$2" ] && { echo "\"${2##*@}\""; exit 0; }; echo "npm error code E404" >&2; exit 1 ;;
  publish) [ -e "$FAKE/npm-slow" ] && exit 0
    package="$(sed -n 's/.*"name":"\([^"]*\)".*/\1/p' package.json)@$(sed -n 's/.*"version":"\([^"]*\)".*/\1/p' package.json)"
    mkdir -p "$(dirname "$FAKE/npm/$package")"; touch "$FAKE/npm/$package"; echo "published $package" >> "$FAKE/calls" ;;
esac
"#;

    struct Remote {
        _directory: tempfile::TempDir,
        repository: tempfile::TempDir,
        fake: std::path::PathBuf,
    }

    impl Remote {
        fn new(config: &str) -> Self {
            let repository = fixture();
            write(repository.path(), "quality.yml", config);
            git(
                repository.path(),
                &["init", "--quiet", "--initial-branch", "main"],
            );
            Self::with(repository)
        }

        fn with(repository: tempfile::TempDir) -> Self {
            let directory = tempfile::tempdir().unwrap();
            let fake = directory.path().join("state");
            for path in ["refs", "objects", "releases", "npm"] {
                fs::create_dir_all(fake.join(path)).unwrap();
            }
            fs::write(fake.join("prs"), "[]").unwrap();
            fs::write(fake.join("calls"), "").unwrap();
            for (name, script) in [("gh", GH), ("npm", NPM)] {
                let path = directory.path().join(name);
                fs::write(&path, script).unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
            commit_all(repository.path(), "Start");
            Self {
                _directory: directory,
                repository,
                fake,
            }
        }

        fn root(&self) -> &Path {
            self.repository.path()
        }

        fn run(&self, args: &[&str]) -> Output {
            self.prepare(args).output().unwrap()
        }

        fn prepare(&self, args: &[&str]) -> Command {
            let path = format!(
                "{}:{}",
                self._directory.path().display(),
                std::env::var("PATH").unwrap()
            );
            let mut command = command(self.root(), args);
            command
                .env("PATH", path)
                .env("FAKE", &self.fake)
                .env("GITHUB_REPOSITORY", "owner/app")
                .env("QUALITY_NPM_WAIT_SECONDS", "0")
                .env_remove("ACTIONS_ID_TOKEN_REQUEST_URL")
                .env_remove("NODE_AUTH_TOKEN")
                .env_remove("NPM_TOKEN")
                .env("NPM_CONFIG_USERCONFIG", self.fake.join("npmrc"));
            command
        }

        fn ok(&self, args: &[&str]) -> String {
            let output = self.run(args);
            assert!(output.status.success(), "{args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap()
        }

        fn refused(&self, args: &[&str]) -> String {
            let output = self.run(args);
            assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
            String::from_utf8(output.stderr).unwrap()
        }

        fn state(&self, path: &str) -> Option<String> {
            fs::read_to_string(self.fake.join(path))
                .ok()
                .map(|text| text.trim().to_owned())
        }

        fn set(&self, path: &str, text: &str) {
            let path = self.fake.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        /// Mutating calls since the last look.
        fn writes(&self) -> Vec<String> {
            let calls = self.state("calls").unwrap();
            self.set("calls", "");
            calls
                .lines()
                .filter(|call| {
                    !call.starts_with("api --include")
                        && !call.starts_with("pr list")
                        && !call.starts_with("npm view")
                })
                .map(str::to_owned)
                .collect()
        }
    }

    fn with_major_tag() -> String {
        CONFIG.replace("      title:", "      major_tag: true\n      title:")
    }

    #[test]
    fn publishes_once_and_leaves_later_commits_alone() {
        let remote = Remote::new(&with_major_tag());
        let root = remote.root();
        let commit = git(root, &["rev-parse", "HEAD"]);
        let planned = report(&remote.ok(&["publish", "--dry-run", "--format", "json"]));
        assert_eq!(planned["schema_version"], 2);
        assert_eq!(planned["ok"], true);
        assert_eq!(planned["published"], true);
        assert_eq!(planned["packages"][0]["state"], "absent");
        assert!(remote.writes().is_empty());

        write(root, "dist/app.tar.gz", "binary");
        let published = report(&remote.ok(&["publish", "--assets", "dist", "--format", "json"]));
        assert_eq!(published["packages"][0]["tag"], "v1.0.0");
        let object = remote.state("refs/v1.0.0").unwrap();
        assert_eq!(remote.state(&format!("objects/{object}")).unwrap(), commit);
        assert_eq!(remote.state("releases/v1.0.0/draft").unwrap(), "false");
        assert!(remote.state("releases/v1.0.0/assets/app.tar.gz").is_some());
        assert_eq!(remote.state("notes").unwrap(), "- First");
        assert_eq!(remote.state("refs/v1").unwrap(), commit);
        assert_eq!(remote.state("latest").unwrap(), "v1.0.0");
        assert!(
            remote
                .writes()
                .iter()
                .any(|call| call.contains("--title App 1.0.0"))
        );

        // A rerun changes nothing, and neither does a later commit with this version.
        remote.ok(&["publish", "--assets", "dist"]);
        assert!(remote.writes().is_empty());
        write(root, "dist/extra.tar.gz", "binary");
        assert!(
            remote
                .refused(&["publish", "--assets", "dist"])
                .contains("already published without extra.tar.gz")
        );
        change(root, "next", "app: patch", "Next.");
        commit_all(root, "Later");
        assert!(remote.ok(&["publish"]).contains("already released"));
        assert!(remote.writes().is_empty());
    }

    #[test]
    fn an_interrupted_release_resumes_from_its_draft() {
        let remote = Remote::new(CONFIG);
        write(remote.root(), "dist/app.tar.gz", "binary");
        remote.set("fail-upload", "");
        remote.refused(&["publish", "--assets", "dist"]);
        assert_eq!(remote.state("releases/v1.0.0/draft").unwrap(), "true");
        assert_eq!(remote.state("latest"), None);
        let commit = git(remote.root(), &["rev-parse", "HEAD"]);
        change(remote.root(), "next", "app: patch", "Next.");
        commit_all(remote.root(), "Later");
        let later = remote.run(&["publish"]);
        assert!(String::from_utf8_lossy(&later.stderr).contains("still a draft"));
        git(remote.root(), &["checkout", "--quiet", commit.trim()]);
        write(remote.root(), "dist/app.tar.gz", "binary");
        fs::remove_file(remote.fake.join("fail-upload")).unwrap();
        remote.writes();
        remote.ok(&["publish", "--assets", "dist"]);
        assert_eq!(remote.state("releases/v1.0.0/draft").unwrap(), "false");
        assert!(
            !remote
                .writes()
                .iter()
                .any(|call| call.contains("git/tags") || call.contains("release create"))
        );
    }

    #[test]
    fn refuses_unknown_or_conflicting_states_without_writing() {
        let remote = Remote::new(CONFIG);
        let root = remote.root();
        remote.set("fail", "git/ref/tags");
        assert!(remote.refused(&["publish"]).contains("could not read"));
        remote.set("fail", "releases");
        remote.refused(&["publish"]);
        fs::remove_file(remote.fake.join("fail")).unwrap();

        // The version tag is on a commit that declares another version.
        let first = git(root, &["rev-parse", "HEAD"]);
        change(root, "next", "app: patch", "Next.");
        succeeds(root, &["version"]);
        assert!(remote.refused(&["publish"]).contains("local changes"));
        commit_all(root, "Prepare");
        remote.set("refs/v1.0.1", &first);
        assert!(
            remote
                .refused(&["publish"])
                .contains("declares version 1.0.0")
        );
        fs::remove_file(remote.fake.join("refs/v1.0.1")).unwrap();

        // A release without a tag cannot be traced to a commit.
        remote.set("releases/v1.0.1/draft", "false");
        assert!(remote.refused(&["publish"]).contains("without its tag"));
        fs::remove_dir_all(remote.fake.join("releases/v1.0.1")).unwrap();

        remote.set("missing-commit", "");
        assert!(remote.refused(&["publish"]).contains("not on GitHub"));
        fs::remove_file(remote.fake.join("missing-commit")).unwrap();
        write(root, "README.md", "Use app@v1.0.0.\n");
        commit_all(root, "Drift");
        assert!(remote.refused(&["publish"]).contains("not ready"));
        assert!(remote.writes().is_empty());

        // A change that lands after the version was prepared waits for the next one.
        succeeds(root, &["sync"]);
        change(root, "late", "app: patch", "Late.");
        commit_all(root, "Late");
        assert_eq!(release_code(root), Some(1));
        remote.ok(&["publish"]);
        assert_eq!(remote.state("releases/v1.0.1/draft").unwrap(), "false");
    }

    #[test]
    fn promotion_never_moves_backwards() {
        let remote = Remote::new(&with_major_tag());
        let root = remote.root();
        remote.ok(&["publish", "--no-promote"]);
        assert_eq!(remote.state("refs/v1"), None);
        assert_eq!(remote.state("latest"), None);
        remote.ok(&["promote"]);
        let first = git(root, &["rev-parse", "HEAD"]);
        assert_eq!(remote.state("refs/v1").unwrap(), first);

        change(root, "next", "app: minor", "Next.");
        succeeds(root, &["version"]);
        let second = commit_all(root, "Prepare");
        assert!(remote.refused(&["promote"]).contains("does not exist"));
        remote.ok(&["publish"]);
        assert_eq!(remote.state("refs/v1").unwrap(), second);
        assert_eq!(remote.state("latest").unwrap(), "v1.1.0");

        // A backport from the first commit keeps the newer pointers.
        git(root, &["checkout", "--quiet", "-B", "backport", &first]);
        change(root, "fix", "app: patch", "Fix.");
        succeeds(root, &["version"]);
        commit_all(root, "Backport");
        remote.ok(&["publish"]);
        assert_eq!(remote.state("releases/v1.0.1/draft").unwrap(), "false");
        assert_eq!(remote.state("refs/v1").unwrap(), second);
        assert_eq!(remote.state("latest").unwrap(), "v1.1.0");
    }

    #[test]
    fn publishes_npm_before_the_tag_and_never_twice() {
        let config = CONFIG
            .replace("      title:", "      npm: [app]\n      title:")
            .replace(
                "release:\n",
                "release:\n  before_publish: [{ command: touch, args: [built] }]\n",
            );
        let remote = Remote::new(&config);
        let root = remote.root();
        write(
            root,
            "app/package.json",
            "{\"name\":\"app\",\"version\":\"1.0.0\"}\n",
        );
        commit_all(root, "Name");
        remote.set("npm-down", "");
        assert!(remote.refused(&["publish"]).contains("could not check"));
        fs::remove_file(remote.fake.join("npm-down")).unwrap();
        remote.writes();
        remote.ok(&["publish"]);
        let writes = remote.writes();
        assert_eq!(writes[0], "npm publish --access public");
        assert_eq!(writes[1], "published app@1.0.0");
        assert!(writes[2].contains("git/tags"));
        assert!(root.join("built").exists());
        fs::remove_file(root.join("built")).unwrap();
        remote.ok(&["publish"]);
        assert!(remote.writes().is_empty());
        assert!(!root.join("built").exists());

        change(root, "next", "app: patch", "Next.");
        succeeds(root, &["version", "--prerelease", "beta"]);
        commit_all(root, "Beta");
        remote.ok(&["publish"]);
        let writes = remote.writes();
        assert_eq!(writes[0], "npm publish --access public --tag beta");
        assert!(writes.iter().any(|call| call.contains("--prerelease ")));
        assert_eq!(remote.state("latest").unwrap(), "v1.0.0");

        // A backport keeps npm's `latest` on the newer version.
        succeeds(root, &["version"]);
        commit_all(root, "Stable");
        remote.set("npm-latest", "1.1.0");
        remote.ok(&["publish"]);
        assert_eq!(
            remote.writes()[0],
            "npm publish --access public --tag release-1.0"
        );
    }

    #[test]
    fn promotion_skips_packages_released_from_an_earlier_commit() {
        let site = "      changelog: site/CHANGELOG.md\n";
        let config = with_major_tag().replace(
            site,
            &format!("{site}      tag: site-v{{version}}\n      major_tag: true\n"),
        );
        let remote = Remote::new(&config);
        let root = remote.root();
        write(root, "site/package.json", "{\"version\":\"1.0.0\"}\n");
        write(root, "site/CHANGELOG.md", "# Site\n\n## 1.0.0\n\n- First\n");
        let first = commit_all(root, "Site");
        remote.ok(&["publish"]);

        change(root, "next", "site: minor", "Next.");
        succeeds(root, &["version"]);
        let second = commit_all(root, "Prepare");
        remote.ok(&["publish", "--no-promote"]);
        // `app` comes first and was released from the earlier commit.
        assert!(
            remote
                .refused(&["promote", "--package", "app"])
                .contains("not on")
        );
        remote.ok(&["promote"]);
        assert_eq!(remote.state("refs/v1").unwrap(), first);
        assert_eq!(remote.state("refs/site-v1").unwrap(), second);

        write(root, "README.md", "Use app@v1.0.0 later.\n");
        commit_all(root, "Later");
        assert!(
            remote
                .refused(&["promote"])
                .contains("nothing was released from")
        );
    }

    #[test]
    fn builds_a_generated_package_before_reading_it() {
        let config = CONFIG
            .replace("      title:", "      npm: [build/app]\n      title:")
            .replace(
                "release:\n",
                "release:\n  before_publish: [{ command: sh, args: [build.sh] }]\n",
            );
        let remote = Remote::new(&config);
        let root = remote.root();
        write(root, ".gitignore", "/build/\n/runs\n");
        write(
            root,
            "build.sh",
            "mkdir -p build/app\nsed 's/{/{\"name\":\"app\",/' app/package.json > build/app/package.json\necho run >> runs\n",
        );
        commit_all(root, "Build");
        assert!(
            remote
                .refused(&["publish", "--dry-run"])
                .contains("build it first")
        );
        assert!(!root.join("runs").exists());
        write(root, "README.md", "Use app@v1.0.0 here.\n");
        assert!(remote.refused(&["publish"]).contains("local changes"));
        assert!(!root.join("runs").exists());
        git(root, &["checkout", "--quiet", "--", "."]);

        remote.ok(&["publish"]);
        assert!(remote.state("npm/app@1.0.0").is_some());
        assert_eq!(read(root, "runs"), "run\n");
        // Nothing is left to publish, so nothing is built.
        remote.ok(&["publish"]);
        assert_eq!(read(root, "runs"), "run\n");

        // The output of the last release is built again for the next one.
        change(root, "next", "app: patch", "Next.");
        succeeds(root, &["version"]);
        commit_all(root, "Prepare");
        remote.ok(&["publish"]);
        assert!(remote.state("npm/app@1.0.1").is_some());
        assert_eq!(read(root, "runs"), "run\nrun\n");
    }

    #[test]
    fn refuses_to_publish_workspace_ranges_without_pnpm() {
        let remote = Remote::new(&CONFIG.replace("      title:", "      npm: [app]\n      title:"));
        write(
            remote.root(),
            "app/package.json",
            r#"{"name":"app","version":"1.0.0","dependencies":{"lib":"workspace:^"}}"#,
        );
        commit_all(remote.root(), "Depend");
        assert!(remote.refused(&["publish"]).contains("only pnpm replaces"));
        assert!(remote.writes().is_empty());
    }

    #[test]
    fn packages_that_share_a_tag_publish_as_one_release() {
        let remote = Remote::with(workspace());
        let planned = remote.ok(&["publish", "--dry-run"]);
        assert!(planned.ends_with(
            "npm, in this order:\n  @x/core@1.0.0 (latest, a new package)\n  @x/a-policy@1.0.0 (latest, a new package)\n"
        ));
        remote.writes();

        // Choosing one publishes both, because the release announces both.
        remote.ok(&["publish", "--package", "@x/a-policy"]);
        let writes = remote.writes();
        let position = |text: &str| writes.iter().position(|call| call.starts_with(text));
        // The policy needs the core package, so the core package goes first.
        let core = position("published @x/core@1.0.0").unwrap();
        let policy = position("published @x/a-policy@1.0.0").unwrap();
        let announced = position("release create v1.0.0").unwrap();
        assert!(core < policy && policy < announced);
        let releases = writes
            .iter()
            .filter(|call| call.starts_with("release create"));
        assert_eq!(releases.count(), 1);
        assert_eq!(
            remote.state("notes").unwrap(),
            "## @x/a-policy@1.0.0\n\n- First a-policy\n\n## @x/core@1.0.0\n\n- First core"
        );
        assert_eq!(remote.state("latest").unwrap(), "v1.0.0");
        remote.ok(&["publish"]);
        assert!(remote.writes().is_empty());
    }

    fn set_version(root: &Path, package: &str, from: &str, to: &str) {
        let path = format!("packages/{package}/package.json");
        let text = read(root, &path).replace(
            &format!("\"version\":\"{from}\""),
            &format!("\"version\":\"{to}\""),
        );
        write(root, &path, &text);
    }

    #[test]
    fn a_shared_tag_waits_until_its_packages_agree() {
        let remote = Remote::with(workspace());
        let root = remote.root();
        set_version(root, "core", "1.0.0", "1.1.0");
        write(
            root,
            "packages/core/CHANGELOG.md",
            "# @x/core\n\n## 1.1.0\n\n- More\n",
        );
        commit_all(root, "Differ");
        let output = remote.run(&["publish"]);
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("waits for the next release"));
        assert!(remote.writes().is_empty());
        assert!(
            remote
                .refused(&["publish", "--package", "@x/core"])
                .contains("shares a tag")
        );
        assert_eq!(release(root, &["check"]).status.code(), Some(1));

        change(root, "fix", "'@x/a-policy': patch", "Fix.");
        succeeds(root, &["version"]);
        commit_all(root, "Align");
        remote.ok(&["publish"]);
        assert!(remote.state("refs/v1.1.1").is_some());

        // A package that joins later, and sorts first, waits for the next version.
        write(
            root,
            "packages/a-first/package.json",
            r#"{"name":"@x/a-first","version":"1.1.1"}"#,
        );
        change(root, "first", "'@x/a-first': minor", "Start.");
        commit_all(root, "Join");
        remote.writes();
        remote.ok(&["publish"]);
        assert!(remote.writes().is_empty());
        succeeds(root, &["version"]);
        commit_all(root, "Next");
        remote.ok(&["publish"]);
        assert!(remote.state("refs/v1.2.0").is_some());
        assert!(
            remote
                .state("notes")
                .unwrap()
                .starts_with("## @x/a-first@1.2.0")
        );
    }

    #[test]
    fn a_joining_package_does_not_hold_back_a_prepared_release() {
        let remote = Remote::with(workspace());
        let root = remote.root();
        // npm accepted both packages, and then the tag failed.
        remote.set("npm/@x/core@1.0.0", "");
        remote.set("npm/@x/a-policy@1.0.0", "");
        write(
            root,
            "packages/a-first/package.json",
            r#"{"name":"@x/a-first","version":"0.0.0"}"#,
        );
        change(root, "first", "'@x/a-first': minor", "Start.");
        commit_all(root, "Join");
        assert!(
            remote
                .refused(&["publish", "--package", "@x/a-first"])
                .contains("still at 0.0.0")
        );
        remote.ok(&["publish", "--package", "@x/core"]);
        assert!(remote.state("refs/v1.0.0").is_some());
        let notes = remote.state("notes").unwrap();
        assert!(notes.contains("## @x/core@1.0.0"), "{notes}");
        assert!(!notes.contains("a-first"), "{notes}");
        let output = remote.run(&["publish", "--format", "json"]);
        let published = report(&String::from_utf8(output.stdout).unwrap());
        assert_eq!(published["waiting"][0]["name"], "@x/a-first");
        assert_eq!(published["packages"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn a_major_tag_moves_past_a_commit_without_every_version() {
        let remote = Remote::with(workspace());
        let root = remote.root();
        let config = read(root, "quality.yml");
        write(
            root,
            "quality.yml",
            &config.replace("workspace:\n", "workspace:\n    major_tag: true\n"),
        );
        assert!(read(root, "quality.yml").contains("major_tag"));
        let late = "packages/late/package.json";
        write(root, late, r#"{"name":"@x/late","private":true}"#);
        commit_all(root, "First");
        remote.ok(&["publish"]);
        let first = remote.state("refs/v1").unwrap();
        write(root, late, r#"{"name":"@x/late","version":"1.0.0"}"#);
        change(root, "late", "'@x/late': minor", "Start.");
        succeeds(root, &["version"]);
        commit_all(root, "Second");
        remote.ok(&["publish"]);
        assert_ne!(remote.state("refs/v1").unwrap(), first);
    }

    #[test]
    fn a_new_package_without_a_changelog_waits_for_its_release() {
        let remote = Remote::with(workspace());
        let root = remote.root();
        write(
            root,
            "quality.yml",
            "version: 1\nrelease:\n  workspace: { changelog: false, tag: false }\n",
        );
        remote.set("npm/@x/core@1.0.0", "");
        remote.set("npm/@x/a-policy@1.0.0", "");
        remote.set("npm/@x/core", "");
        remote.set("npm/@x/a-policy", "");
        write(
            root,
            "packages/new/package.json",
            r#"{"name":"@x/new","version":"0.1.0"}"#,
        );
        change(root, "new", "'@x/new': minor", "Start.");
        commit_all(root, "Add");
        remote.ok(&["publish"]);
        assert!(remote.state("npm/@x/new@0.1.0").is_none());
        succeeds(root, &["version"]);
        commit_all(root, "Prepare");
        remote.ok(&["publish"]);
        assert!(remote.state("npm/@x/new@0.2.0").is_some());
    }

    #[test]
    fn publishing_one_package_ignores_missing_builds() {
        let remote = Remote::with(workspace());
        let root = remote.root();
        write(
            root,
            "quality.yml",
            "version: 1\nrelease:\n  packages:\n    site: { version: { file: packages/core/package.json }, changelog: packages/core/CHANGELOG.md, tag: \"site-v{version}\" }\n    cli: { version: { file: packages/a-policy/package.json }, changelog: packages/a-policy/CHANGELOG.md, tag: \"cli-v{version}\", npm: [packages/a-policy] }\n    api: { version: { file: packages/core/package.json }, changelog: packages/core/CHANGELOG.md, tag: \"api-v{version}\", npm: [api/dist] }\n",
        );
        commit_all(root, "Explicit");
        remote.ok(&["publish", "--package", "site", "--dry-run"]);
        remote.ok(&["publish", "--package", "cli", "--dry-run"]);
    }

    #[test]
    fn publishing_follows_registries_and_dependencies() {
        let remote = Remote::with(workspace());
        let root = remote.root();
        write(
            root,
            "quality.yml",
            "version: 1\nrelease:\n  workspace:\n    tag: \"{directory}-v{version}\"\n",
        );
        write(
            root,
            "packages/core/package.json",
            r#"{"name":"@x/core","version":"1.0.0","publishConfig":{"registry":"https://npm.example"}}"#,
        );
        commit_all(root, "Registry");
        assert!(
            remote
                .refused(&["publish", "--package", "@x/a-policy"])
                .contains("needs @x/core@^1.0.0")
        );
        remote.set("calls", "");
        remote.ok(&["publish"]);
        let calls = remote.state("calls").unwrap();
        let core: Vec<&str> = calls
            .lines()
            .filter(|call| call.starts_with("npm view @x/core"))
            .collect();
        assert!(core.len() > 2);
        assert!(
            core.iter()
                .all(|call| call.ends_with("--registry https://npm.example"))
        );
    }

    #[test]
    fn a_tag_waits_for_npm_and_trusted_publishing_needs_a_package() {
        let remote = Remote::with(workspace());
        let output = remote
            .prepare(&["publish"])
            .env("ACTIONS_ID_TOKEN_REQUEST_URL", "https://example.invalid")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(
            String::from_utf8(output.stderr)
                .unwrap()
                .contains("no package named @x/core, @x/a-policy yet")
        );
        assert!(remote.writes().is_empty());

        // The reference that actions/setup-node writes is not a token by itself.
        remote.set(
            "npmrc",
            "//registry.npmjs.org/:_authToken=${NODE_AUTH_TOKEN}\n",
        );
        for (token, allowed) in [
            ("", false),
            ("XXXXX-XXXXX-XXXXX-XXXXX", false),
            ("real", true),
        ] {
            let output = remote
                .prepare(&["publish", "--dry-run"])
                .env("ACTIONS_ID_TOKEN_REQUEST_URL", "https://example.invalid")
                .env("NODE_AUTH_TOKEN", token)
                .output()
                .unwrap();
            assert_eq!(output.status.success(), allowed, "{token}");
        }

        remote.set("npm-slow", "");
        assert!(remote.refused(&["publish"]).contains("no tag was created"));
        assert_eq!(remote.state("refs/v1.0.0"), None);
        fs::remove_file(remote.fake.join("npm-slow")).unwrap();
        remote.ok(&["publish"]);
        assert!(remote.state("refs/v1.0.0").is_some());
    }

    #[test]
    fn a_package_can_have_only_a_tag() {
        let remote = Remote::new(&CONFIG.replace(
            "      title: App {version}\n",
            "      github_release: false\n",
        ));
        remote.ok(&["publish"]);
        assert_eq!(remote.writes().len(), 2);
        assert!(remote.state("refs/v1.0.0").is_some());
        remote.ok(&["publish"]);
        assert!(remote.writes().is_empty());
    }

    #[test]
    fn maintains_one_release_pull_request() {
        let remote = Remote::new(CONFIG);
        let root = remote.root();
        let origin = tempfile::tempdir().unwrap();
        git(origin.path(), &["init", "--quiet", "--bare"]);
        git(
            root,
            &["remote", "add", "origin", origin.path().to_str().unwrap()],
        );
        assert!(remote.ok(&["pr"]).contains("No pending changes"));
        change(root, "next", "app: minor", "Add it.");
        let head = commit_all(root, "feat: next");
        assert!(remote.ok(&["pr", "--dry-run"]).contains("Would push"));
        assert_eq!(git(root, &["rev-parse", "HEAD"]), head);

        // A deliberate release branch already owns the next version.
        remote.set("prs", r#"[{"number":3,"headRefName":"release/v2.0.0"}]"#);
        assert!(remote.ok(&["pr"]).contains("Pull request #3"));
        remote.set("prs", "[]");

        remote.ok(&["pr"]);
        assert_eq!(git(root, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
        assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
        assert!(root.join(".changeset/next.md").exists());
        let pushed = git(
            origin.path(),
            &["show", "refs/heads/release/next:app/package.json"],
        );
        assert!(pushed.contains("1.1.0"));
        assert_eq!(
            git(
                origin.path(),
                &["log", "-1", "--format=%s", "refs/heads/release/next"]
            ),
            "chore(release): prepare app 1.1.0"
        );
        assert!(remote.state("body").unwrap().contains("- Add it."));

        remote.set("prs", r#"[{"number":7,"headRefName":"release/next"}]"#);
        remote.writes();
        assert!(remote.ok(&["pr"]).contains("Updated pull request #7"));
        let writes = remote.writes();
        assert!(writes[0].starts_with("pr edit 7"));
        assert_eq!(writes.len(), 1);

        // The default token does not start checks, so Quality does.
        write(
            root,
            "quality.yml",
            &format!("{CONFIG}  checks: [ci.yml]\n"),
        );
        commit_all(root, "Checks");
        assert!(
            remote
                .ok(&["pr"])
                .contains("Started ci.yml on release/next")
        );
        assert_eq!(
            remote.writes()[1],
            "workflow run ci.yml --repo owner/app --ref release/next"
        );
        remote.set("no-dispatch", "");
        assert!(remote.refused(&["pr"]).contains("ci.yml did not start"));
    }

    /// A shell can force `gh` to color its output, which then no longer parses.
    #[test]
    fn ignores_variables_that_force_colored_output() {
        let remote = Remote::new(&with_major_tag());
        let root = remote.root();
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
        forced(&["publish", "--dry-run"]);
        forced(&["publish"]);
        assert_eq!(remote.state("latest").unwrap(), "v1.0.0");

        let origin = tempfile::tempdir().unwrap();
        git(origin.path(), &["init", "--quiet", "--bare"]);
        git(
            root,
            &["remote", "add", "origin", origin.path().to_str().unwrap()],
        );
        change(root, "next", "app: minor", "Add it.");
        commit_all(root, "feat: next");
        assert!(forced(&["pr"]).contains("Opened"));
    }
}

#[test]
fn replace_all_syncs_every_match_in_each_named_file() {
    let directory = fixture();
    let root = directory.path();
    write(
        root,
        "quality.yml",
        r#"release:
  packages:
    app:
      version: app/package.json
      sync:
        - {files: [README.md, guide.md], replace_all: 'app@v{version}'}
"#,
    );
    write(root, "app/package.json", r#"{"version":"1.2.0"}"#);
    write(root, "guide.md", "app@v1.0.0 and app@v1.0.0\n");
    succeeds(root, &["sync"]);
    succeeds(root, &["sync", "--check"]);
    assert_eq!(read(root, "README.md"), "Use app@v1.2.0 or app@v1.2.0.\n");
    assert_eq!(read(root, "guide.md"), "app@v1.2.0 and app@v1.2.0\n");
}
