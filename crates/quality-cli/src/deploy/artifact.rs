//! A trusted job output binds the exact file set to the workflow run.
//! Neither the digest nor the identity comes from the downloaded archive.
use std::collections::BTreeMap;
use std::env;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::cli::ArtifactOperation;

fn digest(root: &Path, dir: &Path, require: &[PathBuf]) -> Result<String> {
    let revision = env::var("GITHUB_SHA").context("missing GITHUB_SHA")?;
    let run = env::var("GITHUB_RUN_ID").context("missing GITHUB_RUN_ID")?;
    ensure!(
        revision.len() == 40
            && revision.bytes().all(|c| c.is_ascii_hexdigit())
            && run.bytes().all(|c| c.is_ascii_digit())
            && !run.starts_with('0')
            && !run.is_empty(),
        "invalid Git revision or workflow run ID"
    );
    let mut site = root.to_owned();
    ensure!(
        !dir.as_os_str().is_empty(),
        "expected an artifact directory"
    );
    for part in dir.components() {
        ensure!(
            matches!(part, Component::Normal(_)),
            "expected a relative artifact directory"
        );
        site.push(part);
        ensure!(
            site.symlink_metadata()?.is_dir(),
            "expected an artifact directory without links"
        );
    }
    let mut files = BTreeMap::new();
    let mut buffer = [0; 8192];
    for entry in WalkDir::new(&site).follow_root_links(false) {
        let entry = entry?;
        if entry.file_type().is_dir() {
            continue;
        }
        ensure!(
            entry.file_type().is_file(),
            "unsupported artifact entry {}",
            entry.path().display()
        );
        let relative = entry.path().strip_prefix(&site)?;
        let mut hasher = Sha256::new();
        let mut file = File::open(entry.path())?;
        loop {
            match file.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => hasher.update(&buffer[..n]),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        }
        let path = relative
            .to_str()
            .context("artifact paths must be UTF-8")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        files.insert(path, super::digest_hex(&hasher.finalize())?);
    }
    for path in std::iter::once(Path::new("index.html")).chain(require.iter().map(PathBuf::as_path))
    {
        ensure!(
            files.contains_key(path.to_str().context("required paths must be UTF-8")?),
            "missing artifact file {}",
            path.display()
        );
    }
    let manifest = serde_json::to_vec(&(revision, run, files))?;
    super::digest_hex(&Sha256::digest(manifest))
}

pub fn run(
    root: &Path,
    operation: ArtifactOperation,
    dir: &Path,
    require: &[PathBuf],
) -> Result<bool> {
    let phase = match operation {
        ArtifactOperation::Create => "artifact-create",
        ArtifactOperation::Verify => "artifact-verify",
    };
    super::timing::measure(phase, "site", || {
        let actual = digest(root, dir, require)?;
        match operation {
            ArtifactOperation::Create => {
                let path = env::var_os("GITHUB_OUTPUT").context("missing GITHUB_OUTPUT")?;
                let mut out = OpenOptions::new().create(true).append(true).open(path)?;
                writeln!(out, "digest={actual}")?;
            }
            ArtifactOperation::Verify => {
                let expected = env::var("QUALITY_ARTIFACT_DIGEST")
                    .context("missing trusted QUALITY_ARTIFACT_DIGEST job output")?;
                ensure!(
                    actual == expected,
                    "artifact does not match the trusted build, revision and workflow run"
                );
            }
        }
        println!("Artifact {phase} passed for {}", dir.display());
        Ok(true)
    })
}
