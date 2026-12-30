use std::fs;

use crate::support::quality;
#[cfg(unix)]
use crate::support::{assert_matches_published_schema, git, initialize_git, quality_with_path};

#[cfg(unix)]
#[test]
fn changed_mode_uses_swiftlints_supported_file_environment() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    fs::write(temp.path().join("App.swift"), "struct App {}\n").unwrap();
    let fake = temp.path().join("fake-swiftlint");
    fs::write(
        &fake,
        "#!/bin/sh\nprintf '%s:%s:%s' \"$SCRIPT_INPUT_FILE_COUNT\" \"$SCRIPT_INPUT_FILE_0\" \"$*\"\n",
    )
    .unwrap();
    let mut permissions = fs::metadata(&fake).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&fake, permissions).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        format!(
            "version: 1\noutput: pretty\ntools:\n  swiftlint:\n    enabled: true\n    command: {}\n  swiftformat:\n    enabled: false\n    reason: The fixture checks SwiftLint only.\n",
            fake.display()
        ),
    )
    .unwrap();
    git(temp.path(), &["add", "App.swift", "quality.yml"]);
    git(temp.path(), &["commit", "--quiet", "-m", "initial"]);
    fs::write(temp.path().join("App.swift"), "struct ChangedApp {}\n").unwrap();

    let output = quality(temp.path(), &["check", "--changed", "--format", "json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["scope"]["mode"], "changed");
    assert_eq!(report["scope"]["files"], 2); // App.swift and the untracked fake executable.
    let tool_output = report["results"][0]["output"].as_str().unwrap();
    assert!(tool_output.starts_with("1:"));
    assert!(tool_output.contains("App.swift"));
    assert!(tool_output.contains("--use-script-input-files"));
}

#[cfg(unix)]
#[test]
fn changed_mode_passes_only_relevant_files_to_eslint() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    fs::write(temp.path().join("app.ts"), "const value = 1;\n").unwrap();
    fs::write(temp.path().join("notes.md"), "initial\n").unwrap();
    let tools_dir = temp.path().join("node_modules/.bin");
    fs::create_dir_all(&tools_dir).unwrap();
    let fake = tools_dir.join("eslint");
    fs::write(&fake, "#!/bin/sh\nprintf '%s' \"$*\"\n").unwrap();
    let mut permissions = fs::metadata(&fake).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&fake, permissions).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\noutput: pretty\ntools:\n  eslint:\n    enabled: true\n  prettier:\n    enabled: false\n    reason: The fixture checks ESLint only.\n",
    )
    .unwrap();
    git(temp.path(), &["add", "."]);
    git(temp.path(), &["commit", "--quiet", "-m", "initial"]);
    fs::write(temp.path().join("app.ts"), "const value = 2;\n").unwrap();
    fs::write(temp.path().join("notes.md"), "changed\n").unwrap();

    let output = quality(temp.path(), &["check", "--changed", "--format", "json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let command = report["results"][0]["command"].as_str().unwrap();
    assert!(command.contains("--format json app.ts"));
    assert!(!command.contains("notes.md"));
    assert!(!command.contains(" . "));
}

#[cfg(unix)]
#[test]
fn changed_mode_runs_full_analyzer_when_configuration_is_deleted() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    fs::write(temp.path().join("app.ts"), "const value = 1;\n").unwrap();
    fs::write(temp.path().join("eslint.config.js"), "export default [];\n").unwrap();
    let tools_dir = temp.path().join("node_modules/.bin");
    fs::create_dir_all(&tools_dir).unwrap();
    let fake = tools_dir.join("eslint");
    fs::write(&fake, "#!/bin/sh\nprintf '%s' \"$*\"\n").unwrap();
    let mut permissions = fs::metadata(&fake).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&fake, permissions).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\noutput: pretty\ntools:\n  eslint:\n    enabled: true\n  prettier:\n    enabled: false\n    reason: The fixture checks ESLint only.\n",
    )
    .unwrap();
    git(temp.path(), &["add", "."]);
    git(temp.path(), &["commit", "--quiet", "-m", "initial"]);
    fs::remove_file(temp.path().join("eslint.config.js")).unwrap();

    let output = quality(temp.path(), &["check", "--changed", "--format", "json"]);

    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["scope"]["files"], 1);
    let command = report["results"][0]["command"].as_str().unwrap();
    assert!(command.ends_with(". --format json"));
    assert!(!command.contains("eslint.config.js"));
}

