use std::fs;

use crate::support::quality;

#[test]
fn init_detects_a_mixed_mobile_project() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("App.swift"), "struct App {}\n").unwrap();
    fs::write(temp.path().join(".swiftlint.yml"), "\n").unwrap();
    fs::write(temp.path().join(".swiftformat"), "\n").unwrap();
    fs::write(temp.path().join("MainActivity.kt"), "class MainActivity\n").unwrap();
    fs::write(temp.path().join("AndroidManifest.xml"), "<manifest />\n").unwrap();
    fs::write(temp.path().join("detekt.yml"), "build: {}\n").unwrap();
    fs::write(temp.path().join(".editorconfig"), "root = true\n").unwrap();

    let output = quality(temp.path(), &["init", "--expanded"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let config = fs::read_to_string(temp.path().join("quality.yml")).unwrap();
    assert!(config.contains("swiftlint:"));
    assert!(config.contains("swiftformat:"));
    assert!(config.contains("android-lint:"));
    assert!(config.contains("detekt:"));
    assert!(config.contains("ktlint:"));
    assert!(config.contains("baseline: .quality-baseline.json"));
    assert!(config.contains("cspell:ignore"));
    assert!(config.contains("clippy"));
    assert!(!config.contains("command: null"));
}

#[test]
fn init_preserves_the_canonical_repository_check() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("package.json"),
        r#"{
            "packageManager":"pnpm@11.0.0",
            "scripts":{
                "verify":"pnpm run lint && pnpm run typecheck",
                "lint":"eslint . && node check.cjs",
                "typecheck":"tsc --noEmit"
            },
            "devDependencies":{"eslint":"9.0.0"}
        }"#,
    )
    .unwrap();

    let output = quality(temp.path(), &["init"]);

    assert!(output.status.success());
    let config = fs::read_to_string(temp.path().join("quality.yml")).unwrap();
    assert!(config.contains("eslint:"));
    assert!(config.contains("check: false"));
    // Each task keeps its own package script and their order is preserved.
    assert!(!config.contains("repository-check:"), "{config}");
    assert!(config.contains("The `verify` script was split"), "{config}");
    assert!(config.contains("--independent-known"), "{config}");
    let parsed: serde_json::Value = yaml_serde::from_str(&config).unwrap();
    assert_eq!(
        parsed["tasks"]["lint"]["args"],
        serde_json::json!(["run", "lint"])
    );
    assert!(parsed["tasks"]["lint"].get("depends_on").is_none());
    assert_eq!(
        parsed["tasks"]["typecheck"]["depends_on"],
        serde_json::json!(["lint"])
    );
    assert!(parsed["tasks"]["typecheck"].get("inputs").is_none());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("split into 2 ordered tasks"), "{text}");
    assert!(text.contains("declaring `inputs`"), "{text}");

    // Re-running never rewrites an existing configuration implicitly.
    let again = quality(temp.path(), &["init"]);
    assert!(!again.status.success());
    assert_eq!(
        fs::read_to_string(temp.path().join("quality.yml")).unwrap(),
        config
    );
}

#[test]
fn init_hint_names_the_gate_script_it_split() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("package.json"),
        r#"{
            "packageManager":"pnpm@11.0.0",
            "scripts":{
                "verify":"pnpm run test",
                "verify:fast":"pnpm run lint && pnpm run typecheck",
                "lint":"eslint .",
                "typecheck":"tsc --noEmit",
                "test":"node --test"
            },
            "devDependencies":{"eslint":"9.0.0"}
        }"#,
    )
    .unwrap();

    let output = quality(temp.path(), &["init", "--gate", "fast"]);

    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    // Without the script, `tasks import` would pick `verify`, the Auto gate.
    assert!(
        text.contains("`quality tasks import verify:fast --independent-known --force`"),
        "{text}"
    );
}

