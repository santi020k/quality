use std::fs;

use crate::support::quality;
#[cfg(unix)]
use crate::support::quality_with_path;

#[test]
fn preset_list_and_show_describe_all_profiles() {
    let temp = tempfile::tempdir().unwrap();

    let list = quality(temp.path(), &["preset", "list"]);
    assert!(list.status.success());
    let stdout = String::from_utf8_lossy(&list.stdout);
    assert!(stdout.contains("minimal"));
    assert!(stdout.contains("recommended"));
    assert!(stdout.contains("strict"));

    let strict = quality(temp.path(), &["preset", "show", "strict"]);
    assert!(strict.status.success());
    let stdout = String::from_utf8_lossy(&strict.stdout);
    assert!(stdout.contains("JavaScript: Pawl with @santi020k/pawl-policy, Knip, and Tilde"));
    assert!(stdout.contains("Spelling: Tilde, unless the repository already runs CSpell"));
    assert!(stdout.contains("github-actions"));
}

#[test]
fn preset_dry_run_detects_every_supported_ecosystem_without_writing() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join(".github/workflows")).unwrap();
    fs::write(
        temp.path().join("package.json"),
        r#"{"packageManager":"pnpm@11.0.0"}"#,
    )
    .unwrap();
    fs::write(temp.path().join("app.ts"), "export const value = 1\n").unwrap();
    fs::write(temp.path().join("tool.py"), "value = 1\n").unwrap();
    fs::write(temp.path().join("lib.rs"), "pub fn value() {}\n").unwrap();
    fs::write(temp.path().join("App.swift"), "struct App {}\n").unwrap();
    fs::write(temp.path().join("Main.kt"), "class Main\n").unwrap();
    fs::write(temp.path().join("AndroidManifest.xml"), "<manifest />\n").unwrap();
    fs::write(temp.path().join(".github/workflows/ci.yml"), "name: CI\n").unwrap();

    let output = quality(temp.path(), &["preset", "apply", "strict", "--dry-run"]);

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Ecosystems: javascript, python, rust, swift, kotlin, github-actions"));
    assert!(stdout.contains("--- pawl.config.json"));
    assert!(stdout.contains("--- .clippy.toml"));
    assert!(stdout.contains("--- .swiftlint.yml"));
    assert!(stdout.contains("--- detekt.yml"));
    assert!(stdout.contains("--- .github/actionlint.yaml"));
    assert!(stdout.contains("android-lint:"));
    assert!(stdout.contains("pnpm add --save-dev --save-exact"));
    assert!(stdout.contains("@santi020k/pawl-policy@1.2.0"));
    assert!(!temp.path().join("quality.yml").exists());
    assert!(!temp.path().join("pawl.config.json").exists());
}

#[test]
fn preset_dry_run_reports_an_invalid_root_manifest() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("package.json"), "{ invalid").unwrap();
    fs::write(temp.path().join("app.js"), "export const value = 1\n").unwrap();

    let output = quality(
        temp.path(),
        &["preset", "apply", "recommended", "--dry-run"],
    );

    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid JSON"));
    assert!(!temp.path().join("quality.yml").exists());
}

