//! Finding and replacing one version string without reformatting its file.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use super::VERSION_PLACEHOLDER;

const DEFAULT_POINTER: &str = "/version";
/// What `{version}` stands for in a pattern. It stops before the punctuation
/// that follows a version in prose.
const VERSION_GROUP: &str = r"([0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?)";

/// One version string inside a JSON or text file.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VersionLocation {
    pub file: PathBuf,
    /// JSON Pointer to the version. Defaults to `/version`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pointer: Option<String>,
    /// Regular expression with `{version}`, or one capture group, for the version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pattern: Option<String>,
    /// Update every match of `pattern` instead of requiring exactly one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    every: bool,
}

impl VersionLocation {
    pub fn json(file: PathBuf) -> Self {
        Self {
            file,
            pointer: None,
            pattern: None,
            every: false,
        }
    }

    pub fn pattern(file: PathBuf, pattern: &str) -> Self {
        Self {
            pattern: Some(pattern.to_owned()),
            ..Self::json(file)
        }
    }

    pub fn validate(&self) -> Result<()> {
        validate_path(&self.file)?;
        if self.pointer.is_some() && self.pattern.is_some() {
            anyhow::bail!(
                "release entry for `{}` must use either `pointer` or `pattern`, not both",
                self.file.display()
            );
        }
        if self.every && self.pattern.is_none() {
            anyhow::bail!(
                "release entry for `{}` needs a `pattern` to use `every`",
                self.file.display()
            );
        }
        if let Some(pointer) = self
            .pointer
            .as_ref()
            .filter(|pointer| !pointer.starts_with('/'))
        {
            anyhow::bail!(
                "release pointer `{pointer}` for `{}` must start with `/`",
                self.file.display()
            );
        }
        if let Some(pattern) = &self.pattern {
            self.compile(pattern)?;
        }
        Ok(())
    }

    fn compile(&self, pattern: &str) -> Result<Regex> {
        let expression = RegexBuilder::new(&pattern.replace(VERSION_PLACEHOLDER, VERSION_GROUP))
            .multi_line(true)
            .crlf(true)
            .build()
            .with_context(|| format!("invalid release pattern for `{}`", self.file.display()))?;
        if expression.captures_len() != 2 {
            anyhow::bail!(
                "release pattern for `{}` must have one `{{version}}` or one capture group",
                self.file.display()
            );
        }
        Ok(expression)
    }

    /// Every version this entry points at, in file order. There is always one.
    fn find(&self, text: &str) -> Result<Vec<Found>> {
        match &self.pattern {
            Some(pattern) => self.find_pattern(text, pattern),
            None => find_pointer(text, self.pointer.as_deref().unwrap_or(DEFAULT_POINTER))
                .map(|found| vec![found])
                .with_context(|| {
                    format!("could not read the version from {}", self.file.display())
                }),
        }
    }

