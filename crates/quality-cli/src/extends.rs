//! Merge one trusted policy from Quality, the repository, or an installed package.
//! Mappings merge recursively. Each local list replaces its inherited list.

use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use yaml_serde::{Mapping, Value};

use crate::config::Legacy;

/// A preset is configuration, so anything larger is not one.
const MAX_BYTES: u64 = 1024 * 1024;

/// The preset that a loaded quality.yml builds on.
#[derive(Clone, Debug)]
pub(crate) struct Inherited {
    /// What `extends` says, such as `@santi020k/way`.
    pub reference: String,
    /// The preset file, relative to the repository.
    pub source: Option<PathBuf>,
    /// The verified preset file without links, relative to the canonical
    /// repository, for cache keys. pnpm links `source`'s package directory.
    pub cached: Option<PathBuf>,
    /// The preset's settings as written, without `version`.
    pub base: Value,
}

fn key(name: &str) -> Value {
    Value::String(name.to_owned())
}

/// What `extends` names in quality.yml, if anything.
pub(crate) fn reference(local: &Value) -> Result<Option<String>> {
    match local
        .as_mapping()
        .and_then(|mapping| mapping.get("extends"))
    {
        None => Ok(None),
        Some(Value::String(reference)) if !reference.trim().is_empty() => {
            Ok(Some(reference.clone()))
        }
        Some(_) => bail!(
            "`extends` must name one preset such as `@santi020k/way`, `@team/quality-preset` or a repository-relative .yml file"
        ),
    }
}

/// quality.yml with its preset merged underneath, and the preset, when it names one.
pub(crate) fn resolve(root: &Path, local: Value) -> Result<(Value, Option<Inherited>)> {
    resolve_with(root, local, Legacy::Reject)
}

/// [`resolve`] with an explicit policy for the removed Way aliases.
pub(crate) fn resolve_with(
    root: &Path,
    mut local: Value,
    legacy: Legacy,
) -> Result<(Value, Option<Inherited>)> {
    crate::compact::expand(&mut local)?;
    let Some(reference) = reference(&local)? else {
        return Ok((local, None));
    };
    let inherited = load_with(root, &reference, legacy)?;
    let mut merged = inherited.base.clone();
    merge_policy(&mut merged, local);
    Ok((merged, Some(inherited)))
}

/// [`merge`] for a whole quality.yml. A local `enabled: true`, `check: true` or `required: true`
/// without its own `reason` that leaves an inherited task or tool with no exception, or a local
/// `profile` other than `minimal` without its own `profile_reason`, removes the exception the
/// preset's reason documented, so that reason no longer applies.
pub(crate) fn merge_policy(base: &mut Value, local: Value) {
    const EXCEPTIONS: [&str; 3] = ["enabled", "check", "required"];
    let mut overridden = Vec::new();
    for section in ["tasks", "tools"] {
        let entries = local.get(section).and_then(Value::as_mapping);
        for (id, entry) in entries.into_iter().flatten() {
            let restores = EXCEPTIONS
                .iter()
                .any(|key| entry.get(*key) == Some(&Value::Bool(true)));
            if restores && entry.get("reason").is_none() {
                overridden.push((section, id.clone()));
            }
        }
    }
    let profile = local.get("profile").is_some() && local.get("profile_reason").is_none();
    merge(base, local);
    for (section, id) in overridden {
        let entry = base
            .get_mut(section)
            .and_then(|entries| entries.get_mut(&id));
        if let Some(entry) = entry.and_then(Value::as_mapping_mut) {
            let exception = EXCEPTIONS
                .iter()
                .any(|key| entry.get(*key) == Some(&Value::Bool(false)));
            if !exception {
                entry.shift_remove("reason");
            }
        }
    }
    let minimal = base.get("profile").and_then(Value::as_str) == Some("minimal");
    if profile
        && !minimal
        && let Some(policy) = base.as_mapping_mut()
    {
        policy.shift_remove("profile_reason");
    }
}

/// The canonical name of the bundled Way v1 policy that `quality migrate` writes.
pub(crate) const CANONICAL_WAY: &str = "@santi020k/way@1";

/// Original spellings of the bundled Way v1 policy. Quality 6 rejects them during normal use. They never resolve to a repository file or an installed package.
pub(crate) const LEGACY_WAY_ALIASES: [&str; 3] = ["santi020k", "santi020k@1", "npm:@santi020k/way"];

