//! Change files: one Markdown note per user-visible change, in the Changesets format.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::semver::Level;

#[derive(Clone, Debug)]
pub struct Change {
    /// Path relative to the repository root.
    pub file: PathBuf,
    pub packages: BTreeMap<String, Level>,
    pub summary: String,
}

impl Change {
    pub fn parse(file: PathBuf, text: &str) -> Result<Self> {
        let invalid = || format!("{} is not a valid change file", file.display());
        let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
        let rest = text
            .trim_start()
            .strip_prefix("---\n")
            .context("it must start with a `---` line")
            .with_context(invalid)?;
        let (header, summary) = if let Some(summary) = rest.strip_prefix("---") {
            ("", summary)
        } else {
            rest.split_once("\n---")
                .context("the `---` header is not closed")
                .with_context(invalid)?
        };
        let packages = yaml_serde::from_str::<Option<BTreeMap<String, Level>>>(header)
            .context("the header must map packages to major, minor, patch, or none")
            .with_context(invalid)?
            .unwrap_or_default();
        let summary = summary.trim().to_owned();
        if summary.is_empty() && packages.values().any(|level| *level != Level::None) {
            return Err(anyhow::anyhow!(
                "describe the change for the people who will read the release notes"
            ))
            .with_context(invalid);
        }
        Ok(Self {
            file,
            packages,
            summary,
        })
    }

    pub fn render(packages: &BTreeMap<String, Level>, summary: &str) -> Result<String> {
        let mut text = "---\n".to_owned();
        for (name, level) in packages {
            let level = format!("{level:?}").to_lowercase();
            text.push_str(&format!("{}: {level}\n", serde_json::to_string(name)?));
        }
        text.push_str("---\n");
        if !summary.is_empty() {
            text.push_str(&format!("\n{}\n", summary.trim()));
        }
        Ok(text)
    }
}

/// Reads every pending change in file-name order. A missing directory has none.
pub fn read(root: &Path, directory: &Path) -> Result<Vec<Change>> {
    let absolute = root.join(directory);
    if !absolute.exists() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(&absolute)
        .with_context(|| format!("could not read {}", directory.display()))?
    {
        let name = entry
            .with_context(|| format!("could not read {}", directory.display()))?
            .file_name();
        let name = name.to_string_lossy().into_owned();
        if name
            .strip_suffix(".md")
            .is_some_and(|id| !id.eq_ignore_ascii_case("readme"))
        {
            files.push(directory.join(name));
        }
    }
    files.sort();
    files
        .into_iter()
        .map(|file| {
            let text = fs::read_to_string(root.join(&file))
                .with_context(|| format!("could not read {}", file.display()))?;
            Change::parse(file, &text)
        })
        .collect()
}

/// A file name made from the first words of the note, so it is stable and readable.
pub fn file_name(root: &Path, directory: &Path, summary: &str) -> PathBuf {
    let words: Vec<String> = summary
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(6)
        .map(str::to_lowercase)
        .collect();
    let stem = if words.is_empty() {
        "no-release".to_owned()
    } else {
        words.join("-")
    };
    let mut candidate = directory.join(format!("{stem}.md"));
    let mut suffix = 2;
    while root.join(&candidate).exists() {
        candidate = directory.join(format!("{stem}-{suffix}.md"));
        suffix += 1;
    }
    candidate
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Change> {
        Change::parse(PathBuf::from(".changeset/a.md"), text)
    }

    #[test]
    fn reads_changesets_files() {
        let change = parse(
            "---\r\n\"@scope/a\": minor\r\nb: none\r\n---\r\n\r\nAdd it.\r\n\r\n---\r\nMore\r\n",
        )
        .unwrap();
        assert_eq!(change.packages["@scope/a"], Level::Minor);
        assert_eq!(change.packages["b"], Level::None);
        assert_eq!(change.summary, "Add it.\n\n---\nMore");
        for empty in ["---\n---\n", "---\n\n---\n\nInternal only\n"] {
            assert!(parse(empty).unwrap().packages.is_empty());
        }
    }

    #[test]
    fn rejects_unclear_files() {
        for text in [
            "No header",
            "---\na: patch\n",
            "---\na: patch\n---\n\n",
            "---\na: huge\n---\n\nText\n",
            "---\n- a\n---\n\nText\n",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn rendered_files_can_be_read_again() {
        let packages = BTreeMap::from([("@scope/a".to_owned(), Level::Major)]);
        let text = Change::render(&packages, "Drop it.\n").unwrap();
        assert_eq!(text, "---\n\"@scope/a\": major\n---\n\nDrop it.\n");
        assert_eq!(parse(&text).unwrap().packages, packages);
    }
}