#[test]
fn init_keeps_a_gate_that_needs_a_shell_as_one_task() {
    for script in [
        "pnpm run lint | tee lint.log",
        "pnpm run lint || true",
        ": && node --version",
        "node lint.mjs && node build.mjs\nnode test.mjs",
        "node lint.mjs && node check.mjs src/[ab].ts",
        "CI=1 pnpm run lint && pnpm run typecheck",
        "eslint .",
    ] {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("package.json"),
            serde_json::json!({
                "packageManager": "pnpm@11.0.0",
                "scripts": {"verify": script},
                "devDependencies": {"eslint": "9.0.0"}
            })
            .to_string(),
        )
        .unwrap();

        let output = quality(temp.path(), &["init"]);

        assert!(output.status.success(), "{script}");
        let config = fs::read_to_string(temp.path().join("quality.yml")).unwrap();
        assert!(config.contains("repository-check:"), "{script}: {config}");
        assert!(config.contains("name: Repository check (verify)"));
        assert!(config.contains("command: pnpm"));
        assert!(config.contains("- verify"));
        assert!(config.contains("check: false"));
        assert!(!config.contains("depends_on"), "{script}: {config}");
        assert!(!config.contains("was split"), "{script}: {config}");
        assert!(!String::from_utf8_lossy(&output.stdout).contains("ordered tasks"));
    }
}

#[test]
fn generated_gates_keep_direct_commands_in_the_package_script_environment() {
    for (manager, command) in [
        ("npm", &["init"][..]),
        ("bun", &["init"][..]),
        ("pnpm", &["init"][..]),
        (
            "pnpm",
            &["preset", "apply", "minimal", "--only", "javascript"][..],
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("package.json"),
            serde_json::json!({
                "packageManager": format!("{manager}@1.0.0"),
                "scripts": {"verify": "printf x && node check.cjs"},
                "devDependencies": {"eslint": "9.0.0", "typescript": "6.0.0"},
            })
            .to_string(),
        )
        .unwrap();
        let output = quality(temp.path(), command);
        assert!(output.status.success(), "{manager} {command:?}: {output:?}");
        let config = fs::read_to_string(temp.path().join("quality.yml")).unwrap();
        let parsed: serde_json::Value = yaml_serde::from_str(&config).unwrap();
        let tasks = parsed["tasks"].as_object().unwrap();
        // Nothing shows that this gate runs Pawl, so a preset adds its own task.
        let preset = command[0] == "preset";
        assert_eq!(tasks.contains_key("pawl"), preset, "{config}");
        assert_eq!(tasks.len(), 1 + usize::from(preset), "{config}");
        assert_eq!(tasks["repository-check"]["command"], manager);
        assert_eq!(
            tasks["repository-check"]["args"],
            serde_json::json!(["run", "verify"])
        );
    }
}

#[test]
fn init_selects_fast_and_full_repository_gates_explicitly() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("package.json"),
        r#"{
            "scripts":{
                "verify:fast":"eslint .",
                "verify:full":"pnpm test && pnpm build",
                "test":"node test.mjs",
                "build":"node build.mjs"
            }
        }"#,
    )
    .unwrap();

    let fast = quality(temp.path(), &["init", "--dry-run", "--gate", "fast"]);
    assert!(fast.status.success());
    let fast = String::from_utf8_lossy(&fast.stdout);
    assert!(fast.contains("Repository check (verify:fast)"));
    assert!(!fast.contains("Repository check (verify:full)"));

    let full = quality(temp.path(), &["init", "--dry-run", "--gate", "full"]);
    assert!(full.status.success());
    let full = String::from_utf8_lossy(&full.stdout);
    // `verify:full` is a serial chain, so its steps are imported in order.
    assert!(
        full.contains("The `verify:full` script was split"),
        "{full}"
    );
    assert!(!full.contains("Repository check"), "{full}");
    let parsed: serde_json::Value = yaml_serde::from_str(&full).unwrap();
    assert_eq!(
        parsed["tasks"]["build"]["depends_on"],
        serde_json::json!(["test"])
    );
}