/// Names for the bundled Way v1 policy, including the original aliases.
pub(crate) fn is_bundled(reference: &str) -> bool {
    matches!(reference, "@santi020k/way" | CANONICAL_WAY) || is_legacy_alias(reference)
}

/// Whether `reference` is a removed alias of the bundled Way v1 policy.
pub(crate) fn is_legacy_alias(reference: &str) -> bool {
    LEGACY_WAY_ALIASES.contains(&reference)
}

/// The error for a Way alias under Quality 6. It names the replacement and never falls back to
/// a repository preset or an installed package with a similar name.
pub(crate) fn alias_error(reference: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "`extends: {reference}` is a removed alias of the bundled Way v1 policy. Write `extends: \"{CANONICAL_WAY}\"` (or `@santi020k/way`) to keep the same checks, or run `quality migrate --write`; Quality does not resolve the old name to another preset."
    )
}

/// Accept only package names. Reject paths, versions, URLs and executable entry points.
pub(crate) fn package(reference: &str) -> Result<Option<&str>> {
    if is_bundled(reference) {
        return Ok(None);
    }
    let name = match reference.strip_prefix("npm:") {
        Some(name) => name,
        // Preserve repository YAML paths, including those under a directory such as @team/.
        None if reference.starts_with('@')
            && !reference.ends_with(".yml")
            && !reference.ends_with(".yaml") =>
        {
            reference
        }
        None => return Ok(None),
    };
    let valid = |part: &str| {
        !part.is_empty()
            && !part.starts_with(['.', '_'])
            && !part.ends_with('.')
            && part.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_')
            })
    };
    let valid_name = match name.strip_prefix('@') {
        Some(scoped) => scoped
            .split_once('/')
            .is_some_and(|(scope, id)| valid(scope) && valid(id)),
        None => valid(name),
    };
    ensure!(
        name.len() <= 214 && valid_name,
        "expected @scope/package, npm:@scope/package or npm:package, got {reference}"
    );
    Ok(Some(name))
}

/// A preview may switch spellings, but must keep the same source.
pub(crate) fn same_preset(left: &str, right: &str) -> Result<bool> {
    if left == right || (is_bundled(left) && is_bundled(right)) {
        return Ok(true);
    }
    Ok(matches!((package(left)?, package(right)?), (Some(a), Some(b)) if a == b))
}

/// Reads and checks the preset that `reference` names. A removed Way alias is rejected.
pub(crate) fn load(root: &Path, reference: &str) -> Result<Inherited> {
    load_with(root, reference, Legacy::Reject)
}

/// [`load`] with an explicit policy for the removed Way aliases. `quality migrate` and reads of
/// historical revisions use [`Legacy::Accept`], so old input can still be converted.
pub(crate) fn load_with(root: &Path, reference: &str, legacy: Legacy) -> Result<Inherited> {
    if is_legacy_alias(reference) && legacy == Legacy::Reject {
        return Err(alias_error(reference));
    }
    let installed = package(reference)?;
    let (source, cached, text) = match reference {
        name if is_bundled(name) => (
            None,
            None,
            include_str!("../templates/santi020k-v1.yml").to_owned(),
        ),
        _ => {
            let root = fs::canonicalize(root)?;
            let relative = match installed {
                Some(name) => PathBuf::from("node_modules").join(name).join("quality.yml"),
                None => locate(reference)?,
            };
            let path = root.join(&relative);
            let file = fs::canonicalize(&path)
                .with_context(|| format!("cannot load preset {}", relative.display()))?;
            if let Some(name) = installed {
                // pnpm links the package directory into its local virtual store.
                // Never follow a linked policy file or resolve outside this installation.
                let modules = root.join("node_modules");
                let directory = fs::canonicalize(modules.join(name))?;
                ensure!(
                    directory.starts_with(&modules)
                        && directory != modules
                        && file == directory.join("quality.yml")
                        && !path.is_symlink(),
                    "installed preset must be a regular quality.yml inside this repository's node_modules"
                );
            } else {
                ensure!(
                    file == path && file.starts_with(&root),
                    "preset must be an unlinked file within the repository"
                );
            }
            ensure!(
                file != root.join("quality.yml"),
                "quality.yml cannot extend itself"
            );
            let metadata = fs::metadata(&file)?;
            ensure!(
                metadata.is_file() && metadata.len() <= MAX_BYTES,
                "expected a YAML file up to {MAX_BYTES} bytes"
            );
            let cached = file.strip_prefix(&root)?.to_path_buf();
            (Some(relative), Some(cached), fs::read_to_string(file)?)
        }
    };
    let shown = reference;
    let mut base: Value =
        yaml_serde::from_str(&text).with_context(|| format!("invalid YAML in {shown}"))?;
    let Some(mapping) = base.as_mapping_mut() else {
        bail!("{shown} must be a mapping of quality.yml settings");
    };
    ensure!(
        !mapping.contains_key("extends"),
        "{shown} has its own `extends`; a preset cannot extend another preset"
    );
    ensure!(
        !mapping.contains_key("custom"),
        "{shown} uses the removed `custom` section. Define preset checks under `tasks`."
    );
    ensure!(
        installed.is_none() || !mapping.contains_key("deploy"),
        "keep deploy settings in the repository so Quality can compare them across Git revisions"
    );
    match mapping.remove("version") {
        None => {}
        Some(version) if version.as_u64() == Some(1) => {}
        Some(_) => bail!("{shown} declares an unsupported version; expected 1"),
    }
    crate::compact::expand(&mut base)?;
    Ok(Inherited {
        reference: reference.to_owned(),
        source,
        cached,
        base,
    })
}