#[test]
fn javascript_presets_run_pawl() {
    for profile in ["minimal", "recommended", "strict"] {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("package.json"),
            r#"{"packageManager":"pnpm@11.0.0"}"#,
        )
        .unwrap();
        fs::write(temp.path().join("app.ts"), "export const value = 1;\n").unwrap();
        let apply = ["preset", "apply", profile, "--only", "javascript"];
        let output = quality(temp.path(), &apply);
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("@biomejs/biome@2.6.12 @santi020k/pawl@1.2.0"));
        assert!(stdout.contains("engine configuration: pnpm exec pawl sync"));

        let policy: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(temp.path().join("pawl.config.json")).unwrap(),
        )
        .unwrap();
        let shared = serde_json::json!(["@santi020k/pawl-policy"]);
        assert_eq!(
            policy.get("extends"),
            (profile == "strict").then_some(&shared)
        );

        let config = fs::read_to_string(temp.path().join("quality.yml")).unwrap();
        assert!(config.contains(&format!("Generated from the `{profile}` preset")));
        let config: serde_json::Value = yaml_serde::from_str(&config).unwrap();
        // The owner chose `minimal`, so the generated policy records why.
        assert_eq!(
            config.get("profile_reason").is_some(),
            profile == "minimal",
            "{config}"
        );
        assert_eq!(config["tasks"]["pawl"]["parser"], "pawl-json");
        assert_eq!(
            config["tasks"]["pawl"]["args"],
            serde_json::json!([
                "--silent", "exec", "pawl", "check", "--ci", "--format", "json"
            ])
        );
        assert_eq!(
            config["hooks"]["pre-commit"]["steps"][0]["name"],
            "Check changed files with Pawl"
        );
        for tool in ["eslint", "prettier"] {
            assert!(config["tools"].get(tool).is_none());
        }
        let extras = profile != "minimal";
        for file in ["knip.json", "tilde.toml"] {
            assert_eq!(temp.path().join(file).exists(), extras, "{profile}: {file}");
        }
        assert!(!temp.path().join("cspell.config.yaml").exists());
        assert_eq!(stdout.contains("@santi020k/tilde@"), extras, "{stdout}");
        assert_eq!(config["tools"]["tilde"]["enabled"] == true, extras);

        // The package manager installs Tilde with the other development tools.
        let setup = quality(temp.path(), &["preset", "setup"]);
        let setup = String::from_utf8_lossy(&setup.stdout);
        assert_eq!(setup.contains("@santi020k/tilde@"), extras, "{setup}");
        assert!(!setup.contains("cargo install"), "{setup}");

        // Installing Pawl must not make the applied preset look outdated.
        fs::write(
            temp.path().join("package.json"),
            r#"{"packageManager":"pnpm@11.0.0","devDependencies":{"@santi020k/pawl":"1.2.0"}}"#,
        )
        .unwrap();
        let repeated = quality(temp.path(), &apply);
        assert!(String::from_utf8_lossy(&repeated.stdout).contains("(0 written"));
    }
}

#[test]
fn presets_replace_the_eslint_files_they_generated_before() {
    let temp = tempfile::tempdir().unwrap();
    let files = [
        ("package.json", "{}\n"),
        ("pawl.config.ts", "export default {}\n"),
        ("eslint.config.mjs", "outdated\n"),
        (
            "quality.yml",
            "version: 1\ntools:\n  eslint: { enabled: true, required: true }\n  biome: { enabled: false, reason: Pawl formats the JavaScript. }\ntasks:\n  pawl: { command: make, args: [pawl] }\n",
        ),
        (
            ".quality-preset.json",
            // The fingerprint of "outdated\n".
            r#"{"schema_version":1,"catalog_version":2,"profile":"minimal","ecosystems":["java-script"],"gate":"auto","managed_files":{"eslint.config.mjs":"fnv1a64:__HASH__"},"dependencies":{}}"#,
        ),
    ];
    for (path, contents) in files {
        let contents = contents.replace("fnv1a64:__HASH__", &fingerprint(b"outdated\n"));
        fs::write(temp.path().join(path), contents).unwrap();
    }
    let diff = quality(temp.path(), &["preset", "diff"]);
    assert!(
        String::from_utf8_lossy(&diff.stdout).contains("D eslint.config.mjs"),
        "{diff:?}"
    );
    let output = quality(temp.path(), &["preset", "update"]);
    assert!(output.status.success(), "{output:?}");
    assert!(!temp.path().join("eslint.config.mjs").exists());
    // The repository wrote its own policy as code, so no second one appears.
    assert!(!temp.path().join("pawl.config.json").exists());
    let config: serde_json::Value =
        yaml_serde::from_str(&fs::read_to_string(temp.path().join("quality.yml")).unwrap())
            .unwrap();
    assert!(config["tools"].get("eslint").is_none());
    assert_eq!(config["tools"]["biome"]["enabled"], false);
    assert_eq!(
        config["tools"]["biome"]["reason"],
        "Pawl formats the JavaScript."
    );
    // Its own task stays too.
    assert_eq!(config["tasks"]["pawl"]["command"], "make");
}

