//! Key a filtered, frozen pnpm tool installation by the actual resolution graph.
//! Reject local dependencies: their untracked content is not in the lockfile.
use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::Lockfile;

pub(crate) fn key(root: &Path, importer: &str, dependency: &str) -> Result<String> {
    let contents = std::fs::read_to_string(root.join("pnpm-lock.yaml"))?;
    let lock = Lockfile::parse(&contents).context("expected a pnpm v9 lockfile with importers")?;
    let mut hash = lock.digest(importer, dependency)?;
    for path in [
        "pnpm-workspace.yaml",
        ".pnpmfile.cjs",
        ".npmrc",
        ".node-version",
        ".nvmrc",
    ] {
        let file = root.join(path);
        if file.try_exists()? {
            let bytes = std::fs::read(file)?;
            hash.update(path);
            hash.update(Sha256::digest(bytes));
        }
    }
    let manifest: Value = serde_json::from_slice(&std::fs::read(root.join("package.json"))?)?;
    hash.update(serde_json::to_vec(&(
        &manifest["packageManager"],
        &manifest["pnpm"],
    ))?);
    crate::deploy::digest_hex(&hash.finalize())
}

const SECTIONS: [&str; 3] = ["dependencies", "devDependencies", "optionalDependencies"];
impl Lockfile {
    fn digest(&self, importer: &str, dependency: &str) -> Result<Sha256> {
        let doc = &self.document;
        let project = &doc["importers"][importer];
        let entry = SECTIONS
            .iter()
            .find_map(|s| project[*s].get(dependency))
            .with_context(|| {
                format!("missing direct dependency {dependency} in importer {importer}")
            })?;
        let version = entry["version"]
            .as_str()
            .context("missing locked version")?;
        let mut queue = vec![self.key(dependency, version)];
        let mut graph = BTreeMap::new();
        while let Some(key) = queue.pop() {
            if graph.contains_key(&key) {
                continue;
            }
            let plain = key.split('(').next().unwrap_or(&key);
            let resolution = &doc["packages"][plain];
            ensure!(
                resolution["resolution"]["integrity"].is_string(),
                "missing registry integrity for {plain}"
            );
            let snapshot = &doc["snapshots"][&key];
            ensure!(snapshot.is_object(), "missing snapshot for {key}");
            for section in ["dependencies", "optionalDependencies"] {
                if let Some(edges) = snapshot.get(section) {
                    for (name, value) in
                        edges.as_object().context("invalid snapshot dependencies")?
                    {
                        queue.push(
                            self.key(name, value.as_str().context("invalid dependency version")?),
                        );
                    }
                }
            }
            graph.insert(key, (resolution, snapshot));
        }
        let mut h = Sha256::new();
        h.update(b"quality-pnpm-tool-v1");
        h.update(serde_json::to_vec(&(
            &self.common,
            importer,
            dependency,
            entry,
            graph,
            &doc["overrides"],
            &doc["patchedDependencies"],
        ))?);
        Ok(h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const LOCK: &str = "lockfileVersion: '9.0'
importers:
  .:
    devDependencies:
      worker: {version: '1'}
packages:
  worker@1: {resolution: {integrity: one}}
  sub@2: {resolution: {integrity: two}}
  misc@1: {resolution: {integrity: other}}
snapshots:
  worker@1: {optionalDependencies: {sub: '2'}}
  sub@2: {}
";
    #[test]
    fn includes_optional_resolutions_but_not_unrelated_entries() {
        let hash = |text: &str| {
            Lockfile::parse(text)
                .unwrap()
                .digest(".", "worker")
                .map(|h| h.finalize())
        };
        assert_eq!(
            hash(LOCK).unwrap(),
            hash(&LOCK.replace("other", "else")).unwrap()
        );
        assert_ne!(
            hash(LOCK).unwrap(),
            hash(&LOCK.replace("two", "changed")).unwrap()
        );
        assert!(hash(&LOCK.replace("sub: '2'", "sub: link:../sub")).is_err());
        assert!(
            Lockfile::parse(LOCK)
                .unwrap()
                .digest(".", "missing")
                .is_err()
        );
    }
}