pub(crate) fn locate(reference: &str) -> Result<PathBuf> {
    let path = if reference
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        PathBuf::from("quality-presets").join(format!("{reference}.yml"))
    } else {
        PathBuf::from(reference.strip_prefix("./").unwrap_or(reference))
    };
    ensure!(
        !reference.is_empty()
            && !reference.contains([':', '\\', '*', '?', '[', ']'])
            && matches!(
                path.extension().and_then(|s| s.to_str()),
                Some("yml" | "yaml")
            )
            && path.components().all(
                |c| matches!(c, Component::Normal(name) if name != "node_modules" && name != ".git")
            ),
        "expected a preset name or a repository-relative YAML path, got {reference}"
    );
    Ok(path)
}

/// Merges `local` over `base`: mappings key by key, every other value replaced.
pub(crate) fn merge(base: &mut Value, local: Value) {
    match local {
        Value::Mapping(local) => {
            if base.as_mapping().is_none() {
                *base = Value::Mapping(Mapping::new());
            }
            if let Some(base) = base.as_mapping_mut() {
                for (name, value) in local {
                    match base.get_mut(&name) {
                        Some(existing) => merge(existing, value),
                        None => {
                            base.insert(name, value);
                        }
                    }
                }
            }
        }
        other => *base = other,
    }
}

/// What `full` sets beyond `base`, or `None` when `base` already gives all of it.
/// Mappings are compared key by key; any other value is kept whole unless it is equal.
pub(crate) fn subtract(full: &Value, base: &Value) -> Option<Value> {
    if full == base {
        return None;
    }
    let (Some(full), Some(base)) = (full.as_mapping(), base.as_mapping()) else {
        return Some(full.clone());
    };
    let mut layer = Mapping::new();
    for (name, value) in full {
        let kept = match base.get(name) {
            Some(inherited) => subtract(value, inherited),
            None => Some(value.clone()),
        };
        if let Some(kept) = kept {
            layer.insert(name.clone(), kept);
        }
    }
    (!layer.is_empty()).then_some(Value::Mapping(layer))
}

/// A quality.yml mapping that starts with `version` and `extends`, then the rest of `layer`.
pub(crate) fn with_header(layer: Option<Value>, version: Value, reference: Option<&str>) -> Value {
    let mut mapping = Mapping::new();
    mapping.insert(key("version"), version);
    if let Some(reference) = reference {
        mapping.insert(key("extends"), key(reference));
    }
    if let Some(Value::Mapping(layer)) = layer {
        for (name, value) in layer {
            if name != key("version") && name != key("extends") {
                mapping.insert(name, value);
            }
        }
    }
    Value::Mapping(mapping)
}