#[test]
fn presets_add_pawl_unless_the_gate_already_runs_it() {
    for (scripts, covered) in [
        (r#"{"check":"eslint . && prettier --check ."}"#, false),
        (r#"{"check":"npm run lint","lint":"pawl check"}"#, true),
    ] {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("package.json"),
            format!(r#"{{"scripts":{scripts}}}"#),
        )
        .unwrap();
        fs::write(temp.path().join("app.ts"), "export const value = 1;\n").unwrap();
        let apply = ["preset", "apply", "minimal", "--only", "javascript"];
        assert!(quality(temp.path(), &apply).status.success());
        let config = fs::read_to_string(temp.path().join("quality.yml")).unwrap();
        let config: serde_json::Value = yaml_serde::from_str(&config).unwrap();
        assert_eq!(
            config["tasks"].get("pawl").is_none(),
            covered,
            "{scripts}: {config}"
        );

        // An earlier preset generated the configuration that these scripts need.
        let path = temp.path().join(".quality-preset.json");
        let metadata = fs::read_to_string(&path).unwrap().replace(
            "\"managed_files\": {",
            "\"managed_files\": {\n    \"eslint.config.mjs\": \"fnv1a64:0\",",
        );
        fs::write(&path, metadata).unwrap();
        let output = quality(temp.path(), &["preset", "update"]);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr)
                .contains("still run eslint: `check` in package.json"),
            !covered,
            "{output:?}"
        );
    }
}

#[test]
fn preset_updates_leave_one_spelling_adapter_when_tilde_arrives() {
    for (file, contents, ecosystem, adapter, config_file) in [
        (
            "package.json",
            r#"{"devDependencies":{"cspell":"10.1.0"}}"#,
            "java-script",
            "cspell",
            "cspell.config.yaml",
        ),
        (
            "tool.py",
            "value = 1\n",
            "python",
            "codespell",
            ".codespellrc",
        ),
        (
            "lib.rs",
            "pub fn value() {}\n",
            "rust",
            "typos",
            "_typos.toml",
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join(file), contents).unwrap();
        // A preset from before Tilde was the default generated this file.
        fs::write(temp.path().join(config_file), "generated\n").unwrap();
        fs::write(
            temp.path().join(".quality-preset.json"),
            format!(
                r#"{{"schema_version":1,"catalog_version":2,"profile":"recommended","ecosystems":["{ecosystem}"],"gate":"auto","managed_files":{{"{config_file}":"{}"}},"dependencies":{{}}}}"#,
                fingerprint(b"generated\n")
            ),
        )
        .unwrap();

        // The repository keeps that adapter, and the preset keeps its file current.
        let output = quality(temp.path(), &["preset", "update"]);
        assert!(output.status.success(), "{output:?}");
        let generated = fs::read_to_string(temp.path().join(config_file)).unwrap();
        assert_ne!(generated, "generated\n", "{adapter}");
        assert!(!temp.path().join("tilde.toml").exists(), "{adapter}");
        let config = fs::read_to_string(temp.path().join("quality.yml")).unwrap();
        let config: serde_json::Value = yaml_serde::from_str(&config).unwrap();
        assert_eq!(config["tools"][adapter]["enabled"], true, "{adapter}");
        assert!(config["tools"].get("tilde").is_none(), "{adapter}");

        fs::write(temp.path().join("tilde.toml"), "words = []\n").unwrap();
        // The second update no longer knows that a preset generated the file.
        for _ in 0..2 {
            let output = quality(temp.path(), &["preset", "update"]);
            assert!(output.status.success(), "{output:?}");
            assert!(!temp.path().join(config_file).exists());
            let config = fs::read_to_string(temp.path().join("quality.yml")).unwrap();
            let config: serde_json::Value = yaml_serde::from_str(&config).unwrap();
            assert_eq!(config["tools"]["tilde"]["enabled"], true);
            assert_eq!(config["tools"][adapter]["enabled"], false, "{adapter}");
            assert_eq!(
                config["tools"][adapter]["reason"],
                "The preset checks spelling with another adapter.",
                "{adapter}"
            );
        }
    }
}