#[test]
fn init_configures_installed_commitprompt_without_replacing_source_checks() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("package.json"),
        r#"{
            "packageManager":"pnpm@11.0.0",
            "devDependencies":{"@santi020k/commitprompt":"1.0.0"}
        }"#,
    )
    .unwrap();

    let output = quality(temp.path(), &["init"]);

    assert!(output.status.success());
    let config = fs::read_to_string(temp.path().join("quality.yml")).unwrap();
    assert!(config.contains("commit-msg:"));
    assert!(config.contains("name: Validate commit message"));
    assert!(config.contains("command: pnpm"));
    assert!(config.contains("- commitprompt"));
    assert!(config.contains("- validate"));
    assert!(config.contains("- --input"));
    assert!(config.contains("pass_hook_args: true"));
}

#[test]
fn init_imports_existing_pre_commit_and_pre_push_scripts() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("package.json"),
        r#"{
  "packageManager": "pnpm@11.22.0",
  "devDependencies": {"@santi020k/pawl": "1.2.0"},
  "scripts": {
    "pre-commit": "lint-staged",
    "prepull": "git diff --check HEAD",
    "pre-push": "pnpm run check && pnpm test"
  }
}
"#,
    )
    .unwrap();
    fs::write(
        temp.path().join("pnpm-lock.yaml"),
        "lockfileVersion: '9.0'\n",
    )
    .unwrap();

    let output = quality(temp.path(), &["init"]);

    assert!(output.status.success());
    let config = fs::read_to_string(temp.path().join("quality.yml")).unwrap();
    assert!(config.contains("pre-commit:"));
    assert!(config.contains("pre-push:"));
    assert!(config.contains("- pre-commit"));
    assert!(config.contains("- pre-push"));
    assert!(config.contains("- prepull"));
    assert!(!config.contains("Check changed files with Pawl"));
}

#[test]
fn init_generates_local_companion_hooks_without_package_scripts() {
    let temp = tempfile::tempdir().unwrap();
    for (manager, prefix) in [
        ("pnpm", vec!["exec"]),
        ("npm", vec!["exec", "--no", "--"]),
        ("bun", vec!["x", "--no-install"]),
        ("yarn", vec!["exec"]),
    ] {
        let manifest = serde_json::json!({
            "packageManager": format!("{manager}@1.0.0"),
            "devDependencies": {"@santi020k/pawl": "1.2.0", "@santi020k/commitprompt": "2.1.0"}
        });
        fs::write(temp.path().join("package.json"), manifest.to_string()).unwrap();
        let output = quality(temp.path(), &["init", "--dry-run"]);
        assert!(output.status.success());
        let config: serde_json::Value = yaml_serde::from_slice(&output.stdout).unwrap();
        for (event, tail, forward) in [
            ("pre-commit", ["pawl", "check", "--changed"], false),
            ("commit-msg", ["commitprompt", "validate", "--input"], true),
        ] {
            let step = &config["hooks"][event]["steps"][0];
            let args = prefix.iter().copied().chain(tail).collect::<Vec<_>>();
            assert_eq!(step["args"], serde_json::json!(args));
            assert_eq!(step["command"], manager);
            assert_eq!(step["pass_hook_args"], forward);
        }
    }
}

#[test]
fn init_does_not_import_a_recursive_quality_script() {
    for check in [
        "cargo run --package quality-cli -- check",
        "cargo run --package quality --locked -- check",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let manifest = serde_json::json!({
            "scripts": {"validate": "pnpm run check", "check": check},
            "devDependencies": {"eslint": "9.0.0"}
        });
        fs::write(temp.path().join("package.json"), manifest.to_string()).unwrap();

        let output = quality(temp.path(), &["init"]);

        assert!(output.status.success(), "{check}");
        let config = fs::read_to_string(temp.path().join("quality.yml")).unwrap();
        assert!(!config.contains("repository-check:"), "{check}");
        assert!(!config.contains("check: false"), "{check}");
    }
}