#[cfg(unix)]
#[test]
fn santi_og_reports_stale_outputs_from_a_nested_workspace() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let site = temp.path().join("apps/site");
    let bin = site.join("node_modules/.bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(
        site.join("package.json"),
        r#"{"devDependencies":{"@santi020k/og":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\noutput: json\ntools: {}\n",
    )
    .unwrap();
    fs::write(site.join("og.config.mjs"), "export default {};\n").unwrap();
    let canonical_site = site.canonicalize().unwrap();
    let fake = bin.join("santi-og");
    fs::write(
        &fake,
        format!(
            "#!/bin/sh\nprintf '%s' '{{\"command\":\"check\",\"config\":\"{}\",\"stale\":[\"index.webp\"]}}'\nexit 1\n",
            canonical_site.join("og.config.mjs").display()
        ),
    )
    .unwrap();
    let mut permissions = fs::metadata(&fake).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&fake, permissions).unwrap();

    let output = quality(temp.path(), &["check"]);

    assert!(!output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["results"][0]["tool"], "santi-og@apps/site");
    assert_eq!(
        report["results"][0]["diagnostics"][0]["path"],
        "apps/site/og.config.mjs"
    );
    assert_eq!(
        report["results"][0]["diagnostics"][0]["rule"],
        "og-output-stale"
    );
}

#[cfg(unix)]
#[test]
fn changed_mode_never_passes_deleted_sources_to_file_scoped_tools() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    fs::write(temp.path().join("live.ts"), "const live = 1;\n").unwrap();
    fs::write(temp.path().join("deleted.ts"), "const removed = 1;\n").unwrap();
    let tools_dir = temp.path().join("node_modules/.bin");
    fs::create_dir_all(&tools_dir).unwrap();
    let fake = tools_dir.join("eslint");
    fs::write(&fake, "#!/bin/sh\nprintf '%s' \"$*\"\n").unwrap();
    let mut permissions = fs::metadata(&fake).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&fake, permissions).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\noutput: pretty\ntools:\n  eslint:\n    enabled: true\n  prettier:\n    enabled: false\n    reason: The fixture checks ESLint only.\n",
    )
    .unwrap();
    git(temp.path(), &["add", "."]);
    git(temp.path(), &["commit", "--quiet", "-m", "initial"]);
    fs::write(temp.path().join("live.ts"), "const live = 2;\n").unwrap();
    fs::remove_file(temp.path().join("deleted.ts")).unwrap();

    let output = quality(temp.path(), &["check", "--changed", "--format", "json"]);

    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["scope"]["files"], 2);
    let command = report["results"][0]["command"].as_str().unwrap();
    assert!(command.ends_with("--format json live.ts"));
    assert!(!command.contains("deleted.ts"));
}

#[cfg(unix)]
#[test]
fn changed_astro_files_run_eslint_and_lockfiles_expand_to_full_scope() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    fs::write(temp.path().join("page.astro"), "<h1>Hello</h1>\n").unwrap();
    fs::write(
        temp.path().join("pnpm-lock.yaml"),
        "lockfileVersion: '9.0'\n",
    )
    .unwrap();
    let tools_dir = temp.path().join("node_modules/.bin");
    fs::create_dir_all(&tools_dir).unwrap();
    let fake = tools_dir.join("eslint");
    fs::write(&fake, "#!/bin/sh\nprintf '%s' \"$*\"\n").unwrap();
    let mut permissions = fs::metadata(&fake).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&fake, permissions).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\noutput: pretty\ntools:\n  eslint:\n    enabled: true\n  prettier:\n    enabled: false\n    reason: The fixture checks ESLint only.\n",
    )
    .unwrap();
    git(temp.path(), &["add", "."]);
    git(temp.path(), &["commit", "--quiet", "-m", "initial"]);

    fs::write(temp.path().join("page.astro"), "<h1>Changed</h1>\n").unwrap();
    let astro = quality(temp.path(), &["check", "--changed", "--format", "json"]);
    assert!(astro.status.success());
    let report: serde_json::Value = serde_json::from_slice(&astro.stdout).unwrap();
    assert!(
        report["results"][0]["command"]
            .as_str()
            .unwrap()
            .ends_with("--format json page.astro")
    );

    git(temp.path(), &["checkout", "--", "page.astro"]);
    fs::write(
        temp.path().join("pnpm-lock.yaml"),
        "lockfileVersion: '9.1'\n",
    )
    .unwrap();
    let lockfile = quality(temp.path(), &["check", "--changed", "--format", "json"]);
    assert!(lockfile.status.success());
    let report: serde_json::Value = serde_json::from_slice(&lockfile.stdout).unwrap();
    assert!(
        report["results"][0]["command"]
            .as_str()
            .unwrap()
            .ends_with(". --format json")
    );
}