/// The spelling adapters that a dry run enables, from its `quality.yml` preview.
fn spelling_adapters(stdout: &str) -> Vec<&'static str> {
    ["cspell", "codespell", "typos", "tilde"]
        .into_iter()
        .filter(|adapter| stdout.contains(&format!("\n  {adapter}:")))
        .collect()
}

#[test]
fn presets_choose_tilde_for_every_language() {
    for (file, contents, words) in [
        (
            "app.ts",
            "export const value = 1;\n",
            r#"words = ["santi"]"#,
        ),
        ("app.py", "value = 1\n", "words = []"),
        ("lib.rs", "pub fn value() {}\n", "words = []"),
        ("App.swift", "struct App {}\n", "words = []"),
        ("Main.kt", "class Main\n", "words = []"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join(file), contents).unwrap();
        let output = quality(
            temp.path(),
            &["preset", "apply", "recommended", "--dry-run"],
        );
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(spelling_adapters(&stdout), ["tilde"], "{file}");
        // The JavaScript files a preset writes name the @santi020k packages.
        let seed = format!(
            "--- tilde.toml\nlanguages = [\"en\"]\n{words}\n\n[files]\nexclude = [\"coverage/\", \"dist/\", \"target/\"]\n"
        );
        assert!(stdout.contains(&seed), "{file}: {stdout}");
        let javascript = file == "app.ts";
        assert_eq!(stdout.contains("@santi020k/tilde@"), javascript, "{file}");
        assert_eq!(
            stdout.contains(r#""ignoreDependencies": ["@santi020k/tilde"]"#),
            javascript,
            "{file}"
        );
        for generated in ["cspell.config.yaml", ".codespellrc", "_typos.toml"] {
            assert!(!stdout.contains(generated), "{file}: {generated}");
        }
    }

    // Python checks spelling even in the minimal profile; the others leave it out.
    for (file, contents, adapters) in [
        ("app.py", "value = 1\n", &["tilde"][..]),
        ("app.ts", "export const value = 1;\n", &[]),
        ("lib.rs", "pub fn value() {}\n", &[]),
    ] {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join(file), contents).unwrap();
        let output = quality(temp.path(), &["preset", "apply", "minimal", "--dry-run"]);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            spelling_adapters(&String::from_utf8_lossy(&output.stdout)),
            adapters,
            "{file}"
        );
    }
}

#[test]
fn presets_keep_the_spell_checker_a_repository_already_runs() {
    for (files, adapter, generated) in [
        // A repository that configured Tilde keeps its own configuration.
        (
            &[
                ("lib.rs", "pub fn value() {}\n"),
                ("tilde.toml", "words = []\n"),
            ][..],
            "tilde",
            None,
        ),
        (
            &[
                ("app.ts", "export const value = 1;\n"),
                ("cspell.json", "{}\n"),
            ],
            "cspell",
            None,
        ),
        // CSpell without a configuration of its own gets the one presets wrote before.
        (
            &[
                ("app.ts", "export const value = 1;\n"),
                ("package.json", r#"{"devDependencies":{"cspell":"10.1.0"}}"#),
            ],
            "cspell",
            Some("cspell.config.yaml"),
        ),
        (
            &[
                ("app.py", "value = 1\n"),
                ("pyproject.toml", "[tool.codespell]\nskip = \"build\"\n"),
            ],
            "codespell",
            None,
        ),
        (
            &[
                ("lib.rs", "pub fn value() {}\n"),
                ("_typos.toml", "[default]\nextend-ignore-re = []\n"),
            ],
            "typos",
            None,
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        for (path, contents) in files {
            fs::write(temp.path().join(path), contents).unwrap();
        }
        let output = quality(
            temp.path(),
            &["preset", "apply", "recommended", "--dry-run"],
        );
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(spelling_adapters(&stdout), [adapter], "{adapter}: {stdout}");
        for file in [
            "tilde.toml",
            "cspell.config.yaml",
            ".codespellrc",
            "_typos.toml",
        ] {
            assert_eq!(
                stdout.contains(&format!("--- {file}")),
                generated == Some(file),
                "{adapter}: {file}"
            );
        }

        // A configuration the repository wrote itself is never a conflict.
        let applied = quality(temp.path(), &["preset", "apply", "recommended"]);
        assert!(applied.status.success(), "{applied:?}");
        for (path, contents) in files {
            assert_eq!(
                fs::read_to_string(temp.path().join(path)).unwrap(),
                *contents
            );
        }
    }
}

#[test]
fn presets_write_tilde_toml_once_and_leave_it_to_the_repository() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("lib.rs"), "pub fn value() {}\n").unwrap();
    let apply = ["preset", "apply", "recommended", "--only", "rust"];
    assert!(quality(temp.path(), &apply).status.success());
    let metadata = fs::read_to_string(temp.path().join(".quality-preset.json")).unwrap();
    assert!(!metadata.contains("tilde.toml"), "{metadata}");

    // Words that `tilde ignore` adds are the repository's own.
    let words = "languages = [\"en\"]\nwords = [\"Kubernetes\"]\n";
    fs::write(temp.path().join("tilde.toml"), words).unwrap();
    let diff = quality(temp.path(), &["preset", "diff"]);
    assert!(diff.status.success(), "{diff:?}");
    assert!(quality(temp.path(), &["preset", "update"]).status.success());
    assert!(quality(temp.path(), &apply).status.success());
    assert_eq!(
        fs::read_to_string(temp.path().join("tilde.toml")).unwrap(),
        words
    );
}

