//! `quality config`: the effective configuration, and a shorter quality.yml built on a preset.
//! Neither command writes a file.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use yaml_serde::Value;

use crate::cli::{CiOutputFormat, ConfigCommand};
use crate::commands::display_path;
use crate::config::Config;

pub(crate) fn run(root: &Path, command: ConfigCommand) -> Result<bool> {
    match command {
        ConfigCommand::Show { format } => show(root, format)?,
        ConfigCommand::Simplify { extends, compact } => {
            simplify(root, extends.as_deref(), compact)?
        }
    }
    Ok(true)
}

/// Where the inherited settings come from, for people reading the output.
fn origin(inherited: &crate::extends::Inherited) -> String {
    match &inherited.source {
        Some(source) => source.display().to_string(),
        None => "bundled with Quality".to_owned(),
    }
}

fn show(root: &Path, format: CiOutputFormat) -> Result<()> {
    let project = crate::project::Project::discover(root)?;
    let mut config = crate::workflow::resolve(&project, false)?;
    config.hooks = crate::workflow::hooks(root)?.hooks;
    config.extends = None;
    let mut value = serde_json::to_value(&config)?;
    // The cache policy is left out when it is the default; show it anyway.
    if let Some(object) = value.as_object_mut() {
        object
            .entry("cache")
            .or_insert(serde_json::to_value(&config.cache)?);
    }
    match format {
        CiOutputFormat::Json => {
            let extends = config.inherited.as_ref().map(|inherited| {
                serde_json::json!({
                    "preset": inherited.reference,
                    "source": inherited.source.as_ref().map(|source| source.display().to_string()),
                })
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "schema_version": 1,
                    "ok": true,
                    "extends": extends,
                    "config": value,
                }))?
            );
        }
        CiOutputFormat::Pretty => {
            print!(
                "{}",
                yaml_serde::to_string(&value).context("could not serialize configuration")?
            );
        }
    }
    Ok(())
}

/// The loaded configuration as JSON, without `extends` itself, for comparing two layouts.
fn meaning(mut config: Config) -> Result<serde_json::Value> {
    config.extends = None;
    Ok(serde_json::to_value(&config)?)
}

fn simplify(root: &Path, requested: Option<&str>, compact: bool) -> Result<()> {
    let path = root.join("quality.yml");
    let text = fs::read_to_string(&path)
        .with_context(|| format!("could not read {}", display_path(&path)))?;
    let original = Config::from_text(&text, &path)
        .context("quality.yml must load before it can be simplified")?;
    // Reuse the existing comment-aware migration for Pawl, Astro Doctor, OG and hooks.
    let migration = crate::ecosystem_presets::migrate_text(&text, &path)?;
    let text = migration.text;
    let mut local: Value = yaml_serde::from_str(&text).context("invalid YAML in quality.yml")?;
    if compact {
        crate::compact::expand(&mut local)?;
        crate::ecosystem_presets::shorten_hooks(&mut local, &original, migration.skipped);
    }
    anyhow::ensure!(
        local.is_mapping(),
        "quality.yml must be a mapping of settings"
    );
    let written = crate::extends::reference(&local)?;
    if let (Some(requested), Some(written)) = (requested, written.as_deref())
        && requested != written
        && !(crate::extends::is_bundled(requested) && crate::extends::is_bundled(written))
    {
        bail!(
            "quality.yml already extends `{written}`; simplify against it, or change `extends` by hand first"
        );
    }
    let inherited = requested
        .or(written.as_deref())
        .map(|name| crate::extends::load(root, name))
        .transpose()?;
    let mut base = yaml_serde::to_value(Config::default())?;
    if let Some(policy) = &inherited {
        crate::extends::merge(&mut base, policy.base.clone());
    }
    let version = local
        .get("version")
        .cloned()
        .unwrap_or(Value::Number(1.into()));
    let candidate = crate::extends::with_header(
        crate::extends::subtract(&local, &base),
        version,
        inherited.as_ref().map(|preset| preset.reference.as_str()),
    );
    let reference = inherited.as_ref().map_or_else(
        || "the default policy".to_owned(),
        |preset| format!("extends: {}", preset.reference),
    );
    let header: String = text
        .lines()
        .take_while(|line| line.starts_with('#'))
        .flat_map(|line| [line, "\n"])
        .collect();
    let candidate = if compact {
        let preview = crate::compact_preview::render(candidate, &base)?;
        eprintln!("Compact preview replaces formatting and keeps only the header comments.");
        format!("{header}{preview}")
    } else {
        preserve_layout(&text, &candidate)?.unwrap_or(format!(
            "{header}{}",
            yaml_serde::to_string(&candidate).context("could not serialize configuration")?
        ))
    };
    let expected = meaning(original)?;
    let actual = meaning(
        Config::from_text(&candidate, &path)
            .with_context(|| format!("`{reference}` is not compatible with quality.yml"))?,
    )?;
    if actual != expected {
        let mut paths = Vec::new();
        crate::extends::differences(&expected, &actual, "", &mut paths);
        bail!(
            "`{reference}` would change {}; quality.yml was not simplified. Keep these settings in quality.yml, or choose another preset",
            paths.join(", ")
        );
    }
    print!("{candidate}");
    eprintln!(
        "Preview only; nothing was written. Settings equal to `{reference}` ({}) were left out, and the result loads to the same configuration. Review comments and formatting before adoption.",
        inherited
            .as_ref()
            .map_or_else(|| "built in".to_owned(), origin)
    );
    Ok(())
}

/// Drop redundant block entries without reformatting unrelated commands, lists or
/// comments. For flow mappings and other complex YAML, fall back to serialization.
fn preserve_layout(text: &str, target: &Value) -> Result<Option<String>> {
    let mut output = String::new();
    let mut parents: Vec<(usize, &Value)> = Vec::new();
    let mut skip = None;
    let mut header = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            if skip.is_some_and(|level| indent > level) {
                continue;
            }
            skip = None;
            while parents.last().is_some_and(|(level, _)| *level >= indent) {
                parents.pop();
            }
            if indent == 0 && !header {
                let fields = crate::extends::with_header(
                    None,
                    target["version"].clone(),
                    target["extends"].as_str(),
                );
                output.push_str(&yaml_serde::to_string(&fields)?);
                header = true;
            }
            let parent = parents.last().map_or(target, |(_, value)| *value);
            if let Some((key, _)) = trimmed.split_once(':')
                && let Some(mapping) = parent.as_mapping()
            {
                let key = key.trim_matches(['\'', '"']);
                let Some(value) = mapping.get(key) else {
                    skip = Some(indent);
                    continue;
                };
                if indent == 0 && matches!(key, "version" | "extends") {
                    continue;
                }
                parents.push((indent, value));
            }
        }
        output.push_str(line);
        output.push('\n');
    }
    Ok((yaml_serde::from_str::<Value>(&output).ok().as_ref() == Some(target)).then_some(output))
}
