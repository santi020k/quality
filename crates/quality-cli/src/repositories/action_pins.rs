use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;
use yaml_serde::Value;

#[derive(Debug, Serialize, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct ActionPin {
    pub workflow: String,
    pub action: String,
    pub current_ref: String,
    pub needs_update: bool,
}

pub(super) fn inspect(root: &Path, target: &str) -> Result<BTreeSet<ActionPin>> {
    let mut pins = BTreeSet::new();
    let directory = root.join(".github/workflows");
    let files = match fs::read_dir(&directory) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(pins),
        result => result.with_context(|| format!("could not read {}", directory.display()))?,
    };
    let mut paths = Vec::new();
    for file in files {
        let file = file?;
        let path = file.path();
        if matches!(
            path.extension().and_then(|ext| ext.to_str()),
            Some("yml" | "yaml")
        ) && !file.file_type()?.is_dir()
        {
            paths.push(path);
        }
    }
    paths.sort();
    for path in paths {
        let text = fs::read_to_string(&path)
            .with_context(|| format!("could not read {}", path.display()))?;
        let doc: Value = yaml_serde::from_str(&text)
            .with_context(|| format!("invalid workflow in {}", path.display()))?;
        let workflow = format!(
            ".github/workflows/{}",
            path.file_name().unwrap_or_default().to_string_lossy()
        );
        let Some(jobs) = doc["jobs"].as_mapping() else {
            continue;
        };
        for job in jobs.values() {
            let steps = job["steps"].as_sequence().into_iter().flatten();
            let references = std::iter::once(job)
                .chain(steps)
                .filter_map(|node| node["uses"].as_str().and_then(quality_reference));
            for (action, current_ref) in references {
                pins.insert(ActionPin {
                    workflow: workflow.clone(),
                    action: action.to_owned(),
                    current_ref: current_ref.to_owned(),
                    needs_update: !target.eq_ignore_ascii_case(current_ref),
                });
            }
        }
    }
    Ok(pins)
}

fn quality_reference(value: &str) -> Option<(&str, &str)> {
    let (action, current_ref) = value.split_once('@')?;
    let mut components = action.split('/');
    (components.next()?.eq_ignore_ascii_case("santi020k")
        && components.next()?.eq_ignore_ascii_case("quality")
        && !current_ref.is_empty())
    .then_some((action, current_ref))
}