#[cfg(unix)]
#[test]
fn nested_android_workspace_uses_its_wrapper_and_rebases_diagnostics() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let android = temp.path().join("apps/android");
    fs::create_dir_all(android.join("src/main")).unwrap();
    fs::write(
        android.join("src/main/AndroidManifest.xml"),
        "<manifest />\n",
    )
    .unwrap();
    fs::write(android.join("src/main/Main.kt"), "class Main\n").unwrap();
    let wrapper = android.join("gradlew");
    fs::write(
        &wrapper,
        "#!/bin/sh\necho 'src/main/Main.kt:4:2: warning: Nested issue (android-rule)'\nexit 1\n",
    )
    .unwrap();
    let mut permissions = fs::metadata(&wrapper).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&wrapper, permissions).unwrap();
    let fake_bin = temp.path().join("bin");
    fs::create_dir_all(&fake_bin).unwrap();
    let java = fake_bin.join("java");
    fs::write(&java, "#!/bin/sh\nexit 0\n").unwrap();
    let mut permissions = fs::metadata(&java).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&java, permissions).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\noutput: pretty\ntools:\n  android-lint:\n    enabled: true\n  detekt:\n    enabled: false\n    reason: The fixture checks Android Lint only.\n  ktlint:\n    enabled: false\n    reason: The fixture checks Android Lint only.\n",
    )
    .unwrap();

    let doctor = quality_with_path(temp.path(), &["doctor", "--format", "json"], &fake_bin);
    assert!(doctor.status.success());
    let report: serde_json::Value = serde_json::from_slice(&doctor.stdout).unwrap();
    assert_eq!(report["schema_version"], 2);
    assert_matches_published_schema(
        &report,
        include_str!("../../../../apps/site/public/quality-doctor.schema.json"),
    );
    let android_entry = report["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["tool"] == "android-lint@apps/android")
        .unwrap();
    assert_eq!(android_entry["available"], true);
    assert!(
        android_entry["working_directory"]
            .as_str()
            .unwrap()
            .ends_with("apps/android")
    );

    let checked = quality(temp.path(), &["check", "--format", "json"]);
    assert_eq!(checked.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(report["results"][0]["tool"], "android-lint@apps/android");
    assert_eq!(
        report["results"][0]["diagnostics"][0]["path"],
        "apps/android/src/main/Main.kt"
    );
}

#[cfg(unix)]
#[test]
fn repository_tasks_run_in_their_workspace_and_honor_change_filters() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    let workspace = temp.path().join("apps/web");
    fs::create_dir_all(workspace.join("src")).unwrap();
    fs::write(workspace.join("src/app.ts"), "export const value = 1;\n").unwrap();
    fs::write(workspace.join("README.md"), "Initial\n").unwrap();
    let command = workspace.join("check.sh");
    fs::write(
        &command,
        "#!/bin/sh\necho 'src/app.ts:2:1: error: Type mismatch (typecheck)'\nexit 1\n",
    )
    .unwrap();
    let mut permissions = fs::metadata(&command).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&command, permissions).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\noutput: pretty\ntools:\n  eslint:\n    enabled: false\n    reason: The typecheck task covers this fixture.\n  prettier:\n    enabled: false\n    reason: The typecheck task covers this fixture.\ntasks:\n  typecheck:\n    name: TypeScript\n    command: ./check.sh\n    working_directory: apps/web\n    args: [--strict]\n    extensions: [ts]\n    config_files: [tsconfig.json]\n",
    )
    .unwrap();
    git(temp.path(), &["add", "."]);
    git(temp.path(), &["commit", "--quiet", "-m", "initial"]);

    let doctor = quality(temp.path(), &["doctor"]);
    assert!(doctor.status.success());
    assert!(String::from_utf8_lossy(&doctor.stdout).contains("TypeScript"));

    fs::write(workspace.join("README.md"), "Documentation only\n").unwrap();
    let skipped = quality(temp.path(), &["check", "--changed", "--format", "json"]);
    assert!(skipped.status.success());
    let report: serde_json::Value = serde_json::from_slice(&skipped.stdout).unwrap();
    assert!(report["results"].as_array().unwrap().is_empty());

    fs::write(
        workspace.join("src/app.ts"),
        "export const value = 'changed';\n",
    )
    .unwrap();
    let checked = quality(temp.path(), &["check", "--changed", "--format", "json"]);
    assert_eq!(checked.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(report["results"][0]["tool"], "typecheck");
    assert_eq!(
        report["results"][0]["diagnostics"][0]["path"],
        "apps/web/src/app.ts"
    );
    assert!(
        report["results"][0]["command"]
            .as_str()
            .unwrap()
            .ends_with("./check.sh --strict")
    );
}

