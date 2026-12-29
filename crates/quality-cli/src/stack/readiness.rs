//! The exact Quality versions in `quality-readiness.json`, which a release compares with CI.
//!
//! Only a `tools` entry named `quality` with `"compare": "exact"` and a string `version` names
//! a version to keep current. A file that cannot be read that way is left for a person.

use serde::Deserialize;
use serde_json::Value;

use super::numbers;

pub(super) const FILE: &str = "quality-readiness.json";

/// What the stack reads from `quality-readiness.json`.
#[derive(Debug, Default, Eq, PartialEq)]
pub(super) struct Readiness {
    pub(super) pins: Vec<Pin>,
    /// Why the versions could not be read, such as invalid JSON or two `quality` entries.
    pub(super) problem: Option<String>,
}

/// One exact Quality version and the JSON pointer of the string that holds it.
#[derive(Debug, Eq, PartialEq)]
pub(super) struct Pin {
    pub(super) pointer: String,
    pub(super) version: String,
}

impl Readiness {
    /// `None` when the repository has no such file.
    pub(super) fn parse(text: Option<&str>) -> Self {
        match text.map(pins) {
            None => Self::default(),
            Some(Ok(pins)) => Self {
                pins,
                problem: None,
            },
            Some(Err(problem)) => Self {
                pins: Vec::new(),
                problem: Some(problem),
            },
        }
    }
}