#[test]
fn preset_apply_is_idempotent_and_refuses_conflicts_before_writing() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("lib.rs"), "pub fn value() {}\n").unwrap();
    fs::write(temp.path().join("rustfmt.toml"), "user_owned = true\n").unwrap();

    let rejected = quality(
        temp.path(),
        &["preset", "apply", "recommended", "--only", "rust"],
    );
    assert_eq!(rejected.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("rustfmt.toml"));
    assert!(!temp.path().join("quality.yml").exists());
    assert!(!temp.path().join(".clippy.toml").exists());
    assert_eq!(
        fs::read_to_string(temp.path().join("rustfmt.toml")).unwrap(),
        "user_owned = true\n"
    );

    let forced = quality(
        temp.path(),
        &[
            "preset",
            "apply",
            "recommended",
            "--only",
            "rust",
            "--force",
        ],
    );
    assert!(forced.status.success());
    assert!(String::from_utf8_lossy(&forced.stdout).contains("5 written, 0 unchanged"));
    let repeated = quality(
        temp.path(),
        &["preset", "apply", "recommended", "--only", "rust"],
    );
    assert!(repeated.status.success());
    // The tilde.toml it wrote belongs to the repository now.
    assert!(String::from_utf8_lossy(&repeated.stdout).contains("0 written, 4 unchanged"));
}

#[test]
fn preset_preserves_an_existing_commit_message_hook() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("package.json"),
        r#"{
            "devDependencies":{"@santi020k/commitprompt":"1.0.0"}
        }"#,
    )
    .unwrap();
    fs::write(temp.path().join("app.js"), "export const value = 1\n").unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\nhooks:\n  commit-msg:\n    steps:\n      - name: Custom policy\n        command: ./custom-commit-check\n        pass_hook_args: true\n",
    )
    .unwrap();

    let output = quality(
        temp.path(),
        &["preset", "apply", "minimal", "--only", "javascript"],
    );

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let config = fs::read_to_string(temp.path().join("quality.yml")).unwrap();
    assert!(config.contains("name: Custom policy"));
    assert!(config.contains("command: ./custom-commit-check"));
    assert!(!config.contains("commitprompt"));
}