#[test]
fn init_does_not_import_a_recursive_local_ci_hook_script() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("package.json"),
        r#"{
            "scripts":{
                "pre-push":"npm run --if-present local-gate",
                "pre-pull":"quality --root=. pull -- --ff-only",
                "local-gate":"quality --root . ci local"
            }
        }"#,
    )
    .unwrap();

    let output = quality(temp.path(), &["init"]);

    assert!(output.status.success());
    let config = fs::read_to_string(temp.path().join("quality.yml")).unwrap();
    assert!(!config.contains("pre-push:"));
    assert!(!config.contains("pre-pull:"));
    assert!(!config.contains("local-gate"));
}

#[test]
fn init_imports_typecheck_when_there_is_no_composite_gate() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("package.json"),
        r#"{
            "packageManager":"yarn@4.0.0",
            "scripts":{"type-check":"turbo type-check"},
            "devDependencies":{"eslint":"9.0.0"}
        }"#,
    )
    .unwrap();

    let output = quality(temp.path(), &["init"]);

    assert!(output.status.success());
    let config = fs::read_to_string(temp.path().join("quality.yml")).unwrap();
    assert!(config.contains("typecheck:"));
    assert!(config.contains("name: TypeScript"));
    assert!(config.contains("command: yarn"));
    assert!(config.contains("- type-check"));
    assert!(!config.contains("check: false"));
}

#[test]
fn init_dry_run_previews_without_writing_or_replacing_configuration() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("package.json"),
        r#"{"devDependencies":{"eslint":"9.0.0"}}"#,
    )
    .unwrap();
    fs::write(temp.path().join("quality.yml"), "existing: true\n").unwrap();

    let output = quality(temp.path(), &["init", "--dry-run", "--expanded"]);

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("eslint:"));
    assert!(stdout.contains("$schema=https://quality.santi020k.com/quality.schema.json"));
    assert_eq!(
        fs::read_to_string(temp.path().join("quality.yml")).unwrap(),
        "existing: true\n"
    );
}

#[cfg(unix)]
#[test]
fn first_run_init_doctor_and_check_work_without_global_tools() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("package.json"),
        r#"{"devDependencies":{"eslint":"9.0.0","prettier":"3.0.0"}}"#,
    )
    .unwrap();
    let bin = temp.path().join("node_modules/.bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("eslint"), "#!/bin/sh\necho '[]'\n").unwrap();
    fs::write(bin.join("prettier"), "#!/bin/sh\nexit 0\n").unwrap();
    for executable in [bin.join("eslint"), bin.join("prettier")] {
        let mut permissions = fs::metadata(&executable).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(executable, permissions).unwrap();
    }

    let initialized = quality(temp.path(), &["init"]);
    assert!(initialized.status.success());
    let doctor = quality(temp.path(), &["doctor"]);
    assert!(
        doctor.status.success(),
        "{}",
        String::from_utf8_lossy(&doctor.stdout)
    );
    let checked = quality(temp.path(), &["check"]);
    assert!(
        checked.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&checked.stdout),
        String::from_utf8_lossy(&checked.stderr)
    );
    assert!(String::from_utf8_lossy(&checked.stdout).contains("Quality checks passed"));
}

#[test]
fn automatic_policy_is_small_and_upgrades_preserve_local_settings() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let path = root.join("quality.yml");
    let preview = quality(root, &["init", "--dry-run"]);
    assert!(preview.status.success(), "{preview:?}");
    assert_eq!(preview.stdout, b"version: 1\nprofile: recommended\n");
    assert!(!path.exists());
    let original = "# project choices\nversion: 1\ntools:\n  eslint: {enabled: false, reason: The test script lints.}\n";
    fs::write(&path, original).unwrap();
    fs::write(
        root.join("package.json"),
        r#"{"scripts":{"test":"node tests.js","build":"node build.js"}}"#,
    )
    .unwrap();
    let plan = |args: &[&str]| {
        let result = quality(root, args);
        assert!(result.status.success(), "{result:?}");
        String::from_utf8(result.stdout).unwrap()
    };
    let check = ["check", "--dry-run"];
    assert!(plan(&check).contains("run test"));
    assert!(!plan(&["doctor", "--format", "json"]).contains("init --upgrade"));
    let preview = plan(&["init", "--upgrade"]);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(preview, format!("{original}profile: recommended\n"));
    for _ in 0..2 {
        plan(&["init", "--upgrade", "--write"]);
        assert_eq!(fs::read_to_string(&path).unwrap(), preview);
    }
    let checks = plan(&check);
    assert!(
        checks.contains("run test") && checks.contains("run build"),
        "{checks}"
    );
    assert!(!plan(&["check", "--quick", "--dry-run"]).contains("run build"));
    assert!(plan(&["ci", "plan"]).contains("check --full"));
}

