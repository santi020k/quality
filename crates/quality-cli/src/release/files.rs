//! Repository files read once and written together.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Edits held in memory until all of them are known to be valid, so a wrong
/// entry leaves every file untouched.
pub struct Files<'a> {
    root: &'a Path,
    contents: BTreeMap<PathBuf, Entry>,
}

struct Entry {
    shown: PathBuf,
    text: String,
    changed: bool,
}

impl<'a> Files<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self {
            root,
            contents: BTreeMap::new(),
        }
    }

    /// Resolves links so a configured path cannot read or write outside the repository.
    fn resolve(&self, path: &Path) -> Result<PathBuf> {
        let resolved = self
            .root
            .join(path)
            .canonicalize()
            .with_context(|| format!("could not read {}", path.display()))?;
        if !resolved.starts_with(self.root) {
            anyhow::bail!(
                "release path `{}` resolves outside the repository",
                path.display()
            );
        }
        Ok(resolved)
    }

    fn key(&self, path: &Path) -> Result<PathBuf> {
        if self.root.join(path).exists() {
            return self.resolve(path);
        }
        // A new file is addressed through its directory, which must exist.
        let name = path
            .file_name()
            .with_context(|| format!("release path `{}` has no file name", path.display()))?;
        let parent = path.parent().unwrap_or_else(|| Path::new(""));
        Ok(self.resolve(parent)?.join(name))
    }

    pub fn read(&mut self, path: &Path) -> Result<&str> {
        self.read_optional(path)?
            .with_context(|| format!("could not read {}", path.display()))
    }

    pub fn read_optional(&mut self, path: &Path) -> Result<Option<&str>> {
        let key = self.key(path)?;
        if !self.contents.contains_key(&key) {
            if !key.exists() {
                return Ok(None);
            }
            let text = fs::read_to_string(&key)
                .with_context(|| format!("could not read {}", path.display()))?;
            self.contents.insert(
                key.clone(),
                Entry {
                    shown: path.to_owned(),
                    text,
                    changed: false,
                },
            );
        }
        Ok(self.contents.get(&key).map(|entry| entry.text.as_str()))
    }

    pub fn write(&mut self, path: &Path, text: String) -> Result<()> {
        let changed = self.read_optional(path)? != Some(text.as_str());
        let key = self.key(path)?;
        let entry = self.contents.entry(key).or_insert_with(|| Entry {
            shown: path.to_owned(),
            text: String::new(),
            changed: false,
        });
        entry.text = text;
        entry.changed |= changed;
        Ok(())
    }

    /// The changed files, as they were named in the configuration.
    pub fn changed(&self) -> Vec<&Path> {
        let mut changed: Vec<&Path> = self
            .contents
            .values()
            .filter(|entry| entry.changed)
            .map(|entry| entry.shown.as_path())
            .collect();
        changed.sort();
        changed
    }

    pub fn save(&self) -> Result<()> {
        for (path, entry) in &self.contents {
            if entry.changed {
                crate::atomic::write(path, entry.text.as_bytes())?;
            }
        }
        Ok(())
    }
}
