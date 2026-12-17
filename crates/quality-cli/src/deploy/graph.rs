//! The workspace packages and how they depend on each other.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::Result;
use serde_json::Value;

const DEPENDENCY_FIELDS: [&str; 4] = [
    "dependencies",
    "devDependencies",
    "optionalDependencies",
    "peerDependencies",
];

#[derive(Debug, Default)]
pub struct Workspace {
    pub members: BTreeMap<String, Member>,
}

#[derive(Debug, Default)]
pub struct Member {
    /// With `/` separators. Empty for the repository root.
    pub directory: String,
    pub has_deploy_script: bool,
    dependencies: BTreeSet<String>,
}

impl Workspace {
    pub fn load(root: &Path) -> Result<Self> {
        let mut members: BTreeMap<String, Member> = BTreeMap::new();
        for manifest in crate::release::workspace_manifests(root)? {
            let Some(name) = manifest.value.get("name").and_then(Value::as_str) else {
                continue;
            };
            if !manifest.included {
                continue;
            }
            let member = Member {
                directory: manifest.directory,
                has_deploy_script: manifest.value.pointer("/scripts/deploy").is_some(),
                dependencies: DEPENDENCY_FIELDS
                    .iter()
                    .filter_map(|field| manifest.value.get(*field)?.as_object())
                    .flat_map(|entries| entries.keys().cloned())
                    .collect(),
            };
            if let Some(other) = members.insert(name.to_owned(), member) {
                anyhow::bail!(
                    "two workspace packages are named `{name}`; one is in {}",
                    other.directory
                );
            }
        }
        // Every dependency on a workspace name counts, whatever its version range says.
        let names: BTreeSet<String> = members.keys().cloned().collect();
        for (name, member) in &mut members {
            member
                .dependencies
                .retain(|dependency| dependency != name && names.contains(dependency));
        }
        Ok(Self { members })
    }

    pub fn dependencies(&self, package: &str) -> impl Iterator<Item = &String> {
        self.members
            .get(package)
            .into_iter()
            .flat_map(|member| &member.dependencies)
    }

    /// The packages and everything they depend on inside the workspace.
    pub fn closure(&self, packages: impl IntoIterator<Item = String>) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        let mut pending: Vec<String> = packages.into_iter().collect();
        while let Some(package) = pending.pop() {
            if self.members.contains_key(&package) && found.insert(package.clone()) {
                pending.extend(self.dependencies(&package).cloned());
            }
        }
        found
    }
}