#[cfg(unix)]
#[test]
fn preset_install_uses_the_detected_package_manager_and_only_missing_dependencies() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("package.json"),
        r#"{"packageManager":"pnpm@11.0.0","devDependencies":{"@biomejs/biome":"2.6.12"}}"#,
    )
    .unwrap();
    fs::write(temp.path().join("app.js"), "export const value = 1\n").unwrap();
    let pnpm = tools.path().join("pnpm");
    fs::write(
        &pnpm,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >> preset-install-arguments.txt\n",
    )
    .unwrap();
    fs::set_permissions(&pnpm, fs::Permissions::from_mode(0o755)).unwrap();

    let output = quality_with_path(
        temp.path(),
        &[
            "preset",
            "apply",
            "minimal",
            "--only",
            "javascript",
            "--install",
        ],
        tools.path(),
    );

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let arguments = fs::read_to_string(temp.path().join("preset-install-arguments.txt")).unwrap();
    assert!(arguments.contains("add\n--save-dev\n--save-exact\n"));
    assert!(arguments.contains("@santi020k/pawl@1.2.0"));
    assert!(!arguments.contains("@biomejs/biome@"));
    assert!(arguments.ends_with("exec\npawl\nsync\n"));
}

#[test]
fn preset_metadata_enables_diff_and_safe_updates() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("lib.rs"), "pub fn value() {}\n").unwrap();

    let applied = quality(
        temp.path(),
        &["preset", "apply", "recommended", "--only", "rust"],
    );
    assert!(applied.status.success());
    let metadata: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(temp.path().join(".quality-preset.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(metadata["schema_version"], 1);
    assert_eq!(metadata["catalog_version"], 3);
    assert_eq!(
        metadata["$schema"],
        "https://quality.santi020k.com/quality-preset.schema.json"
    );
    assert_eq!(metadata["profile"], "recommended");

    let current = quality(temp.path(), &["preset", "diff"]);
    assert!(current.status.success());
    fs::write(temp.path().join("rustfmt.toml"), "max_width = 77\n").unwrap();

    let changed = quality(temp.path(), &["preset", "diff"]);
    assert_eq!(changed.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&changed.stdout).contains("M rustfmt.toml"));
    let rejected = quality(temp.path(), &["preset", "update"]);
    assert_eq!(rejected.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("user changes"));
    let forced = quality(temp.path(), &["preset", "update", "--force"]);
    assert!(forced.status.success());
    assert!(
        fs::read_to_string(temp.path().join("rustfmt.toml"))
            .unwrap()
            .contains("max_width = 100")
    );
}

#[test]
fn preset_merges_editorconfig_and_quality_configuration() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("Main.kt"), "class Main\n").unwrap();
    fs::write(
        temp.path().join(".editorconfig"),
        "root = true\n\n[*]\ncharset = utf-8\n",
    )
    .unwrap();
    fs::write(
        temp.path().join("quality.yml"),
        "version: 1\noutput: json\ntasks:\n  existing:\n    command: 'true'\n  internal:\n    command: 'true'\n    file_mode: append\nhooks:\n  pre-commit:\n    steps:\n      - command: 'true'\n",
    )
    .unwrap();

    let output = quality(
        temp.path(),
        &["preset", "apply", "recommended", "--only", "kotlin"],
    );

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let editorconfig = fs::read_to_string(temp.path().join(".editorconfig")).unwrap();
    assert!(editorconfig.contains("charset = utf-8"));
    assert!(editorconfig.contains("# quality-preset:start"));
    assert!(editorconfig.contains("max_line_length = 100"));
    let config = fs::read_to_string(temp.path().join("quality.yml")).unwrap();
    assert!(config.contains("output: json"));
    assert!(config.contains("existing:"));
    assert!(config.contains("pre-commit:"));
    assert!(config.contains("internal:"));
    assert!(config.contains("detekt:"));
    assert!(config.contains("ktlint:"));

    let strict = quality(
        temp.path(),
        &["preset", "apply", "strict", "--only", "kotlin", "--force"],
    );
    assert!(strict.status.success());
    let editorconfig = fs::read_to_string(temp.path().join(".editorconfig")).unwrap();
    assert_eq!(editorconfig.matches("# quality-preset:start").count(), 1);
    assert!(editorconfig.contains("charset = utf-8"));
    assert!(editorconfig.contains("max_line_length = 90"));
}