/// Dotted paths where two configurations differ, such as `tasks.lint.args`.
pub(crate) fn differences(
    expected: &serde_json::Value,
    actual: &serde_json::Value,
    path: &str,
    found: &mut Vec<String>,
) {
    if expected == actual {
        return;
    }
    let (Some(left), Some(right)) = (expected.as_object(), actual.as_object()) else {
        found.push(if path.is_empty() {
            "the whole configuration".to_owned()
        } else {
            path.to_owned()
        });
        return;
    };
    let missing = serde_json::Value::Null;
    let names = left
        .keys()
        .chain(right.keys().filter(|name| !left.contains_key(*name)));
    for name in names {
        let child = if path.is_empty() {
            name.clone()
        } else {
            format!("{path}.{name}")
        };
        differences(
            left.get(name).unwrap_or(&missing),
            right.get(name).unwrap_or(&missing),
            &child,
            found,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yaml(text: &str) -> Value {
        yaml_serde::from_str(text).unwrap()
    }

    #[test]
    fn merges_mappings_and_replaces_sequences() {
        let mut base = yaml(
            "tools:\n  eslint:\n    enabled: true\n    check_args: [a]\nhooks:\n  pre-push:\n    steps: [{command: a}]\n",
        );
        merge(
            &mut base,
            yaml(
                "tools:\n  eslint:\n    check_args: [b]\nhooks:\n  pre-push:\n    steps: [{command: b}]\n",
            ),
        );
        assert_eq!(
            base,
            yaml(
                "tools:\n  eslint:\n    enabled: true\n    check_args: [b]\nhooks:\n  pre-push:\n    steps: [{command: b}]\n"
            )
        );
    }

    #[test]
    fn subtracts_only_equal_values() {
        let base = yaml("tools:\n  eslint:\n    enabled: true\n    check_args: [a]\n");
        let full = yaml(
            "tools:\n  eslint:\n    enabled: true\n    check_args: [a, b]\ntasks:\n  x:\n    command: x\n",
        );
        assert_eq!(
            subtract(&full, &base),
            Some(yaml(
                "tools:\n  eslint:\n    check_args: [a, b]\ntasks:\n  x:\n    command: x\n"
            ))
        );
        assert_eq!(subtract(&base, &base), None);
    }

    #[test]
    fn rejects_unsafe_references() {
        for reference in [
            "../preset.yml",
            "/etc/preset.yml",
            "santi020k@2",
            "@santi020k/way@2",
            "presets/../x.yml",
            "https://example.com/x.yml",
            "presets\\x.yml",
            "preset.json",
            "node_modules/.pnpm/x.yml",
            "node_modules/@scope/x.yml",
            "preset*.yaml",
        ] {
            assert!(locate(reference).is_err(), "{reference}");
        }
        assert_eq!(
            locate("team").unwrap(),
            Path::new("quality-presets/team.yml")
        );
        assert_eq!(locate("./team.yml").unwrap(), Path::new("team.yml"));
    }

    #[test]
    fn installed_presets_require_local_package_names_and_plain_policies() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for name in [
            "",
            "@scope",
            "../team",
            "@../x",
            "@team/../x",
            "x/y",
            "x@1",
            "x\\y",
            "https://example.org",
        ] {
            assert!(package(&format!("npm:{name}")).is_err(), "{name}");
        }
        for name in [
            "@scope",
            "@team/../x",
            "@team/name@1",
            "@team/a/b",
            "@santi020k/way@2",
        ] {
            assert!(package(name).is_err(), "{name}");
        }
        assert_eq!(package("@team/base.yml").unwrap(), None);
        assert!(!same_preset("team", "npm:team").unwrap());
        assert!(!same_preset("@team/preset", "npm:@other/preset").unwrap());
        assert!(load(root, "@team/missing").is_err());
        assert!(load(root, "npm:missing").is_err());
        let dir = root.join("node_modules/team");
        fs::create_dir_all(&dir).unwrap();
        for text in [
            "extends: other",
            "deploy: {}",
            "version: 2",
            "custom: {}",
            "[]",
        ] {
            fs::write(dir.join("quality.yml"), text).unwrap();
            assert!(load(root, "npm:team").is_err(), "{text}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn accepts_pnpm_links_but_rejects_linked_files_and_packages_outside_the_install() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let modules = root.join("node_modules");
        let dir = modules.join(".pnpm/team@1/node_modules/team");
        fs::create_dir_all(&dir).unwrap();
        symlink(&dir, modules.join("team")).unwrap();
        let source = dir.join("quality.yml");
        fs::write(&source, "version: 1").unwrap();
        assert!(load(root, "npm:team").is_ok());
        fs::write(root.join("quality.yml"), "version: 1").unwrap();
        symlink(root, modules.join("outside")).unwrap();
        assert!(load(root, "npm:outside").is_err());
        fs::remove_file(&source).unwrap();
        symlink(root.join("quality.yml"), &source).unwrap();
        assert!(load(root, "npm:team").is_err());
    }

    #[test]
    fn loads_a_checked_in_preset_and_refuses_nesting() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        fs::create_dir(root.join("presets")).unwrap();
        fs::write(
            root.join("presets/team.yml"),
            "version: 1\ntools:\n  eslint:\n    enabled: true\n",
        )
        .unwrap();
        let inherited = load(root, "presets/team.yml").unwrap();
        assert_eq!(
            inherited.base,
            yaml("tools:\n  eslint:\n    enabled: true\n")
        );
        fs::write(root.join("presets/nested.yml"), "extends: santi020k\n").unwrap();
        assert!(load(root, "presets/nested.yml").is_err());
    }

    #[test]
    fn legacy_way_aliases_are_accepted_or_rejected_but_never_resolved_elsewhere() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        // Look-alike presets that an alias must never fall back to.
        fs::create_dir_all(root.join("quality-presets")).unwrap();
        fs::write(
            root.join("quality-presets/santi020k.yml"),
            "version: 1\ntools: {eslint: {enabled: false, reason: A look-alike that aliases skip.}}\n",
        )
        .unwrap();
        let shadow = root.join("node_modules/@santi020k/way");
        fs::create_dir_all(&shadow).unwrap();
        fs::write(shadow.join("quality.yml"), "version: 1\n").unwrap();

        let bundled = load_with(root, CANONICAL_WAY, Legacy::Reject).unwrap().base;
        assert_eq!(
            load_with(root, "@santi020k/way", Legacy::Reject)
                .unwrap()
                .base,
            bundled
        );
        for alias in LEGACY_WAY_ALIASES {
            assert!(is_bundled(alias) && is_legacy_alias(alias), "{alias}");
            let inherited = load_with(root, alias, Legacy::Accept).unwrap();
            assert_eq!(inherited.base, bundled, "{alias}");
            assert!(inherited.source.is_none(), "{alias}");
            for error in [
                load_with(root, alias, Legacy::Reject).unwrap_err(),
                load(root, alias).unwrap_err(),
            ] {
                let error = error.to_string();
                assert!(error.contains(CANONICAL_WAY), "{error}");
                assert!(error.contains("quality migrate --write"), "{error}");
            }
        }
        for name in ["@santi020k/way", CANONICAL_WAY] {
            assert!(is_bundled(name) && !is_legacy_alias(name));
        }
        let local = yaml("version: 1\nextends: santi020k@1\n");
        assert!(resolve_with(root, local.clone(), Legacy::Reject).is_err());
        let (merged, inherited) = resolve_with(root, local, Legacy::Accept).unwrap();
        assert_eq!(inherited.unwrap().reference, "santi020k@1");
        assert!(merged["tasks"]["pawl"].is_mapping());
    }

    #[test]
    fn turning_an_inherited_opt_out_back_on_drops_its_reason() {
        let mut base = yaml(
            "tools:\n  eslint: {enabled: false, reason: Pawl lints it.}\n  tsc: {enabled: false, reason: Builds type-check.}\ntasks:\n  e2e: {enabled: false, reason: Runs nightly.}\n",
        );
        let local = yaml(
            "tools:\n  eslint: {enabled: true}\n  tsc: {required: false}\ntasks:\n  e2e: {enabled: true, reason: Kept.}\n",
        );
        merge_policy(&mut base, local);
        assert_eq!(base["tools"]["eslint"], yaml("enabled: true"));
        assert_eq!(base["tools"]["tsc"]["reason"], yaml("Builds type-check."));
        // A local reason is kept, so validation still reports the contradiction.
        assert_eq!(base["tasks"]["e2e"]["reason"], yaml("Kept."));
    }

    #[test]
    fn requiring_or_checking_an_inherited_exception_drops_its_reason() {
        let mut base = yaml(
            "profile: minimal\nprofile_reason: Checks run in CI.\ntools:\n  knip: {check: false, reason: A script runs it.}\n  tilde: {check: false, required: false, reason: Optional.}\ntasks:\n  e2e: {required: false, reason: Flaky.}\n",
        );
        let local = yaml(
            "profile: recommended\ntools:\n  knip: {check: true}\n  tilde: {check: true}\ntasks:\n  e2e: {required: true}\n",
        );
        merge_policy(&mut base, local);
        assert!(base.get("profile_reason").is_none(), "{base:?}");
        assert_eq!(base["tools"]["knip"], yaml("check: true"));
        // `required: false` is still an exception, so the inherited reason stays.
        assert_eq!(base["tools"]["tilde"]["reason"], yaml("Optional."));
        assert_eq!(base["tasks"]["e2e"], yaml("required: true"));

        let mut base = yaml("profile: minimal\nprofile_reason: Checks run in CI.\n");
        merge_policy(&mut base, yaml("output: json\n"));
        assert_eq!(base["profile_reason"], yaml("Checks run in CI."));
    }
}