#[cfg(unix)]
#[test]
fn repository_tasks_run_when_a_relevant_source_is_deleted() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    fs::write(temp.path().join("app.ts"), "export const value = 1;\n").unwrap();
    let command = temp.path().join("typecheck.sh");
    fs::write(&command, "#!/bin/sh\nexit 0\n").unwrap();
    let mut permissions = fs::metadata(&command).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&command, permissions).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\noutput: pretty\ntools: {}\ntasks:\n  typecheck:\n    command: ./typecheck.sh\n    extensions: [ts]\n",
    )
    .unwrap();
    git(temp.path(), &["add", "."]);
    git(temp.path(), &["commit", "--quiet", "-m", "initial"]);
    fs::remove_file(temp.path().join("app.ts")).unwrap();

    let output = quality(temp.path(), &["check", "--changed", "--format", "json"]);

    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["results"][0]["tool"], "typecheck");
    assert_eq!(report["scope"]["files"], 1);
}

#[test]
fn changed_mode_requires_a_git_repository() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("App.swift"), "struct App {}\n").unwrap();
    let output = quality(temp.path(), &["check", "--changed"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("requires Git"));
}

#[cfg(unix)]
#[test]
fn changed_paths_starting_with_a_dash_are_passed_as_files() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    initialize_git(temp.path());
    let analyzer = temp.path().join("record");
    fs::write(
        &analyzer,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > arguments.txt\nprintf '[]\\n'\n",
    )
    .unwrap();
    fs::set_permissions(&analyzer, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\ntools:\n  eslint:\n    enabled: true\n    command: ./record\n  detekt:\n    enabled: true\n    command: ./record\ntasks:\n  analyzer:\n    command: ./record\n    extensions: [md]\n    file_mode: append\n    args: [--check]\n",
    )
    .unwrap();
    git(temp.path(), &["add", "."]);
    git(temp.path(), &["commit", "--quiet", "-m", "initial"]);
    fs::write(temp.path().join("--config.ts"), "export {};\n").unwrap();
    fs::write(temp.path().join("--config.md"), "Example\n").unwrap();
    fs::write(temp.path().join("--config.kt"), "class Example\n").unwrap();
    fs::write(temp.path().join("Second file.kt"), "class Second\n").unwrap();

    for (adapter, expected_path) in [
        ("eslint", "./--config.ts"),
        ("analyzer", "./--config.md"),
        ("detekt", "./--config.kt,Second file.kt"),
    ] {
        let output = quality(temp.path(), &["check", "--changed", "--only", adapter]);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let arguments = fs::read_to_string(temp.path().join("arguments.txt")).unwrap();
        assert!(arguments.lines().any(|argument| argument == expected_path));
        assert!(
            !arguments
                .lines()
                .any(|argument| argument == &expected_path[2..])
        );
    }

    fs::write(temp.path().join("Comma,Name.kt"), "class Other\n").unwrap();
    let output = quality(temp.path(), &["check", "--changed", "--only", "detekt"]);
    assert!(output.status.success());
    let arguments = fs::read_to_string(temp.path().join("arguments.txt")).unwrap();
    assert!(!arguments.lines().any(|argument| argument == "--input"));
}

#[test]
fn automatic_scope_includes_commits_and_edits_and_falls_back_to_full() {
    use crate::support::{git, initialize_git, isolated_command};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    initialize_git(root);
    fs::write(
        root.join("quality.yml"),
        "version: 1\nprofile: recommended\n",
    )
    .unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "base"]);
    git(root, &["switch", "-qc", "feat/topic"]);
    let scope = |args: &[&str], ci: bool| {
        let mut command = isolated_command(env!("CARGO_BIN_EXE_quality"));
        command.env_remove("CI");
        if ci {
            command.env("CI", "true");
        }
        let out = command
            .current_dir(root)
            .args(["check", "--format", "json"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        report["scope"].clone()
    };
    assert!(scope(&[], false)["base"].is_null());
    git(root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(
        root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    assert!(scope(&[], false)["base"].is_null());
    fs::write(root.join("committed"), "a").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "change"]);
    assert_eq!(scope(&[], false)["files"], 1);
    fs::write(root.join("new"), "b").unwrap();
    assert_eq!(scope(&[], false)["files"], 2);
    assert_eq!(scope(&["--quick"], false)["files"], 1);
    git(root, &["add", "new"]);
    fs::write(root.join("other"), "unstaged").unwrap();
    let hook = isolated_command(env!("CARGO_BIN_EXE_quality"))
        .current_dir(root)
        .env("QUALITY_HOOK", "pre-commit")
        .args(["check", "--quick", "--format", "json"])
        .output()
        .unwrap();
    assert!(hook.status.success(), "{hook:?}");
    let report: serde_json::Value = serde_json::from_slice(&hook.stdout).unwrap();
    assert_eq!(report["scope"]["files"], 1);
    assert!(scope(&["--full"], false)["base"].is_null());
    assert!(scope(&[], true)["base"].is_null());
    git(root, &["switch", "-qc", "release/test"]);
    assert!(scope(&[], false)["base"].is_null());
}
