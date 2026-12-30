use std::process::{Command, Output};

// Fixture processes must not inherit the repository or recursion guard of a
// parent Git/Quality hook. Tests can still set an explicit override afterwards.
pub fn isolated_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    for variable in [
        "QUALITY_LOCAL_CI",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
        // A hook launcher's marks, which decide whether an unconfigured hook is skipped.
        "GIT_EXEC_PATH",
        "QUALITY_HOOK",
        // Quality keeps a developer's Pawl format; fixtures test its default.
        "PAWL_FORMAT",
        // A developer's pinned-version choices and a parent's hand-over mark.
        "QUALITY_PIN_RESOLUTION",
        "QUALITY_PIN_BINARY",
        "QUALITY_PIN_DELEGATED",
    ] {
        command.env_remove(variable);
    }
    // A person's run, whatever coding agent runs the tests.
    command.env("QUALITY_AGENT", "0");
    // Pinned binaries that a developer keeps must not answer a fixture's pin.
    command.env("QUALITY_HOME", empty_quality_home());
    command
}

/// A per-user Quality folder that holds no versions.
pub fn empty_quality_home() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("empty-quality-home")
}

/// Whether the binary under test enforces Quality 6: a 6.x build, or the preview the test run
/// opts into with `QUALITY_PREVIEW_V6=1`.
pub fn quality_6() -> bool {
    env!("CARGO_PKG_VERSION_MAJOR")
        .parse::<u64>()
        .is_ok_and(|major| major >= 6)
        || std::env::var_os("QUALITY_PREVIEW_V6").is_some_and(|value| value == "1")
}

pub fn quality(root: &std::path::Path, args: &[&str]) -> Output {
    isolated_command(env!("CARGO_BIN_EXE_quality"))
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .expect("quality should execute")
}

#[cfg(unix)]
pub fn quality_with_path(root: &std::path::Path, args: &[&str], path: &std::path::Path) -> Output {
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let joined = std::env::join_paths(
        std::iter::once(path.to_path_buf()).chain(std::env::split_paths(&inherited)),
    )
    .unwrap();
    isolated_command(env!("CARGO_BIN_EXE_quality"))
        .arg("--root")
        .arg(root)
        .args(args)
        .env("PATH", joined)
        .output()
        .expect("quality should execute")
}

pub fn git(root: &std::path::Path, args: &[&str]) {
    let output = isolated_command("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {}: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
}

pub fn initialize_git(root: &std::path::Path) {
    git(root, &["init", "--quiet"]);
    git(root, &["config", "user.email", "quality@example.test"]);
    git(root, &["config", "user.name", "Quality Tests"]);
}

pub fn assert_matches_published_schema(value: &serde_json::Value, schema_text: &str) {
    let schema: serde_json::Value = serde_json::from_str(schema_text).unwrap();
    assert_matches_schema_node(value, &schema, &schema, "$");
}

fn assert_matches_schema_node(
    value: &serde_json::Value,
    schema: &serde_json::Value,
    root: &serde_json::Value,
    location: &str,
) {
    if let Some(reference) = schema.get("$ref").and_then(serde_json::Value::as_str) {
        let pointer = reference
            .strip_prefix('#')
            .expect("test schemas only use local references");
        let target = root
            .pointer(pointer)
            .unwrap_or_else(|| panic!("missing schema reference {reference}"));
        assert_matches_schema_node(value, target, root, location);
        return;
    }
    if let Some(expected) = schema.get("const") {
        assert_eq!(value, expected, "schema const mismatch at {location}");
    }
    if let Some(values) = schema.get("enum").and_then(serde_json::Value::as_array) {
        assert!(values.contains(value), "schema enum mismatch at {location}");
    }
    if let Some(expected_type) = schema.get("type") {
        let types = expected_type
            .as_array()
            .map(|values| values.iter().collect::<Vec<_>>())
            .unwrap_or_else(|| vec![expected_type]);
        assert!(
            types.iter().any(|kind| schema_type_matches(value, kind)),
            "schema type mismatch at {location}: {value}"
        );
    }
    if let (Some(number), Some(minimum)) = (
        value.as_f64(),
        schema.get("minimum").and_then(serde_json::Value::as_f64),
    ) {
        assert!(number >= minimum, "schema minimum mismatch at {location}");
    }
    if let (Some(text), Some(pattern)) = (
        value.as_str(),
        schema.get("pattern").and_then(serde_json::Value::as_str),
    ) {
        let pattern = regex::Regex::new(pattern).expect("supported report schema pattern");
        assert!(
            pattern.is_match(text),
            "schema pattern mismatch at {location}"
        );
    }
    if let Some(object) = value.as_object() {
        let properties = schema
            .get("properties")
            .and_then(serde_json::Value::as_object);
        if let Some(required) = schema.get("required").and_then(serde_json::Value::as_array) {
            for key in required.iter().filter_map(serde_json::Value::as_str) {
                assert!(
                    object.contains_key(key),
                    "missing required field {location}.{key}"
                );
            }
        }
        for (key, child) in object {
            if let Some(child_schema) = properties.and_then(|properties| properties.get(key)) {
                assert_matches_schema_node(child, child_schema, root, &format!("{location}.{key}"));
            } else if schema.get("additionalProperties") == Some(&serde_json::Value::Bool(false)) {
                panic!("unexpected field {location}.{key}");
            } else if let Some(additional) = schema
                .get("additionalProperties")
                .filter(|value| value.is_object())
            {
                assert_matches_schema_node(child, additional, root, &format!("{location}.{key}"));
            }
        }
    }
    if let Some(values) = value.as_array() {
        if let Some(minimum) = schema.get("minItems").and_then(serde_json::Value::as_u64) {
            assert!(
                values.len() as u64 >= minimum,
                "schema minItems mismatch at {location}"
            );
        }
        if let Some(items) = schema.get("items").filter(|items| items.is_object()) {
            for (index, child) in values.iter().enumerate() {
                assert_matches_schema_node(child, items, root, &format!("{location}[{index}]"));
            }
        }
    }
}

#[test]
#[should_panic(expected = "schema minimum mismatch")]
fn schema_assertions_reject_values_below_the_minimum() {
    assert_matches_published_schema(&serde_json::json!(0), r#"{"type":"integer","minimum":1}"#);
}

#[test]
#[should_panic(expected = "schema minItems mismatch")]
fn schema_assertions_reject_too_few_array_items_without_an_items_schema() {
    assert_matches_published_schema(&serde_json::json!([]), r#"{"type":"array","minItems":1}"#);
}

#[test]
#[should_panic(expected = "schema pattern mismatch")]
fn schema_assertions_reject_invalid_history_identifiers() {
    assert_matches_published_schema(
        &serde_json::json!("run-invalid"),
        r#"{"type":"string","pattern":"^run-[0-9]+(?:-[0-9]{4})?$"}"#,
    );
}

fn schema_type_matches(value: &serde_json::Value, expected: &serde_json::Value) -> bool {
    match expected.as_str() {
        Some("array") => value.is_array(),
        Some("boolean") => value.is_boolean(),
        Some("integer") => value.as_i64().is_some() || value.as_u64().is_some(),
        Some("null") => value.is_null(),
        Some("number") => value.is_number(),
        Some("object") => value.is_object(),
        Some("string") => value.is_string(),
        _ => false,
    }
}