#[test]
fn doctor_reports_preset_compatibility_and_setup_guidance() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("lib.rs"), "pub fn value() {}\n").unwrap();
    assert!(
        quality(
            temp.path(),
            &["preset", "apply", "minimal", "--only", "rust"]
        )
        .status
        .success()
    );

    let doctor = quality(temp.path(), &["doctor", "--format", "json"]);
    let report: serde_json::Value = serde_json::from_slice(&doctor.stdout).unwrap();
    assert_eq!(report["preset"]["profile"], "minimal");
    assert_eq!(report["preset"]["state"], "current");

    let setup = quality(temp.path(), &["preset", "setup"]);
    assert!(setup.status.success());
    assert!(String::from_utf8_lossy(&setup.stdout).contains("rustup component add rustfmt clippy"));

    let metadata_path = temp.path().join(".quality-preset.json");
    let mut metadata: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&metadata_path).unwrap()).unwrap();
    fs::create_dir(temp.path().join("stale")).unwrap();
    for index in 0..51 {
        let path = format!("stale/issue-{index:02}");
        fs::write(temp.path().join(&path), "stale\n").unwrap();
        metadata["managed_files"][path] = serde_json::json!("outdated");
    }
    fs::write(
        &metadata_path,
        format!("{}\n", serde_json::to_string_pretty(&metadata).unwrap()),
    )
    .unwrap();

    let bounded = quality(temp.path(), &["doctor", "--format", "agent"]);
    assert!(bounded.status.success());
    let stdout = String::from_utf8_lossy(&bounded.stdout);
    assert_eq!(stdout.matches("- D stale/issue-").count(), 50);
    assert!(stdout.contains("additional preset issues omitted"));
}

#[test]
fn changing_profiles_removes_only_untouched_stale_generated_files() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("package.json"), "{}\n").unwrap();
    fs::write(temp.path().join("app.js"), "export const value = 1\n").unwrap();
    assert!(
        quality(
            temp.path(),
            &["preset", "apply", "recommended", "--only", "javascript",]
        )
        .status
        .success()
    );
    assert!(temp.path().join("knip.json").exists());

    let minimal = quality(
        temp.path(),
        &["preset", "apply", "minimal", "--only", "javascript"],
    );
    assert!(minimal.status.success());
    assert!(!temp.path().join("knip.json").exists());
}

#[test]
fn doctor_and_update_reject_a_newer_preset_catalog() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("lib.rs"), "pub fn value() {}\n").unwrap();
    assert!(
        quality(
            temp.path(),
            &["preset", "apply", "minimal", "--only", "rust"]
        )
        .status
        .success()
    );
    let metadata_path = temp.path().join(".quality-preset.json");
    let mut metadata: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&metadata_path).unwrap()).unwrap();
    metadata["catalog_version"] = serde_json::json!(4);
    fs::write(
        &metadata_path,
        format!("{}\n", serde_json::to_string_pretty(&metadata).unwrap()),
    )
    .unwrap();

    let doctor = quality(temp.path(), &["doctor", "--format", "json"]);
    let report: serde_json::Value = serde_json::from_slice(&doctor.stdout).unwrap();
    assert_eq!(report["preset"]["state"], "incompatible");

    let updated = quality(temp.path(), &["preset", "update"]);
    assert_eq!(updated.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&updated.stderr).contains("upgrade quality"));
}

#[cfg(unix)]
#[test]
fn preset_setup_install_executes_supported_native_steps() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("lib.rs"), "pub fn value() {}\n").unwrap();
    assert!(
        quality(
            temp.path(),
            &["preset", "apply", "minimal", "--only", "rust"]
        )
        .status
        .success()
    );
    let rustup = tools.path().join("rustup");
    fs::write(
        &rustup,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > native-setup-arguments.txt\n",
    )
    .unwrap();
    fs::set_permissions(&rustup, fs::Permissions::from_mode(0o755)).unwrap();

    let setup = quality_with_path(temp.path(), &["preset", "setup", "--install"], tools.path());

    assert!(setup.status.success());
    assert_eq!(
        fs::read_to_string(temp.path().join("native-setup-arguments.txt")).unwrap(),
        "component\nadd\nrustfmt\nclippy\n"
    );
}

/// The fingerprint that preset metadata records for a generated file.
fn fingerprint(contents: &[u8]) -> String {
    let hash = contents
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |value, byte| {
            (value ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
        });
    format!("fnv1a64:{hash:016x}")
}