    fn find_pattern(&self, text: &str, pattern: &str) -> Result<Vec<Found>> {
        let expression = self.compile(pattern)?;
        let found = expression
            .captures_iter(text)
            .map(|captures| {
                let version = captures.get(1).with_context(|| {
                    format!(
                        "release pattern for `{}` matched without capturing a version",
                        self.file.display()
                    )
                })?;
                Ok(Found {
                    value: version.as_str().to_owned(),
                    range: version.range(),
                    quoted: false,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        if found.is_empty() || (found.len() > 1 && !self.every) {
            anyhow::bail!(
                "release pattern for `{}` must match {}, but matched {} times",
                self.file.display(),
                if self.every {
                    "at least once"
                } else {
                    "exactly once"
                },
                found.len()
            );
        }
        Ok(found)
    }

    /// The single version that a package is released from.
    pub fn read(&self, text: &str) -> Result<String> {
        self.find(text)?
            .into_iter()
            .next()
            .map(|found| found.value)
            .with_context(|| format!("no version in {}", self.file.display()))
    }

    /// The first version that differs from the expected one.
    pub fn mismatch(&self, text: &str, version: &str) -> Result<Option<String>> {
        Ok(self
            .find(text)?
            .into_iter()
            .map(|found| found.value)
            .find(|value| value != version))
    }

    /// Replaces only the characters of the version itself.
    pub fn replace(&self, text: &str, version: &str) -> Result<String> {
        let mut updated = text.to_owned();
        // Later matches first, so the remaining ranges stay valid.
        for found in self.find(text)?.iter().rev() {
            found.replace(&mut updated, version)?;
        }
        Ok(updated)
    }
}

/// A version and the bytes that hold it.
#[derive(Debug)]
struct Found {
    value: String,
    range: Range<usize>,
    /// The range is a complete JSON string, including its quotes.
    quoted: bool,
}

impl Found {
    fn replace(&self, text: &mut String, version: &str) -> Result<()> {
        let replacement = if self.quoted {
            serde_json::to_string(version)?
        } else {
            version.to_owned()
        };
        text.replace_range(self.range.clone(), &replacement);
        Ok(())
    }
}

/// Replaces one JSON string and leaves the rest of the document as it was.
pub fn replace_pointer(text: &str, pointer: &str, value: &str) -> Result<String> {
    let mut updated = text.to_owned();
    find_pointer(text, pointer)?.replace(&mut updated, value)?;
    Ok(updated)
}

pub fn validate_path(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty()
        || !path
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
    {
        anyhow::bail!(
            "release path `{}` must be relative and stay inside the repository",
            path.display()
        );
    }
    Ok(())
}

/// Locates a JSON string without rewriting the document, so its formatting
/// and key order survive a replacement.
fn find_pointer(text: &str, pointer: &str) -> Result<Found> {
    let mut current: &RawValue =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).context("invalid JSON")?;
    for token in pointer.split('/').skip(1) {
        let token = token.replace("~1", "/").replace("~0", "~");
        let next = match current.get().as_bytes().first() {
            Some(b'{') => {
                serde_json::from_str::<HashMap<String, &RawValue>>(current.get())?.remove(&token)
            }
            Some(b'[') => match token.parse::<usize>() {
                Ok(index) => serde_json::from_str::<Vec<&RawValue>>(current.get())?
                    .get(index)
                    .copied(),
                Err(_) => None,
            },
            _ => None,
        };
        current = next.with_context(|| format!("no value at JSON pointer `{pointer}`"))?;
    }
    let value = serde_json::from_str(current.get())
        .with_context(|| format!("the value at JSON pointer `{pointer}` is not a string"))?;
    // `RawValue` borrows from `text`, so the distance between them is its offset.
    let start = current.get().as_ptr() as usize - text.as_ptr() as usize;
    Ok(Found {
        value,
        range: start..start + current.get().len(),
        quoted: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn location(yaml: &str) -> VersionLocation {
        yaml_serde::from_str(yaml).unwrap()
    }

    #[test]
    fn replaces_only_the_pointed_json_string() {
        let text = "\u{feff}{\n\t\"z\": {\"version\": \"9.9.9\"},\n\t\"version\" : \"1.0.0\",\n\t\"list\": [{\"v/1\": \"1.0.0\"}]\n}\n";
        let root = location("{file: a.json}");
        assert_eq!(root.read(text).unwrap(), "1.0.0");
        assert_eq!(
            root.replace(text, "1.1.0").unwrap(),
            text.replace("\"version\" : \"1.0.0\"", "\"version\" : \"1.1.0\"")
        );
        assert!(
            replace_pointer(text, "/list/0/v~11", "2.0.0")
                .unwrap()
                .contains("{\"v/1\": \"2.0.0\"}")
        );
    }

    #[test]
    fn rejects_missing_and_non_string_json_values() {
        for pointer in ["/missing", "/version/major", "/list/x", "/number"] {
            assert!(
                find_pointer(
                    r#"{"version":"1.0.0","list":["1.0.0"],"number":1}"#,
                    pointer
                )
                .is_err(),
                "{pointer}"
            );
        }
    }

    #[test]
    fn patterns_match_whole_lines_once_with_any_line_ending() {
        let cargo = location("{file: Cargo.toml, pattern: '^version = \"([^\"]+)\"$'}");
        let text = "[package]\r\nversion = \"1.0.0\"\r\nrust-version = \"1.85\"\r\n";
        assert_eq!(
            cargo.replace(text, "1.1.0").unwrap(),
            text.replace("1.0.0", "1.1.0")
        );
        assert!(cargo.read("[package]\n").is_err());
        let twice = "version = \"1.0.0\"\nversion = \"1.0.0\"\n";
        assert!(cargo.read(twice).is_err());
    }

    #[test]
    fn every_updates_all_matches_and_reports_a_stale_one() {
        let docs = location("{file: README.md, pattern: 'quality@v{version}', every: true}");
        let text = "use quality@v1.0.0 here\nand quality@v0.9.10-rc.1.\n";
        assert_eq!(
            docs.mismatch(text, "1.0.0").unwrap().as_deref(),
            Some("0.9.10-rc.1")
        );
        let updated = docs.replace(text, "10.0.0").unwrap();
        assert_eq!(updated, "use quality@v10.0.0 here\nand quality@v10.0.0.\n");
        assert_eq!(docs.mismatch(&updated, "10.0.0").unwrap(), None);
        assert!(docs.replace("none", "1.0.0").is_err());

        // Build metadata is part of the version, so replacing it again changes nothing.
        let built = docs.replace(text, "1.0.0+build.1").unwrap();
        assert_eq!(docs.mismatch(&built, "1.0.0+build.1").unwrap(), None);
        assert_eq!(docs.replace(&built, "1.0.0+build.1").unwrap(), built);
    }
}