fn document(text: &str) -> Option<Value> {
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

// Read only the fields we can edit. Struct deserialization also rejects
// duplicate keys in these fields rather than silently picking a version.
#[derive(Deserialize)]
struct Policy {
    #[serde(default)]
    tools: Vec<Tool>,
}

#[derive(Deserialize)]
struct Tool {
    name: String,
    compare: Option<String>,
    version: Option<String>,
}

fn pins(text: &str) -> Result<Vec<Pin>, String> {
    let text = text.trim_start_matches('\u{feff}');
    let invalid = |error| format!("Cannot read {FILE}: {error}");
    let list = text.trim_start().starts_with('[');
    let policies: Vec<Policy> = if list {
        serde_json::from_str(text).map_err(invalid)?
    } else {
        vec![serde_json::from_str(text).map_err(invalid)?]
    };
    let mut pins = Vec::new();
    for (index, policy) in policies.into_iter().enumerate() {
        let prefix = if list {
            format!("/{index}")
        } else {
            String::new()
        };
        let mut tools = policy
            .tools
            .into_iter()
            .enumerate()
            .filter(|(_, tool)| tool.name == "quality");
        let Some((position, tool)) = tools.next() else {
            continue;
        };
        if tools.next().is_some() {
            return Err(format!(
                "{FILE} lists quality more than once in {prefix}/tools"
            ));
        }
        if tool.compare.as_deref() == Some("exact")
            && let Some(version) = tool.version
        {
            if numbers(&version).is_none() {
                return Err(format!(
                    "{FILE} needs an exact Quality version at {prefix}/tools/{position}"
                ));
            }
            pins.push(Pin {
                pointer: format!("{prefix}/tools/{position}/version"),
                version,
            });
        }
    }
    Ok(pins)
}

/// The release that an exact pin stands for: `5.1` and `v5` are `5.1.0` and `v5.0.0`, and
/// `5+local` is `5.0.0+local`. Prereleases are kept as written.
pub(super) fn exact(version: &str) -> String {
    match numbers(version) {
        Some((parts, false)) if parts.len() < 3 => {
            let (release, build) = version
                .split_once('+')
                .map_or((version, None), |(release, build)| (release, Some(build)));
            let mut full = release.to_owned();
            for _ in parts.len()..3 {
                full.push_str(".0");
            }
            if let Some(build) = build {
                full.push('+');
                full.push_str(build);
            }
            full
        }
        _ => version.to_owned(),
    }
}

/// The text with one pin set to `next`. `None` when the pin is no longer there, or when the
/// change would read differently anywhere else, such as in a file with a repeated key.
pub(super) fn set(text: &str, pin: &Pin, next: &str) -> Option<String> {
    let mut expected = document(text)?;
    let value = expected.pointer_mut(&pin.pointer)?;
    if value.as_str() != Some(pin.version.as_str()) {
        return None;
    }
    *value = Value::String(next.to_owned());
    let updated = crate::release::replace_pointer(text, &pin.pointer, next).ok()?;
    (document(&updated)? == expected).then_some(updated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin(pointer: &str, version: &str) -> Pin {
        Pin {
            pointer: pointer.to_owned(),
            version: version.to_owned(),
        }
    }

    #[test]
    fn only_exact_quality_entries_are_pins() {
        let single = r#"{
  "schema_version": 1,
  "tools": [
    { "name": "node", "version": "22", "compare": "exact" },
    { "name": "quality", "version": "5.1.0", "compare": "exact" }
  ]
}"#;
        assert_eq!(
            Readiness::parse(Some(single)).pins,
            [pin("/tools/1/version", "5.1.0")]
        );
        let list = r#"[
  { "tools": [{ "name": "quality", "version": "5.0.0", "compare": "minor" }] },
  { "jobs": [] },
  { "tools": [{ "name": "quality", "compare": "exact" }] },
  { "tools": [{ "compare": "exact", "name": "quality", "version": "v5.1" }] }
]"#;
        assert_eq!(
            Readiness::parse(Some(list)),
            Readiness {
                pins: vec![pin("/3/tools/0/version", "v5.1")],
                problem: None
            }
        );
        assert_eq!(Readiness::parse(None), Readiness::default());
    }

    #[test]
    fn unclear_files_are_left_for_a_person() {
        for text in [
            "{",
            "\"5.1.0\"",
            "[1]",
            r#"{ "tools": {} }"#,
            r#"{"tools":[{"name":"quality","compare":"exact","version":"^5.0.0"}]}"#,
            r#"{"tools":[{"name":"quality","compare":"exact","version":"4","version":"5"}]}"#,
            r#"{ "tools": [{ "name": "quality", "compare": 1, "version": "5.1.0" }] }"#,
            r#"{ "tools": [{ "name": "quality", "compare": "exact", "version": 5 }] }"#,
            r#"{ "tools": [{ "name": "quality" }, { "name": "quality", "compare": "exact", "version": "5.1.0" }] }"#,
        ] {
            let readiness = Readiness::parse(Some(text));
            assert!(readiness.pins.is_empty(), "{text}");
            assert!(readiness.problem.is_some(), "{text}");
        }
    }

    #[test]
    fn a_short_exact_pin_names_a_full_release() {
        assert_eq!(exact("5.1"), "5.1.0");
        assert_eq!(exact("v5"), "v5.0.0");
        assert_eq!(exact("5.1.0"), "5.1.0");
        assert_eq!(exact("5.1-rc.1"), "5.1-rc.1");
        assert_eq!(exact("5+local"), "5.0.0+local");
        assert_eq!(exact("v5.1+build"), "v5.1.0+build");
        assert_eq!(exact("5.1.0+build"), "5.1.0+build");
        assert_eq!(exact("5.1-rc.1+build"), "5.1-rc.1+build");
        assert_eq!(exact("latest"), "latest");
    }

    #[test]
    fn a_pin_changes_in_place() {
        let text = "\u{feff}[\r\n\t{ \"tools\": [ {\"name\":\"quality\",\"compare\":\"exact\",\"version\":\"5.1.0\"} ], \"note\": \"5.1.0\" }\r\n]\r\n";
        let target = pin("/0/tools/0/version", "5.1.0");
        assert_eq!(
            set(text, &target, "5.2.0").unwrap(),
            text.replacen("\"version\":\"5.1.0\"", "\"version\":\"5.2.0\"", 1)
        );
        // A value that changed since it was read, or a pointer that is gone, is not replaced.
        assert_eq!(
            set(text, &pin("/0/tools/0/version", "5.0.0"), "5.2.0"),
            None
        );
        assert_eq!(
            set(text, &pin("/1/tools/0/version", "5.1.0"), "5.2.0"),
            None
        );
    }
}