#[test]
fn upgrade_replaces_a_null_profile_instead_of_adding_another() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let path = root.join("quality.yml");
    let run = |args: &[&str]| quality(root, args);
    for (original, expected) in [
        (
            "version: 1\r\nprofile: null # chosen later\r\n# after\r\n",
            "version: 1\r\nprofile: minimal # chosen later\r\nprofile_reason: Run only explicitly selected tasks and skip automatic script discovery.\r\n# after\r\n",
        ),
        (
            "# keep\nversion: 1\nprofile:\n",
            "# keep\nversion: 1\nprofile: minimal\nprofile_reason: Run only explicitly selected tasks and skip automatic script discovery.\n",
        ),
    ] {
        fs::write(&path, original).unwrap();
        for _ in 0..2 {
            let result = run(&["init", "--upgrade", "--profile", "minimal", "--write"]);
            assert!(result.status.success(), "{result:?}");
            assert_eq!(fs::read_to_string(&path).unwrap(), expected);
        }
    }
    let original = "version: 1\nprofile: ~ # default";
    fs::write(&path, original).unwrap();
    let preview = run(&["init", "--upgrade"]);
    assert!(preview.status.success(), "{preview:?}");
    assert_eq!(
        preview.stdout,
        b"version: 1\nprofile: recommended # default"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), original);

    let unsupported = "version: 1\nprofile:\n  null\n";
    fs::write(&path, unsupported).unwrap();
    let result = run(&["init", "--upgrade", "--write"]);
    assert!(!result.status.success(), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("by hand"),
        "{result:?}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), unsupported);
}

#[cfg(unix)]
#[test]
fn no_config_check_runs_scripts_and_propagates_test_failure() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("package.json"),
        r#"{"scripts":{"test":"node tests.js","build":"node build.js"}}"#,
    )
    .unwrap();
    let npm = root.join("npm");
    fs::write(
        &npm,
        "#!/bin/sh\necho \"$*\" >> calls\n[ \"$2\" != test ]\n",
    )
    .unwrap();
    fs::set_permissions(&npm, fs::Permissions::from_mode(0o755)).unwrap();
    let run = |opts: &[&str]| crate::support::quality_with_path(root, opts, root);
    let preview = run(&["check", "--dry-run"]);
    assert!(preview.status.success(), "{preview:?}");
    assert!(!root.join("calls").exists());
    let result = run(&["check", "--format", "json"]);
    assert!(!result.status.success(), "{result:?}");
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["ok"], false);
    assert!(
        fs::read_to_string(root.join("calls"))
            .unwrap()
            .contains("run test")
    );
    assert!(!root.join("quality.yml").exists());
}

#[test]
fn profiles_control_task_discovery_and_explicit_opt_outs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("package.json"),
        r#"{"scripts":{"test":"exit 1","build":"node build.js"}}"#,
    )
    .unwrap();
    for profile in ["minimal", "strict", "recommended"] {
        let reason = if profile == "minimal" {
            "profile_reason: CI runs the tests.\n"
        } else {
            ""
        };
        fs::write(
            root.join("quality.yml"),
            format!(
                "version: 1\nprofile: {profile}\n{reason}tasks:\n  auto-build: {{enabled: false, reason: Builds run in CI.}}\n"
            ),
        )
        .unwrap();
        let out = quality(root, &["check", "--dry-run"]);
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(!text.contains("run build"), "{text}");
        assert_eq!(text.contains("run test"), profile != "minimal", "{text}");
    }
}
