//! Which packages a pnpm-lock.yaml change reaches.
//!
//! One lockfile covers the whole workspace, so treating it as a single input would
//! redeploy everything for every dependency update.

pub(super) mod cache;

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

pub struct Lockfile {
    document: Value,
    /// Everything except the workspace's own packages: the format, the settings, and the
    /// package manager that pnpm records in a document of its own.
    common: Vec<Value>,
}

impl Lockfile {
    /// `None` when this is not a layout that Quality can compare package by package.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.replace("\r\n", "\n");
        let mut documents = Vec::new();
        for part in text.split("\n---\n") {
            let part = part.strip_prefix("---\n").unwrap_or(part);
            if !part.trim().is_empty() {
                documents.push(yaml_serde::from_str::<Value>(part).ok()?);
            }
        }
        let document = documents.pop()?;
        let version = document.get("lockfileVersion")?.clone();
        if !version.as_str()?.starts_with("9.") || !document.get("importers")?.is_object() {
            return None;
        }
        let mut common = documents;
        common.push(version);
        common.push(document.get("settings").cloned().unwrap_or_default());
        Some(Self { document, common })
    }

    pub fn same_settings(&self, other: &Self) -> bool {
        self.common == other.common
    }

    /// Every external package that a workspace directory installs, directly or not, with
    /// what identifies its content.
    pub fn installed(&self, directory: &str) -> BTreeMap<String, Value> {
        let mut found = BTreeMap::new();
        let mut pending: Vec<String> = Vec::new();
        let importer = &self.document["importers"][directory];
        for section in ["dependencies", "devDependencies", "optionalDependencies"] {
            for (name, entry) in entries(&importer[section]) {
                if let Some(version) = entry["version"].as_str() {
                    // A workspace package is followed through the workspace instead.
                    if !version.starts_with("link:") {
                        pending.push(self.key(name, version));
                    }
                }
            }
        }
        let mut seen = BTreeSet::new();
        while let Some(key) = pending.pop() {
            if !seen.insert(key.clone()) {
                continue;
            }
            // Peers are part of the snapshot key, and only the plain version has a resolution.
            let plain = key.split('(').next().unwrap_or(&key);
            found.insert(key.clone(), self.document["packages"][plain].clone());
            for section in ["dependencies", "optionalDependencies"] {
                for (name, version) in entries(&self.document["snapshots"][&key][section]) {
                    if let Some(version) = version.as_str() {
                        pending.push(self.key(name, version));
                    }
                }
            }
        }
        found
    }

    /// An alias is recorded with the real package's full key instead of a version.
    fn key(&self, name: &str, version: &str) -> String {
        if self.document["snapshots"].get(version).is_some() {
            version.to_owned()
        } else {
            format!("{name}@{version}")
        }
    }
}

fn entries(value: &Value) -> impl Iterator<Item = (&String, &Value)> {
    value.as_object().into_iter().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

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
      ui:
        specifier: workspace:*
        version: link:../../packages/ui

  apps/web:
    dependencies:
      next:
        specifier: ^16.0.0
        version: 16.0.0(react@19.0.0)
      old-react:
        specifier: npm:react@18.0.0
        version: react@18.0.0

packages:

  hono@4.0.0:
    resolution: {integrity: sha512-hono}

  next@16.0.0:
    resolution: {integrity: sha512-next}

  react@18.0.0:
    resolution: {integrity: sha512-react18}

  react@19.0.0:
    resolution: {integrity: sha512-react19}

snapshots:

  hono@4.0.0: {}

  next@16.0.0(react@19.0.0):
    dependencies:
      react: 19.0.0

  react@18.0.0: {}

  react@19.0.0: {}
";

    #[test]
    fn follows_peers_aliases_and_transitive_packages() {
        let lock = Lockfile::parse(LOCK).unwrap();
        let names = |directory| lock.installed(directory).into_keys().collect::<Vec<_>>();
        assert_eq!(names("apps/api"), ["hono@4.0.0"]);
        assert_eq!(
            names("apps/web"),
            ["next@16.0.0(react@19.0.0)", "react@18.0.0", "react@19.0.0"]
        );
        assert!(names("apps/missing").is_empty());
    }

    #[test]
    fn a_transitive_update_reaches_only_its_consumers() {
        let before = Lockfile::parse(LOCK).unwrap();
        let after = Lockfile::parse(&LOCK.replace("sha512-react19", "sha512-patched")).unwrap();
        assert!(before.same_settings(&after));
        assert_eq!(before.installed("apps/api"), after.installed("apps/api"));
        assert_ne!(before.installed("apps/web"), after.installed("apps/web"));
    }

    #[test]
    fn reads_the_document_after_the_package_manager() {
        let with = |pnpm| {
            Lockfile::parse(&format!(
                "---\nlockfileVersion: '9.0'\npackageManagerDependencies:\n  pnpm: {pnpm}\n\n---\n{LOCK}"
            ))
            .unwrap()
        };
        assert_eq!(with("11.0.0").installed("apps/api").len(), 1);
        assert!(!with("11.0.0").same_settings(&with("11.1.0")));
    }

    #[test]
    fn refuses_layouts_it_does_not_know() {
        for text in [
            "",
            "lockfileVersion: '6.0'\nimporters: {}",
            "[",
            "lockfileVersion: '9.0'",
        ] {
            assert!(Lockfile::parse(text).is_none(), "{text}");
        }
    }
}
