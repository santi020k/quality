use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::cli::{GateProfile, OutputFormat};
use crate::deploy::DeploySettings;
use crate::project::Project;
use crate::release::ReleaseSettings;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub version: u8,
    /// A shared quality.yml merged under this one: a bundled preset, an installed npm package, or
    /// a repository-relative YAML file. See [`crate::extends`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extends: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<crate::cli::PresetProfile>,
    /// Why the policy uses `profile: minimal`. Required, and must not be blank, with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stack: Option<crate::stack::StackPolicy>,
    pub output: OutputFormat,
    pub baseline: PathBuf,
    pub tools: BTreeMap<String, ToolConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tasks: BTreeMap<String, TaskConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hooks: BTreeMap<String, HookConfig>,
    /// Quality 4 `custom` adapters. Loading quality.yml turns each one into a task with
    /// `file_mode`, and `quality migrate --write` rewrites the file the same way.
    #[serde(
        rename = "custom",
        deserialize_with = "read_custom",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) legacy_custom: Option<BTreeMap<String, LegacyCustomTool>>,
    /// Result-cache policy for tasks that declare `inputs`.
    #[serde(skip_serializing_if = "CacheConfig::is_default")]
    pub cache: CacheConfig,
    /// Commit message rules for `quality commit check`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<CommitConfig>,
    /// Version files and notes verified by `quality release`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<ReleaseSettings>,
    /// What `quality deploy` can deploy, and which files each target is made from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deploy: Option<DeploySettings>,
    /// The tasks and hook steps that named a `uses` preset, which is already expanded.
    #[serde(skip)]
    pub(crate) presets: crate::ecosystem_presets::PresetUses,
    /// The preset that `extends` merged in, so a rewrite keeps inheriting from it.
    #[serde(skip)]
    pub(crate) inherited: Option<crate::extends::Inherited>,
}

/// Changes to the conventional commit message rules, in Commitlint's rule format.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CommitConfig {
    pub rules: serde_json::Map<String, serde_json::Value>,
}

/// Where and whether `quality check` reuses successful task results.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CacheConfig {
    pub enabled: bool,
    /// Repository-relative cache directory. `QUALITY_CACHE_DIR` overrides it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directory: Option<PathBuf>,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            directory: None,
        }
    }
}

impl CacheConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            extends: None,
            profile: None,
            profile_reason: None,
            stack: None,
            output: OutputFormat::Pretty,
            baseline: PathBuf::from(".quality-baseline.json"),
            tools: BTreeMap::new(),
            tasks: BTreeMap::new(),
            hooks: BTreeMap::new(),
            legacy_custom: None,
            cache: CacheConfig::default(),
            commit: None,
            release: None,
            deploy: None,
            presets: crate::ecosystem_presets::PresetUses::default(),
            inherited: None,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ToolConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires_files: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Why the tool is off, left out of `quality check`, or optional. Required, and must not be
    /// blank, when `enabled`, `check` or `required` is false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Participate in `quality check`. Formatting and fixes remain available when false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<PathBuf>,
    /// Run this adapter from a repository-relative workspace directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_args: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format_args: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_args: Option<Vec<String>>,
    /// Maximum runtime for each invocation of this adapter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
    /// The adapter's own file cache. ESLint's is off unless true, because a
    /// per-file cache is unsound for type-aware rules. Tilde's is on unless
    /// false, because Tilde reports the same findings with or without it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiagnosticParser {
    #[default]
    Generic,
    Codespell,
    EslintJson,
    SwiftlintJson,
    KtlintJson,
    SantiOgJson,
    PawlJson,
    TyposJson,
    TildeJson,
    GithubAnnotations,
}

/// How a file-scoped task receives the files that `--changed` selects.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FileMode {
    /// Append the changed files that match `extensions` to the arguments.
    #[default]
    Append,
    /// Run on the whole project when a matching file changed.
    Project,
}

/// A Quality 4 `custom` adapter, read only so that it can become a task.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyCustomTool {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub command: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<PathBuf>,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    #[serde(default = "enabled_by_default")]
    pub required: bool,
    /// Why the adapter is off or optional. Carried into the task, where Quality 6 requires it
    /// when `enabled` or `required` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_files: Vec<String>,
    #[serde(default)]
    pub file_mode: FileMode,
    #[serde(default)]
    pub parser: DiagnosticParser,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub check_args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_check_args: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_args: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_args: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_bytes: Option<usize>,
}

impl LegacyCustomTool {
    /// The task that runs exactly what this adapter ran. `file_mode` is always set, so the
    /// task keeps the adapter's extension detection and changed-file arguments.
    pub(crate) fn into_task(self) -> TaskConfig {
        TaskConfig {
            name: self.name,
            command: self.command,
            args: self.check_args,
            working_directory: self.working_directory,
            enabled: self.enabled,
            required: self.required,
            reason: self.reason,
            extensions: self.extensions,
            config_files: self.config_files,
            file_mode: Some(self.file_mode),
            parser: self.parser,
            format_check_args: self.format_check_args,
            format_args: self.format_args,
            fix_args: self.fix_args,
            install_hint: self.install_hint,
            timeout_seconds: self.timeout_seconds,
            max_output_bytes: self.max_output_bytes,
            ..TaskConfig::default()
        }
    }
}

/// A repository-defined quality gate: a canonical lint, type-check, test, or build
/// command, or a custom analyzer. Every task runs for `quality check`; a task with
/// `format_args`, `format_check_args`, or `fix_args` also runs for `quality format`
/// and `quality fix`. Setting `file_mode` makes the task file-scoped: it runs only
/// where the repository has a file with one of its `extensions`, and `--changed`
/// selects it by those files.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires_files: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "empty_command")]
    pub command: PathBuf,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<PathBuf>,
    /// Environment variables for the command, added to the ones Quality passes on.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default = "enabled_by_default")]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_files: Vec<String>,
    #[serde(default)]
    pub parser: DiagnosticParser,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
    /// Most bytes of output to keep, when more than `--max-output-bytes`. A
    /// structured report cut short cannot be parsed, so a task whose report
    /// grows with the repository sets the limit it needs here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_bytes: Option<usize>,
    /// Tasks that must pass before this one starts. A failed or skipped
    /// dependency skips this task.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    /// Repository-relative files, directories, or glob patterns whose contents
    /// decide this task's result. Declaring inputs makes the task cacheable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<String>,
    /// Set to false to disable result reuse without changing task selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<bool>,
    /// Set to false to keep the task in quality.yml without running it.
    #[serde(default = "enabled_by_default", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// Why the task is off or optional. Required, and must not be blank, when `enabled` or
    /// `required` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Makes the task file-scoped. `append` passes the changed files to the command,
    /// `project` runs it on the whole project when one of them changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_mode: Option<FileMode>,
    /// Arguments for `quality format --check`, which verifies formatting without writing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_check_args: Option<Vec<String>>,
    /// Arguments for `quality format`, and for `quality fix` without `fix_args`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_args: Option<Vec<String>>,
    /// Arguments for `quality fix`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_args: Option<Vec<String>>,
    /// Shown by `quality doctor` when the command is missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_hint: Option<String>,
}

fn empty_command(path: &Path) -> bool {
    path.as_os_str().is_empty()
}

impl Default for TaskConfig {
    fn default() -> Self {
        Self {
            outputs: Vec::new(),
            requires_files: Vec::new(),
            name: None,
            command: PathBuf::new(),
            args: Vec::new(),
            working_directory: None,
            env: BTreeMap::new(),
            required: true,
            extensions: Vec::new(),
            config_files: Vec::new(),
            parser: DiagnosticParser::Generic,
            timeout_seconds: None,
            max_output_bytes: None,
            depends_on: Vec::new(),
            inputs: Vec::new(),
            cache: None,
            enabled: true,
            reason: None,
            file_mode: None,
            format_check_args: None,
            format_args: None,
            fix_args: None,
            install_hint: None,
        }
    }
}

/// Whether the arguments explicitly ask the command to choose its files from Git state,
/// with `--changed`, `--changed=…`, `--since <ref>`, `--since=<ref>` or `--staged`.
/// Staging another file or moving the reference changes such a result without changing
/// any declared input, so a file-based pass must not be reused.
pub(crate) fn selects_files_from_git(args: &[String]) -> bool {
    args.iter().any(|arg| {
        matches!(arg.as_str(), "--changed" | "--staged" | "--since")
            || arg.starts_with("--changed=")
            || arg.starts_with("--since=")
    })
}

impl TaskConfig {
    /// A task without declared inputs, or one that selects its files from Git state,
    /// is never cached.
    pub fn cacheable(&self) -> bool {
        !self.inputs.is_empty() && self.cache != Some(false) && !selects_files_from_git(&self.args)
    }

    /// Whether `quality format` or `quality fix` can run this task.
    pub fn supports_format_or_fix(&self) -> bool {
        self.format_args.is_some() || self.fix_args.is_some()
    }
}

fn is_true(value: &bool) -> bool {
    *value
}

/// Version-controlled behavior for one Git hook event.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HookConfig {
    /// Publish the verified Git commit range to pre-push steps that can use affected checks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub expose_push_range: bool,
    pub steps: Vec<HookStepConfig>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HookStepConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub command: PathBuf,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<PathBuf>,
    /// Environment variables for the command, added to the ones Quality passes on.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub pass_hook_args: bool,
    /// GitHub Actions `run:` commands this wrapper step explicitly covers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covers: Vec<String>,
    /// Repository files a pre-commit or pre-push source check reads. A pass can be shared
    /// when the index matches the work tree and the inputs and toolchain are unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<String>,
    /// Parse failed command output into file, line, rule, and severity diagnostics.
    #[serde(default)]
    pub parser: DiagnosticParser,
}

fn enabled_by_default() -> bool {
    true
}

fn blank(reason: Option<&str>) -> bool {
    reason.is_none_or(|reason| reason.trim().is_empty())
}

/// An exception to the default policy that Quality 6 requires a `reason` for: the key set to
/// false, what it does, the shorthand that sets it, and what removing it does.
struct Exception {
    key: &'static str,
    effect: &'static str,
    shorthand: Option<&'static str>,
    undo: &'static str,
}

static DISABLED: Exception = Exception {
    key: "enabled",
    effect: "disabled",
    shorthand: Some("off"),
    undo: "run it",
};
static UNCHECKED: Exception = Exception {
    key: "check",
    effect: "left out of `quality check`",
    shorthand: Some("reported"),
    undo: "check it",
};
static OPTIONAL: Exception = Exception {
    key: "required",
    effect: "optional",
    shorthand: None,
    undo: "require it",
};

impl TaskConfig {
    /// The first exception this task makes, if any.
    fn exception(&self) -> Option<&'static Exception> {
        [(!self.enabled, &DISABLED), (!self.required, &OPTIONAL)]
            .into_iter()
            .find_map(|(set, exception)| set.then_some(exception))
    }
}

impl ToolConfig {
    /// The first exception this tool makes, if any.
    fn exception(&self) -> Option<&'static Exception> {
        [
            (self.enabled, &DISABLED),
            (self.check, &UNCHECKED),
            (self.required, &OPTIONAL),
        ]
        .into_iter()
        .find_map(|(value, exception)| (value == Some(false)).then_some(exception))
    }
}

/// Checks the documented reason Quality 6 requires for a task or built-in tool that is disabled,
/// left out of `quality check`, or optional. `section` is `tasks` or `tools`.
fn validate_reason(
    section: &str,
    id: &str,
    exception: Option<&Exception>,
    reason: Option<&str>,
) -> Result<()> {
    let kind = section.trim_end_matches('s');
    if let Some(exception) = exception.filter(|_| blank(reason)) {
        let Exception {
            key, effect, undo, ..
        } = *exception;
        let shorthand = exception
            .shorthand
            .map(|shorthand| format!(" (the `{shorthand}` shorthand cannot carry one)"))
            .unwrap_or_default();
        anyhow::bail!(
            "{kind} `{id}` is {effect} without a reason; document why with `{section}.{id}: {{ {key}: false, reason: \"…\" }}`{shorthand}, or remove `{key}: false` to {undo}"
        );
    }
    if exception.is_none() && reason.is_some() {
        let keys = if section == "tools" {
            "`enabled: false`, `check: false` or `required: false`"
        } else {
            "`enabled: false` or `required: false`"
        };
        anyhow::bail!(
            "{kind} `{id}` has a `reason` but no exception to document; `reason` documents {keys}, so remove it or set one of them"
        );
    }
    Ok(())
}

// A missing section, an empty mapping, and an invalid null must stay distinct.
fn read_custom<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<BTreeMap<String, LegacyCustomTool>>, D::Error> {
    BTreeMap::deserialize(deserializer).map(Some)
}

/// How loading treats the Quality 4 spellings that Quality 6 removes: a `custom` section and
/// the `santi020k`, `santi020k@1` and `npm:@santi020k/way` aliases for the bundled Way policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Legacy {
    /// Refuse them with guidance. Every command except `quality migrate` does this.
    Reject,
    /// Accept them silently. `quality migrate` and reads of historical Git revisions use this
    /// to convert or compare old input.
    Accept,
}

/// The error for `custom` adapters under Quality 6.
fn custom_error(ids: &[String]) -> anyhow::Error {
    anyhow::anyhow!(
        "`custom` ({}) was removed in Quality 6. Run `quality migrate --write` to move each entry into `tasks` with the same ID, or move it by hand: rename `check_args` to `args` and add `file_mode: append` unless the entry sets `file_mode`.",
        ids.join(", ")
    )
}

impl Config {
    pub fn load_or_default(root: &Path) -> Result<Self> {
        let path = root.join("quality.yml");
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(&path)
            .with_context(|| format!("could not read {}", path.display()))?;
        Self::from_text(&text, &path)
    }

    /// Loads quality.yml text read from `path`, expanding presets and validating the result.
    /// The spellings that Quality 6 removed are rejected with guidance.
    pub(crate) fn from_text(text: &str, path: &Path) -> Result<Self> {
        Self::from_text_with(text, path, Legacy::Reject)
    }

    /// [`Config::from_text`] with an explicit policy for removed spellings.
    pub(crate) fn from_text_with(text: &str, path: &Path, legacy: Legacy) -> Result<Self> {
        let root = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut config = Self::parse_effective_with(text, root, legacy)
            .with_context(|| format!("invalid configuration in {}", path.display()))?;
        if config.version != 1 {
            anyhow::bail!(
                "unsupported quality.yml version {}; expected 1",
                config.version
            );
        }
        config.absorb_legacy_custom_with(legacy)?;
        config.link_artifacts()?;
        config.validate()?;
        // Quality 5 policies and historical revisions may disable checks without a reason.
        if legacy == Legacy::Reject {
            config.validate_opt_outs()?;
        }
        Ok(config)
    }

    /// Requires a reason for `profile: minimal` and for every task and built-in tool that is
    /// disabled, left out of `quality check`, or optional. This runs on the resolved
    /// configuration, so a reason inherited through `extends` or `uses` counts.
    pub(crate) fn validate_opt_outs(&self) -> Result<()> {
        let minimal = self.profile == Some(crate::cli::PresetProfile::Minimal);
        if minimal && blank(self.profile_reason.as_deref()) {
            anyhow::bail!(
                "`profile: minimal` turns off the automatic checks without a reason; document why with `profile_reason: \"…\"` beside it, or remove `profile` to run them"
            );
        }
        if !minimal && self.profile_reason.is_some() {
            anyhow::bail!(
                "`profile_reason` documents `profile: minimal`, but the profile is `{}`; remove it or set `profile: minimal`",
                self.profile
                    .unwrap_or(crate::cli::PresetProfile::Recommended)
            );
        }
        for (id, task) in &self.tasks {
            validate_reason("tasks", id, task.exception(), task.reason.as_deref())?;
        }
        for (id, tool) in &self.tools {
            validate_reason("tools", id, tool.exception(), tool.reason.as_deref())?;
        }
        Ok(())
    }

    /// Exceptions without a reason: `profile` for `profile: minimal`, then tasks and built-in
    /// tools as `tasks.<id>` or `tools.<id>`.
    pub(crate) fn undocumented_opt_outs(&self) -> Vec<String> {
        let profile = (self.profile == Some(crate::cli::PresetProfile::Minimal)
            && blank(self.profile_reason.as_deref()))
        .then(|| "profile".to_owned());
        let tasks = self
            .tasks
            .iter()
            .filter(|(_, task)| task.exception().is_some() && blank(task.reason.as_deref()))
            .map(|(id, _)| format!("tasks.{id}"));
        let tools = self
            .tools
            .iter()
            .filter(|(_, tool)| tool.exception().is_some() && blank(tool.reason.as_deref()))
            .map(|(id, _)| format!("tools.{id}"));
        profile.into_iter().chain(tasks).chain(tools).collect()
    }

    /// Loads each Quality 4 `custom` adapter as the task that runs the same command, so a
    /// repository keeps working until `quality migrate --write` rewrites quality.yml.
    pub(crate) fn absorb_legacy_custom(&mut self) -> Result<()> {
        self.absorb_legacy_custom_with(Legacy::Accept)
    }

    /// [`Config::absorb_legacy_custom`], or rejecting the section when `legacy` says so.
    /// A rejected section is never dropped, so no check is lost silently.
    fn absorb_legacy_custom_with(&mut self, legacy: Legacy) -> Result<()> {
        let Some(custom) = &self.legacy_custom else {
            return Ok(());
        };
        if custom.is_empty() {
            if legacy == Legacy::Reject {
                anyhow::bail!("Remove the empty `custom` section. Quality 6 no longer accepts it.");
            }
            self.legacy_custom = None;
            return Ok(());
        }
        if legacy == Legacy::Reject {
            let ids: Vec<String> = custom.keys().cloned().collect();
            return Err(custom_error(&ids));
        }
        self.validate_legacy_custom()?;
        for (id, tool) in self.legacy_custom.take().into_iter().flatten() {
            self.tasks.insert(id, tool.into_task());
        }
        Ok(())
    }

    /// The Quality 4 rules for `custom`, with their original messages.
    fn validate_legacy_custom(&self) -> Result<()> {
        let supported: Vec<_> = crate::tools::catalog()
            .into_iter()
            .map(|tool| tool.id)
            .collect();
        for (id, tool) in self.legacy_custom.iter().flatten() {
            if supported.contains(&id.as_str()) {
                anyhow::bail!(
                    "custom tool `{id}` conflicts with a built-in tool; configure the built-in under `tools` instead"
                );
            }
            if self.tasks.contains_key(id) {
                anyhow::bail!(
                    "task `{id}` has the same ID as the custom tool `custom.{id}`; rename one of them, then run `quality migrate --write` to move `custom` into `tasks`"
                );
            }
            validate_custom_id(id, "custom tool")?;
            if tool.command.as_os_str().is_empty() {
                anyhow::bail!("custom tool `{id}` must define a non-empty command");
            }
            if let Some(directory) = &tool.working_directory {
                validate_working_directory(id, directory)?;
            }
            validate_extensions(id, "custom tool", &tool.extensions)?;
            validate_timeout(id, tool.timeout_seconds)?;
            validate_max_output_bytes(id, tool.max_output_bytes)?;
        }
        Ok(())
    }

    /// Deserializes quality.yml text without validating it. A `uses` preset fills in the
    /// fields that its task or hook step leaves out; text without presets parses as before.
    ///
    /// This is the file's own layer: `extends` is kept as written but not merged, so an
    /// edit made from it and written back with [`Config::to_yaml`] keeps inheriting.
    /// Readers that decide what runs use [`Config::parse_effective`] instead.
    pub(crate) fn parse_yaml(text: &str) -> Result<Self> {
        if let Some((value, presets)) = crate::ecosystem_presets::expand_text(text)? {
            let mut config: Self = yaml_serde::from_value(value)?;
            config.presets = presets;
            return Ok(config);
        }
        Ok(yaml_serde::from_str(text)?)
    }

    /// Deserializes quality.yml text with its `extends` preset merged underneath, without
    /// validating it. Text without `extends` parses exactly like [`Config::parse_yaml`].
    /// A removed Way alias in `extends` fails with guidance.
    pub(crate) fn parse_effective(text: &str, root: &Path) -> Result<Self> {
        Self::parse_effective_with(text, root, Legacy::Reject)
    }

    /// [`Config::parse_effective`] with an explicit policy for the removed Way aliases.
    pub(crate) fn parse_effective_with(text: &str, root: &Path, legacy: Legacy) -> Result<Self> {
        if !text.contains("extends") {
            return Self::parse_yaml(text);
        }
        // Text that is not valid YAML is reported by the typed parser.
        let Ok(local) = yaml_serde::from_str::<yaml_serde::Value>(text) else {
            return Self::parse_yaml(text);
        };
        let (merged, inherited) = crate::extends::resolve_with(root, local, legacy)?;
        let Some(inherited) = inherited else {
            return Self::parse_yaml(text);
        };
        let mut config = Self::from_value(merged).with_context(|| {
            format!(
                "quality.yml does not combine with `extends: {}`",
                inherited.reference
            )
        })?;
        config.inherited = Some(inherited);
        Ok(config)
    }

    /// Deserializes a YAML value after expanding its `uses` presets.
    fn from_value(mut value: yaml_serde::Value) -> Result<Self> {
        let presets = crate::ecosystem_presets::expand(&mut value)?;
        let mut config: Self = yaml_serde::from_value(value)?;
        config.presets = presets;
        Ok(config)
    }

    /// The configuration as YAML, with each preset entry written as `uses` plus its overrides.
    /// A configuration that `extends` a preset is written as only what differs from it, and
    /// an edit that the preset would undo, such as removing an inherited task, is refused.
    pub(crate) fn to_yaml(&self) -> Result<String> {
        let mut value = yaml_serde::to_value(self).context("could not serialize configuration")?;
        crate::ecosystem_presets::compact(&mut value, &self.presets);
        if let Some(inherited) = &self.inherited {
            value = self.local_layer(&value, inherited)?;
        }
        yaml_serde::to_string(&value).context("could not serialize configuration")
    }

    /// What this configuration sets beyond its preset, checked to load back to the same result.
    fn local_layer(
        &self,
        full: &yaml_serde::Value,
        inherited: &crate::extends::Inherited,
    ) -> Result<yaml_serde::Value> {
        let base = Self::from_value(inherited.base.clone()).with_context(|| {
            format!(
                "could not read the settings inherited from `extends: {}`",
                inherited.reference
            )
        })?;
        let mut base_value =
            yaml_serde::to_value(&base).context("could not serialize configuration")?;
        crate::ecosystem_presets::compact(&mut base_value, &base.presets);
        let version = yaml_serde::to_value(self.version)?;
        let layer = crate::extends::with_header(
            crate::extends::subtract(full, &base_value),
            version,
            Some(&inherited.reference),
        );
        let mut merged = inherited.base.clone();
        crate::extends::merge_policy(&mut merged, layer.clone());
        let mut reloaded = Self::from_value(merged)?;
        reloaded.link_artifacts()?;
        let expected = serde_json::to_value(self)?;
        let actual = serde_json::to_value(&reloaded)?;
        if expected != actual {
            let mut paths = Vec::new();
            crate::extends::differences(&expected, &actual, "", &mut paths);
            anyhow::bail!(
                "this change would be undone by `extends: {}` at {}; edit quality.yml by hand, and compare with `quality config show`",
                inherited.reference,
                paths.join(", ")
            );
        }
        Ok(layer)
    }

    fn link_artifacts(&mut self) -> Result<()> {
        let mut producers = BTreeMap::new();
        for (id, task) in &self.tasks {
            for file in &task.outputs {
                validate_artifact(id, file)?;
                if let Some(previous) = producers.insert(file.clone(), id.clone()) {
                    anyhow::bail!("duplicate output `{file}` from `{previous}` and `{id}`");
                }
            }
        }
        let tasks = self
            .tasks
            .iter_mut()
            .map(|(id, t)| (id, &t.requires_files, &mut t.depends_on));
        let tools = self
            .tools
            .iter_mut()
            .map(|(id, t)| (id, &t.requires_files, &mut t.depends_on));
        for (id, files, dependencies) in tasks.chain(tools) {
            for file in files {
                validate_artifact(id, file)?;
                if let Some(producer) = producers.get(file).filter(|p| !dependencies.contains(p)) {
                    dependencies.push(producer.clone());
                }
            }
        }
        Ok(())
    }

    pub fn output_format(&self) -> OutputFormat {
        self.output
    }

    pub fn tool(&self, id: &str) -> ToolConfig {
        self.tools.get(id).cloned().unwrap_or_default()
    }

    pub fn baseline_path(&self, root: &Path) -> PathBuf {
        if self.baseline.is_absolute() {
            self.baseline.clone()
        } else {
            root.join(&self.baseline)
        }
    }

    pub fn validate_adapter_selection(&self, ids: &[String]) -> Result<()> {
        let supported: Vec<_> = crate::tools::catalog()
            .into_iter()
            .map(|tool| tool.id.to_owned())
            .chain(self.tasks.keys().cloned())
            .chain(self.legacy_custom.iter().flat_map(BTreeMap::keys).cloned())
            .collect();
        for id in ids {
            if supported.contains(id) {
                continue;
            }
            let suggestion = supported
                .iter()
                .min_by_key(|candidate| edit_distance(id, candidate))
                .filter(|candidate| edit_distance(id, candidate) <= 3)
                .map(|candidate| format!(" Did you mean `{candidate}`?"))
                .unwrap_or_default();
            anyhow::bail!(
                "unknown adapter `{id}`.{suggestion} Available adapters: {}",
                supported.join(", ")
            );
        }
        Ok(())
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let supported: Vec<_> = crate::tools::catalog()
            .into_iter()
            .map(|tool| tool.id)
            .collect();
        for id in self.tools.keys() {
            if supported.contains(&id.as_str()) {
                continue;
            }
            let suggestion = supported
                .iter()
                .min_by_key(|candidate| edit_distance(id, candidate))
                .filter(|candidate| edit_distance(id, candidate) <= 3)
                .map(|candidate| format!(" Did you mean `{candidate}`?"))
                .unwrap_or_default();
            anyhow::bail!(
                "unknown tool `{id}` in quality.yml.{suggestion} Supported tools: {}",
                supported.join(", ")
            );
        }
        for (id, tool) in &self.tools {
            if let Some(directory) = &tool.working_directory {
                validate_working_directory(id, directory)?;
            }
            for dependency in &tool.depends_on {
                if !self.tasks.contains_key(dependency) {
                    anyhow::bail!(
                        "tool `{id}` depends on `{dependency}`, which is not a configured task"
                    );
                }
            }
            validate_timeout(id, tool.timeout_seconds)?;
        }
        self.validate_legacy_custom()?;
        for (id, task) in &self.tasks {
            // A disabled built-in never runs, so its ID is free for a task that replaces it.
            if supported.contains(&id.as_str())
                && self.tools.get(id).and_then(|tool| tool.enabled) != Some(false)
            {
                anyhow::bail!(
                    "task `{id}` has the same ID as the built-in `{id}` adapter; rename the task, for example to `{id}-task`, or set `tools.{id}: {{ enabled: false, reason: \"…\" }}` so the task replaces the adapter"
                );
            }
            validate_custom_id(id, "task")?;
            if task.enabled && task.command.as_os_str().is_empty() {
                anyhow::bail!("task `{id}` must define a non-empty command");
            }
            if let Some(directory) = &task.working_directory {
                validate_working_directory(id, directory)?;
            }
            validate_extensions(id, "task", &task.extensions)?;
            validate_timeout(id, task.timeout_seconds)?;
            validate_max_output_bytes(id, task.max_output_bytes)?;
            for dependency in &task.depends_on {
                if dependency == id {
                    anyhow::bail!("task `{id}` cannot depend on itself");
                }
                if !self.tasks.contains_key(dependency) {
                    anyhow::bail!(
                        "task `{id}` depends on `{dependency}`, which is not a configured task"
                    );
                }
            }
            for input in &task.inputs {
                validate_input(id, input)?;
            }
            if task.cache == Some(true) && task.inputs.is_empty() {
                anyhow::bail!(
                    "task `{id}` sets `cache: true` without `inputs`; declare the files that decide its result"
                );
            }
        }
        if let Some(policy) = &self.stack {
            policy.validate()?;
        }
        self.validate_task_order()?;
        if let Some(directory) = &self.cache.directory {
            validate_working_directory("cache", directory)?;
            if directory.as_os_str().is_empty() {
                anyhow::bail!("cache.directory must not be empty");
            }
        }
        if let Some(release) = &self.release {
            release.validate()?;
        }
        if let Some(deploy) = &self.deploy {
            deploy.validate()?;
        }
        for (event, hook) in &self.hooks {
            validate_hook_event(event)?;
            if hook.expose_push_range && event != "pre-push" {
                anyhow::bail!("expose_push_range can only be enabled for the pre-push hook");
            }
            if hook.steps.is_empty() {
                anyhow::bail!("hook `{event}` must define at least one step");
            }
            for (index, step) in hook.steps.iter().enumerate() {
                if step.command.as_os_str().is_empty() {
                    anyhow::bail!(
                        "step {} in hook `{event}` must define a non-empty command",
                        index + 1
                    );
                }
                if let Some(directory) = &step.working_directory {
                    validate_working_directory(event, directory)?;
                }
                for covered in &step.covers {
                    if covered.trim().is_empty() || covered.contains('\n') || covered.contains('\r')
                    {
                        anyhow::bail!(
                            "covered command in step {} of hook `{event}` must be one non-empty line",
                            index + 1
                        );
                    }
                }
                if !step.inputs.is_empty() && event != "pre-push" && event != "pre-commit" {
                    anyhow::bail!(
                        "step {} in hook `{event}` declares inputs, which only pre-commit and pre-push steps use",
                        index + 1
                    );
                }
                for input in &step.inputs {
                    validate_input(&format!("hooks.{event} step {}", index + 1), input)?;
                }
            }
        }
        Ok(())
    }
}

impl Config {
    /// Rejects dependency cycles so every task can eventually start.
    fn validate_task_order(&self) -> Result<()> {
        let mut complete = BTreeSet::new();
        let mut pending: BTreeSet<&String> = self.tasks.keys().collect();
        while !pending.is_empty() {
            let ready: Vec<&String> = pending
                .iter()
                .copied()
                .filter(|id| {
                    self.tasks[*id]
                        .depends_on
                        .iter()
                        .all(|dependency| complete.contains(dependency))
                })
                .collect();
            if ready.is_empty() {
                anyhow::bail!(
                    "task dependencies form a cycle: {}",
                    pending
                        .iter()
                        .map(|id| id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            for id in ready {
                pending.remove(id);
                complete.insert(id.clone());
            }
        }
        Ok(())
    }
}

/// Inputs are Git pathspecs evaluated from the repository root, so they must
/// stay inside it and must not use pathspec magic such as exclusions.
fn validate_artifact(id: &str, file: &str) -> Result<()> {
    if file.trim().is_empty()
        || file.contains(['\\', ':', '*', '?', '[', ']', '\0'])
        || file.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        anyhow::bail!("`{id}` needs an exact repository-relative artifact path, got `{file}`");
    }
    Ok(())
}

pub(crate) fn validate_input(id: &str, input: &str) -> Result<()> {
    use std::path::Component;

    let path = Path::new(input);
    if input.trim().is_empty()
        || input.starts_with(':')
        || input.starts_with('!')
        || input.starts_with('-')
        || input.contains(['\n', '\r', '\0'])
        || path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::RootDir))
    {
        anyhow::bail!(
            "invalid input `{input}` for `{id}`; use repository-relative files, directories, or glob patterns"
        );
    }
    Ok(())
}

fn validate_hook_event(event: &str) -> Result<()> {
    if !is_hook_event(event) {
        anyhow::bail!("unsupported Git hook `{event}`");
    }
    Ok(())
}

/// Whether `event` names a Git hook, or `pre-pull`, which `quality pull` runs.
pub(crate) fn is_hook_event(event: &str) -> bool {
    const EVENTS: &[&str] = &[
        "applypatch-msg",
        "commit-msg",
        "fsmonitor-watchman",
        "post-applypatch",
        "post-checkout",
        "post-commit",
        "post-merge",
        "post-receive",
        "post-rewrite",
        "post-update",
        "pre-applypatch",
        "pre-auto-gc",
        "pre-commit",
        "pre-merge-commit",
        "pre-pull",
        "pre-push",
        "pre-rebase",
        "pre-receive",
        "prepare-commit-msg",
        "proc-receive",
        "push-to-checkout",
        "reference-transaction",
        "sendemail-validate",
        "update",
    ];
    EVENTS.contains(&event)
}

pub(crate) fn validate_custom_id(id: &str, kind: &str) -> Result<()> {
    if !valid_tool_id(id) {
        anyhow::bail!(
            "invalid {kind} ID `{id}`; use lowercase letters, numbers, hyphens, or underscores"
        );
    }
    Ok(())
}

fn validate_extensions(id: &str, kind: &str, extensions: &[String]) -> Result<()> {
    if let Some(extension) = extensions.iter().find(|value| {
        value.is_empty()
            || value.starts_with('.')
            || !value
                .chars()
                .all(|character| character.is_ascii_alphanumeric())
    }) {
        anyhow::bail!(
            "invalid extension `{extension}` for {kind} `{id}`; write extensions without a leading dot"
        );
    }
    Ok(())
}

pub(crate) fn validate_working_directory(id: &str, directory: &Path) -> Result<()> {
    use std::path::Component;

    if directory.is_absolute()
        || directory
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::RootDir))
    {
        anyhow::bail!(
            "working directory for `{id}` must stay inside the repository and be relative"
        );
    }
    Ok(())
}

fn validate_timeout(id: &str, timeout_seconds: Option<u64>) -> Result<()> {
    if timeout_seconds == Some(0) {
        anyhow::bail!("timeout_seconds for `{id}` must be greater than zero");
    }
    Ok(())
}

fn validate_max_output_bytes(id: &str, max_output_bytes: Option<usize>) -> Result<()> {
    if max_output_bytes == Some(0) {
        anyhow::bail!("max_output_bytes for `{id}` must be greater than zero");
    }
    Ok(())
}

fn valid_tool_id(id: &str) -> bool {
    !id.is_empty()
        && id.chars().all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '-' | '_')
        })
}

fn edit_distance(left: &str, right: &str) -> usize {
    let mut previous: Vec<_> = (0..=right.chars().count()).collect();
    let mut current = vec![0; previous.len()];
    for (left_index, left_char) in left.chars().enumerate() {
        current[0] = left_index + 1;
        for (right_index, right_char) in right.chars().enumerate() {
            current[right_index + 1] = if left_char == right_char {
                previous[right_index]
            } else {
                1 + previous[right_index]
                    .min(previous[right_index + 1])
                    .min(current[right_index])
            };
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[right.chars().count()]
}

pub fn write_initial(path: &Path, project: &Project, force: bool) -> Result<()> {
    write_initial_with_gate(path, project, force, GateProfile::Auto)
}

pub fn write_initial_with_gate(
    path: &Path,
    project: &Project,
    force: bool,
    gate: GateProfile,
) -> Result<()> {
    if path.exists() && !force {
        anyhow::bail!(
            "{} already exists; pass --force to replace it",
            path.display()
        );
    }

    let text = initial_text_with_gate(project, gate)?;
    crate::atomic::write(path, text.as_bytes())
        .with_context(|| format!("could not write {}", path.display()))?;
    Ok(())
}

pub fn initial_text(project: &Project) -> Result<String> {
    initial_text_with_gate(project, GateProfile::Auto)
}

pub fn initial_text_with_gate(project: &Project, gate: GateProfile) -> Result<String> {
    starter(project, gate, crate::cli::PresetProfile::Recommended, true)
}

pub(crate) fn starter(
    project: &Project,
    gate: GateProfile,
    profile: crate::cli::PresetProfile,
    expanded: bool,
) -> Result<String> {
    let detected = crate::tools::catalog()
        .into_iter()
        .filter(|tool| tool.detect(project))
        .map(|tool| tool.id.to_owned())
        .collect::<BTreeSet<_>>();
    policy_text_with_tools(project, gate, &detected, profile, expanded)
}

/// What a preset wants to run.
pub struct PresetTools<'a> {
    pub enabled: &'a BTreeSet<String>,
    /// Adapters that an earlier preset enabled and this one replaces.
    pub retired: &'a [&'a str],
    /// Spelling adapters that an earlier preset enabled. A leftover dependency would
    /// select them again, so they are turned off instead of removed.
    pub disabled: &'a [&'a str],
    /// Whether Pawl checks the JavaScript.
    pub pawl: bool,
}

pub fn merge_preset_text_with_gate(
    project: &Project,
    gate: GateProfile,
    selected: &PresetTools,
    profile: crate::cli::PresetProfile,
) -> Result<String> {
    let mut config = Config::load_or_default(&project.root)?;
    if !project.root.join("quality.yml").exists() {
        config.profile = Some(profile);
        config.profile_reason = generated_profile_reason(profile);
    }
    let gate_tasks = detect_gate_tasks(project, gate, &config);
    let canonical_script_detected = gate_tasks.is_some();
    for id in selected.retired {
        config.tools.remove(*id);
    }
    for id in selected.disabled {
        config.tools.insert(
            (*id).to_owned(),
            ToolConfig {
                enabled: Some(false),
                reason: Some("The preset checks spelling with another adapter.".to_owned()),
                ..ToolConfig::default()
            },
        );
    }
    for id in selected.enabled {
        let mut tool = config.tools.get(id).cloned().unwrap_or_default();
        tool.enabled = Some(true);
        tool.required = Some(true);
        if !config.tools.contains_key(id) && canonical_script_detected {
            tool.check = Some(false);
        }
        // Enabling and requiring the tool removes those exceptions; an unchecked tool keeps the
        // repository's reason for leaving it out of `quality check`.
        tool.reason = if tool.check == Some(false) {
            tool.reason
                .filter(|reason| !reason.trim().is_empty())
                .or_else(|| Some(SCRIPT_CHECKS.to_owned()))
        } else {
            None
        };
        config.tools.insert(id.clone(), tool);
    }
    let mut split = None;
    if config.tasks.is_empty() {
        if let Some(gate_tasks) = gate_tasks {
            config.tasks = gate_tasks.tasks;
            split = gate_tasks.split;
        } else if let Some(task) = detect_typecheck(project) {
            config.tasks.insert("typecheck".to_owned(), task);
        }
    }
    if config.commit.is_some() {
        config
            .hooks
            .entry("commit-msg".to_owned())
            .or_insert_with(commit_check_hook);
    }
    for (event, hook) in detect_repository_hooks(project) {
        config.hooks.entry(event).or_insert(hook);
    }
    if selected.pawl {
        let manager = project_package_manager(project);
        let covered = config.tasks.contains_key("pawl") || tasks_run_pawl(project, &config.tasks);
        if !covered {
            config.tasks.insert("pawl".to_owned(), pawl_task(manager));
        }
        config
            .hooks
            .entry("pre-commit".to_owned())
            .or_insert_with(|| pawl_hook(manager));
    }
    let mut text = String::from(
        "# yaml-language-server: $schema=https://quality.santi020k.com/quality.schema.json\n\
         # cspell:ignore actionlint clippy detekt knip ktlint swiftformat swiftlint\n\
         # quality.yml — one code-quality workflow for this repository\n\
         # Preset-managed tools are merged with repository-owned tasks and hooks.\n",
    );
    text.push_str(&format!(
        "# Generated from the `{profile}` preset; rerun `quality preset update` to refresh it.\n"
    ));
    if let Some(script) = &split {
        text.push_str(&split_gate_comment(script));
    }
    text.push_str(&config.to_yaml()?);
    Ok(text)
}

/// The reason a generated policy gives for leaving an adapter out of `quality check`.
const SCRIPT_CHECKS: &str = "A repository script runs this check. The adapter stays available to `quality format` and `quality fix`.";
/// The reason a generated policy gives for an optional actionlint.
const UNCONFIGURED_ACTIONLINT: &str =
    "Optional until the repository adds an actionlint configuration.";

/// The reason a generated policy records for the profile the owner chose, which only
/// `minimal` needs. It is plain YAML, so it can be written without quoting.
pub(crate) fn generated_profile_reason(profile: crate::cli::PresetProfile) -> Option<String> {
    (profile == crate::cli::PresetProfile::Minimal).then(|| {
        "Run only explicitly selected tasks and skip automatic script discovery.".to_owned()
    })
}

fn policy_text_with_tools(
    project: &Project,
    gate: GateProfile,
    selected_tools: &BTreeSet<String>,
    profile: crate::cli::PresetProfile,
    expanded: bool,
) -> Result<String> {
    let gate_tasks = detect_gate_tasks(project, gate, &Config::default());
    let canonical_script_detected = gate_tasks.is_some();
    let mut tools = BTreeMap::new();
    for tool in crate::tools::catalog() {
        if selected_tools.contains(tool.id) {
            let required = tool.default_required(project);
            let reason = match (canonical_script_detected, required) {
                (true, true) => Some(SCRIPT_CHECKS.to_owned()),
                (true, false) => Some(format!("{SCRIPT_CHECKS} {UNCONFIGURED_ACTIONLINT}")),
                (false, false) => Some(UNCONFIGURED_ACTIONLINT.to_owned()),
                (false, true) => None,
            };
            tools.insert(
                tool.id.to_owned(),
                ToolConfig {
                    enabled: Some(true),
                    reason,
                    check: canonical_script_detected.then_some(false),
                    required: Some(required),
                    timeout_seconds: None,
                    ..ToolConfig::default()
                },
            );
        }
    }
    let mut tasks = BTreeMap::new();
    let mut split = None;
    if let Some(gate_tasks) = gate_tasks {
        tasks = gate_tasks.tasks;
        split = gate_tasks.split;
    } else if let Some(task) = detect_typecheck(project) {
        tasks.insert("typecheck".to_owned(), task);
    }
    let hooks = detect_repository_hooks(project);
    let profile_reason = generated_profile_reason(profile);
    if !expanded && tasks.is_empty() && hooks.is_empty() {
        let reason = profile_reason
            .map(|reason| format!("profile_reason: {reason}\n"))
            .unwrap_or_default();
        return Ok(format!("version: 1\nprofile: {profile}\n{reason}"));
    }
    let config = Config {
        profile: Some(profile),
        profile_reason,
        tools,
        tasks,
        hooks,
        ..Config::default()
    };
    let mut text = String::from(
        "# yaml-language-server: $schema=https://quality.santi020k.com/quality.schema.json\n\
         # cspell:ignore actionlint clippy detekt knip ktlint swiftformat swiftlint\n\
         # quality.yml — one code-quality workflow for this repository\n\
         # Tools are auto-detected; entries below make the selected policy explicit.\n\
         # A canonical repository script replaces analyzer checks when one is detected,\n\
         # while the analyzers remain available to `quality format` and `quality fix`.\n",
    );
    if let Some(script) = &split {
        text.push_str(&split_gate_comment(script));
    }
    text.push_str(&yaml_serde::to_string(&config).context("could not serialize configuration")?);
    Ok(text)
}

struct GateTasks {
    tasks: BTreeMap<String, TaskConfig>,
    /// The script whose steps became separate tasks, when it could be split.
    split: Option<String>,
}

/// Split a chain of named package scripts. Keep other gates in one
/// `repository-check` task so they retain the package manager's environment.
fn detect_gate_tasks(project: &Project, gate: GateProfile, config: &Config) -> Option<GateTasks> {
    let whole = detect_repository_check(project, gate)?;
    let plan = crate::task_import::plan_repository_gate(project, config, gate);
    Some(match plan {
        Ok(plan) => GateTasks {
            tasks: plan
                .tasks
                .into_iter()
                .map(|planned| (planned.id, planned.task))
                .collect(),
            split: Some(plan.script),
        },
        Err(_) => GateTasks {
            tasks: BTreeMap::from([("repository-check".to_owned(), whole)]),
            split: None,
        },
    })
}

fn split_gate_comment(script: &str) -> String {
    format!(
        "# The `{script}` script was split into one task per step; `depends_on` keeps its order.\n\
         # `quality tasks import {script} --independent-known --force` frees read-only checks to\n\
         # run in parallel, and `inputs` on a task lets unchanged runs reuse its pass.\n"
    )
}

/// The package script `quality init` would use as the repository gate.
pub(crate) fn detected_gate_script(project: &Project, gate: GateProfile) -> Option<&'static str> {
    let text = fs::read_to_string(project.root.join("package.json")).ok()?;
    let manifest = serde_json::from_str::<serde_json::Value>(&text).ok()?;
    gate_script(manifest.get("scripts")?.as_object()?, gate)
}

fn detect_repository_check(project: &Project, gate: GateProfile) -> Option<TaskConfig> {
    let path = project.root.join("package.json");
    let text = fs::read_to_string(path).ok()?;
    let manifest = serde_json::from_str::<serde_json::Value>(&text).ok()?;
    let script = detected_gate_script(project, gate)?;

    Some(TaskConfig {
        name: Some(format!("Repository check ({script})")),
        command: PathBuf::from(package_manager(project, &manifest)),
        args: vec!["run".to_owned(), script.to_owned()],
        working_directory: None,
        env: BTreeMap::new(),
        required: true,
        extensions: Vec::new(),
        config_files: Vec::new(),
        parser: DiagnosticParser::Generic,
        timeout_seconds: None,
        max_output_bytes: None,
        requires_files: Vec::new(),
        outputs: Vec::new(),
        depends_on: Vec::new(),
        inputs: Vec::new(),
        cache: None,
        ..TaskConfig::default()
    })
}

/// The package script `quality init` would import as the repository gate.
pub(crate) fn gate_script(
    scripts: &serde_json::Map<String, serde_json::Value>,
    gate: GateProfile,
) -> Option<&'static str> {
    let candidates: &[&str] = match gate {
        GateProfile::Auto => &[
            "verify:quality",
            "verify",
            "validate",
            "check",
            "pre-push",
            "prepush",
        ],
        GateProfile::Fast => &[
            "verify:fast",
            "verify:quality",
            "check",
            "typecheck",
            "type-check",
        ],
        GateProfile::Full => &[
            "verify:full",
            "validate",
            "verify",
            "pre-push",
            "prepush",
            "check",
        ],
    };
    candidates.iter().copied().find_map(|name| {
        scripts.get(name)?.as_str()?;
        (!script_invokes_quality(scripts, name)).then_some(name)
    })
}

fn detect_typecheck(project: &Project) -> Option<TaskConfig> {
    let path = project.root.join("package.json");
    let text = fs::read_to_string(path).ok()?;
    let manifest = serde_json::from_str::<serde_json::Value>(&text).ok()?;
    let scripts = manifest.get("scripts")?.as_object()?;
    let script = ["typecheck", "type-check"].into_iter().find(|name| {
        scripts.get(*name).is_some_and(|value| value.is_string())
            && !script_invokes_quality(scripts, name)
    })?;

    Some(TaskConfig {
        name: Some("TypeScript".to_owned()),
        command: PathBuf::from(package_manager(project, &manifest)),
        args: vec!["run".to_owned(), script.to_owned()],
        working_directory: None,
        env: BTreeMap::new(),
        required: true,
        extensions: vec![
            "astro".to_owned(),
            "js".to_owned(),
            "jsx".to_owned(),
            "ts".to_owned(),
            "tsx".to_owned(),
        ],
        config_files: vec![
            "package.json".to_owned(),
            "tsconfig.json".to_owned(),
            "pnpm-lock.yaml".to_owned(),
            "yarn.lock".to_owned(),
            "package-lock.json".to_owned(),
        ],
        parser: DiagnosticParser::Generic,
        timeout_seconds: None,
        max_output_bytes: None,
        requires_files: Vec::new(),
        outputs: Vec::new(),
        depends_on: Vec::new(),
        inputs: Vec::new(),
        cache: None,
        ..TaskConfig::default()
    })
}

/// Whether a required task runs Pawl, directly or through the root package scripts.
pub(crate) fn tasks_run_pawl(project: &Project, tasks: &BTreeMap<String, TaskConfig>) -> bool {
    let scripts = fs::read_to_string(project.root.join("package.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|manifest| manifest.get("scripts")?.as_object().cloned())
        .unwrap_or_default();
    let runs_pawl = |command: &str| crate::tools::command_mentions(command, "pawl");
    tasks
        .values()
        .filter(|task| task.required && task.enabled)
        .any(|task| {
            let command = std::iter::once(task.command.to_string_lossy().into_owned())
                .chain(task.args.iter().cloned())
                .collect::<Vec<_>>()
                .join(" ");
            task.parser == DiagnosticParser::PawlJson
            || runs_pawl(&command)
            // Another directory has its own scripts.
            || task.working_directory.is_none()
                && scripts.keys().any(|script| {
                    command_invokes_script(&command, script)
                        && script_reaches(&scripts, script, runs_pawl)
                })
        })
}

pub(crate) fn pawl_task(manager: &str) -> TaskConfig {
    let quiet: &[&str] = if manager == "pnpm" {
        &["--silent"]
    } else {
        &[]
    };
    TaskConfig {
        name: Some("Pawl".to_owned()),
        command: PathBuf::from(manager),
        args: quiet
            .iter()
            .chain(local_binary_prefix(manager))
            .chain(&["pawl", "check", "--ci", "--format", "json"])
            .map(|arg| (*arg).to_owned())
            .collect(),
        working_directory: None,
        env: BTreeMap::new(),
        required: true,
        extensions: Vec::new(),
        config_files: Vec::new(),
        parser: DiagnosticParser::PawlJson,
        timeout_seconds: None,
        max_output_bytes: None,
        requires_files: Vec::new(),
        outputs: Vec::new(),
        depends_on: Vec::new(),
        inputs: Vec::new(),
        cache: None,
        ..TaskConfig::default()
    }
}

fn pawl_hook(manager: &str) -> HookConfig {
    local_binary_hook(
        manager,
        "Check changed files with Pawl",
        &["pawl", "check", "--changed"],
        false,
    )
}

/// Arguments that run a binary of the project without downloading anything.
pub(crate) fn local_binary_prefix(manager: &str) -> &'static [&'static str] {
    match manager {
        "npm" => &["exec", "--no", "--"],
        "bun" => &["x", "--no-install"],
        _ => &["exec"],
    }
}

fn local_binary_hook(
    manager: &str,
    name: &str,
    arguments: &[&str],
    pass_hook_args: bool,
) -> HookConfig {
    let prefix = local_binary_prefix(manager);
    HookConfig {
        expose_push_range: false,
        steps: vec![HookStepConfig {
            name: Some(name.to_owned()),
            command: PathBuf::from(manager),
            args: prefix
                .iter()
                .chain(arguments)
                .map(|arg| (*arg).to_owned())
                .collect(),
            working_directory: None,
            env: BTreeMap::new(),
            pass_hook_args,
            covers: Vec::new(),
            inputs: Vec::new(),
            parser: DiagnosticParser::Generic,
        }],
    }
}

fn commit_check_hook() -> HookConfig {
    HookConfig {
        expose_push_range: false,
        steps: vec![HookStepConfig {
            name: Some("Validate commit message".to_owned()),
            command: PathBuf::from("quality"),
            args: vec!["commit".to_owned(), "check".to_owned()],
            working_directory: None,
            env: BTreeMap::new(),
            pass_hook_args: true,
            covers: Vec::new(),
            inputs: Vec::new(),
            parser: DiagnosticParser::Generic,
        }],
    }
}

pub(crate) fn detect_repository_hooks(project: &Project) -> BTreeMap<String, HookConfig> {
    let mut hooks = BTreeMap::new();
    if crate::commit::reads_commitlint_file(&project.root) {
        hooks.insert("commit-msg".to_owned(), commit_check_hook());
    }
    let path = project.root.join("package.json");
    let Some(manifest) = fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
    else {
        return hooks;
    };
    let manager = package_manager(project, &manifest);
    if declares_dependency(&manifest, "@santi020k/commitprompt") {
        hooks.insert(
            "commit-msg".to_owned(),
            local_binary_hook(
                manager,
                "Validate commit message",
                &["commitprompt", "validate", "--input"],
                true,
            ),
        );
    }
    if declares_dependency(&manifest, "@santi020k/pawl") {
        hooks.insert("pre-commit".to_owned(), pawl_hook(manager));
    }
    let Some(scripts) = manifest
        .get("scripts")
        .and_then(serde_json::Value::as_object)
    else {
        return hooks;
    };
    hooks.extend(
        [
            ("pre-commit", ["pre-commit", "precommit"]),
            ("pre-pull", ["pre-pull", "prepull"]),
            ("pre-push", ["pre-push", "prepush"]),
        ]
        .into_iter()
        .filter_map(|(event, candidates)| {
            let script = candidates.into_iter().find(|candidate| {
                scripts
                    .get(*candidate)
                    .and_then(serde_json::Value::as_str)
                    .is_some()
                    && !script_invokes_local_ci(scripts, candidate, &mut BTreeSet::new())
            })?;
            Some((
                event.to_owned(),
                HookConfig {
                    expose_push_range: false,
                    steps: vec![HookStepConfig {
                        name: Some(format!("Run {event} checks")),
                        command: PathBuf::from(manager),
                        args: vec!["run".to_owned(), script.to_owned()],
                        working_directory: None,
                        env: BTreeMap::new(),
                        pass_hook_args: false,
                        covers: Vec::new(),
                        inputs: Vec::new(),
                        parser: DiagnosticParser::Generic,
                    }],
                },
            ))
        }),
    );
    hooks
}

pub(crate) fn declares_dependency(manifest: &serde_json::Value, name: &str) -> bool {
    [
        "dependencies",
        "devDependencies",
        "optionalDependencies",
        "peerDependencies",
    ]
    .into_iter()
    .any(|field| {
        manifest
            .get(field)
            .and_then(serde_json::Value::as_object)
            .is_some_and(|deps| deps.contains_key(name))
    })
}

pub(crate) fn project_package_manager(project: &Project) -> &'static str {
    let manifest = fs::read_to_string(project.root.join("package.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .unwrap_or_default();
    match package_manager(project, &manifest) {
        "pnpm" => "pnpm",
        "yarn" => "yarn",
        "bun" => "bun",
        _ => "npm",
    }
}

pub(crate) fn package_manager<'a>(project: &Project, manifest: &'a serde_json::Value) -> &'a str {
    manifest
        .get("packageManager")
        .and_then(|value| value.as_str())
        .and_then(|value| value.split('@').next())
        .filter(|value| matches!(*value, "pnpm" | "yarn" | "npm" | "bun"))
        .unwrap_or_else(|| {
            if project.root.join("pnpm-lock.yaml").exists() {
                "pnpm"
            } else if project.root.join("yarn.lock").exists() {
                "yarn"
            } else if project.root.join("bun.lock").exists()
                || project.root.join("bun.lockb").exists()
            {
                "bun"
            } else {
                "npm"
            }
        })
}

fn invokes_quality_check(command: &str) -> bool {
    // Cargo may put more launcher flags between the package and the subcommand.
    if command.contains("quality-cli") && command.contains(" check") {
        return true;
    }
    let words = shell_words(command);
    let words = words.iter().map(String::as_str).collect::<Vec<_>>();
    words.iter().enumerate().any(|(index, word)| {
        if word.len() < command.len()
            && word.contains(char::is_whitespace)
            && invokes_quality_check(word)
        {
            return true;
        }
        let mut args = &words[index + 1..];
        // `cargo run --package quality [options] -- check` passes what follows `--`.
        if index > 0 && matches!(words[index - 1], "-p" | "--package") {
            args = args
                .iter()
                .position(|word| *word == "--")
                .map_or(&[][..], |separator| &args[separator + 1..]);
        }
        Path::new(word)
            .file_name()
            .is_some_and(|name| name == "quality" || name == "quality-cli")
            && matches!(
                args,
                ["check", ..]
                    | ["--root=." | "--root=./", "check", ..]
                    | ["--root", "." | "./", "check", ..]
            )
    })
}

pub(crate) fn script_invokes_quality(
    scripts: &serde_json::Map<String, serde_json::Value>,
    script: &str,
) -> bool {
    script_reaches(scripts, script, invokes_quality_check)
}

/// Whether a script, or one that it runs, has a command that matches.
fn script_reaches(
    scripts: &serde_json::Map<String, serde_json::Value>,
    script: &str,
    matches: impl Fn(&str) -> bool,
) -> bool {
    let mut pending = vec![script.to_owned()];
    let mut seen = BTreeSet::new();
    while let Some(name) = pending.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        let Some(command) = scripts.get(&name).and_then(|value| value.as_str()) else {
            continue;
        };
        if matches(command) {
            return true;
        }
        // Running a named script may also run its pre/post lifecycle scripts.
        pending.extend([format!("pre{name}"), format!("post{name}")]);
        pending.extend(
            scripts
                .keys()
                .filter(|id| command_invokes_script(command, id))
                .cloned(),
        );
    }
    false
}

fn script_invokes_local_ci(
    scripts: &serde_json::Map<String, serde_json::Value>,
    script: &str,
    visiting: &mut BTreeSet<String>,
) -> bool {
    if !visiting.insert(script.to_owned()) {
        return false;
    }
    let invokes_local_ci = scripts
        .get(script)
        .and_then(|value| value.as_str())
        .is_some_and(|command| {
            invokes_local_ci_command(command)
                || scripts.keys().any(|dependency| {
                    command_invokes_script(command, dependency)
                        && script_invokes_local_ci(scripts, dependency, visiting)
                })
        });
    visiting.remove(script);
    invokes_local_ci
}

fn invokes_local_ci_command(command: &str) -> bool {
    let words = shell_words(command);
    // A quoted argument can itself be a command, as in `concurrently "quality pull"`.
    // Each such word is shorter than the command it came from, so this ends.
    words
        .iter()
        .any(|word| word.contains(char::is_whitespace) && invokes_local_ci_command(word))
        || invokes_local_ci_words(&words.iter().map(String::as_str).collect::<Vec<_>>())
}

fn invokes_local_ci_words(words: &[&str]) -> bool {
    let quality = words.iter().position(|word| {
        std::path::Path::new(word)
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|name| matches!(name, "quality" | "quality-cli"))
    });
    quality.is_some_and(|index| {
        let args = &words[index + 1..];
        // A cargo launcher may separate its options with `--`.
        let command = args.strip_prefix(&["--"]).unwrap_or(args);
        let command = match command {
            ["--root", _, rest @ ..] => rest,
            [option, rest @ ..] if option.starts_with("--root=") => rest,
            rest => rest,
        };
        args.windows(2)
            .any(|pair| matches!(pair, ["ci", "local"] | ["hooks", "run"]))
            || command.first() == Some(&"pull")
    })
}

/// Splits a script into words as a POSIX shell would: quoted spans and
/// escaped characters stay in their word, and the control operators
/// `; & | ( )` separate words like whitespace does.
pub(crate) fn shell_words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut characters = command.chars();
    while let Some(character) = characters.next() {
        match character {
            '\'' => {
                in_word = true;
                for quoted in characters.by_ref() {
                    if quoted == '\'' {
                        break;
                    }
                    word.push(quoted);
                }
            }
            '"' => {
                in_word = true;
                while let Some(quoted) = characters.next() {
                    match quoted {
                        '"' => break,
                        '\\' => match characters.next() {
                            Some(escaped @ ('"' | '\\' | '$' | '`')) => word.push(escaped),
                            Some('\n') | None => {}
                            Some(other) => {
                                word.push('\\');
                                word.push(other);
                            }
                        },
                        other => word.push(other),
                    }
                }
            }
            '\\' => {
                in_word = true;
                if let Some(escaped) = characters.next().filter(|escaped| *escaped != '\n') {
                    word.push(escaped);
                }
            }
            separator
                if separator.is_ascii_whitespace()
                    || matches!(separator, ';' | '&' | '|' | '(' | ')') =>
            {
                if std::mem::take(&mut in_word) {
                    words.push(std::mem::take(&mut word));
                }
            }
            other => {
                in_word = true;
                word.push(other);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    words
}

pub(crate) fn command_invokes_script(command: &str, script: &str) -> bool {
    // Keep argument searches within one command. In `npm run lint && biome check`,
    // "check" names the Biome operation, even if a package script has that name.
    command.split([';', '&', '|', '(', ')', '\n']).any(|step| {
        let tokens: Vec<_> = step
            .split(|character: char| {
                character.is_ascii_whitespace() || matches!(character, '"' | '\'')
            })
            .filter(|token| !token.is_empty())
            .collect();
        tokens.iter().enumerate().any(|(index, token)| {
            let args = &tokens[index + 1..];
            match *token {
                "run" | "run-script" => {
                    args.iter().find(|arg| !arg.starts_with('-')) == Some(&script)
                }
                "run-s" | "run-p" | "npm-run-all" | "npm-run-all2" => args.iter().any(|arg| {
                    *arg == script
                        || arg.strip_suffix('*').is_some_and(|prefix| {
                            !arg.starts_with('-') && script.starts_with(prefix)
                        })
                }),
                "yarn" | "pnpm" | "bun" => {
                    args.first() == Some(&script)
                        && !crate::task_import::manager_builtin(token, script)
                }
                "npm" if matches!(script, "test" | "start" | "restart" | "stop") => {
                    args.first() == Some(&script)
                }
                _ => false,
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_step_inputs_are_source_check_repository_paths() {
        let hook = |event: &str, inputs: &str| {
            Config::parse_yaml(&format!(
                "version: 1\nhooks:\n  {event}:\n    steps:\n      - command: cargo\n        args: [test]\n        inputs: {inputs}\n"
            ))
            .and_then(|config| config.validate())
        };
        hook("pre-push", "[src/, Cargo.toml, 'crates/**/*.rs']").unwrap();
        hook("pre-commit", "[src]").unwrap();
        let error = hook("commit-msg", "[src]").unwrap_err().to_string();
        assert!(error.contains("only pre-commit and pre-push"), "{error}");
        for input in ["../outside", "/abs", "':(exclude)src'", "'!src'", "''"] {
            assert!(hook("pre-push", &format!("[{input}]")).is_err(), "{input}");
        }
        let config = Config::parse_yaml(
            "version: 1\nhooks:\n  pre-push:\n    steps:\n      - command: cargo\n",
        )
        .unwrap();
        assert!(config.hooks["pre-push"].steps[0].inputs.is_empty());
        assert!(!config.to_yaml().unwrap().contains("inputs"));
    }

    #[test]
    fn recursive_hook_detection_keeps_quoted_root_paths_whole() {
        for command in [
            r#"quality --root "/tmp/my repo" pull -- --ff-only"#,
            r#"quality --root="/tmp/my repo" pull"#,
            "quality --root '/tmp/my repo' pull",
            r"quality --root /tmp/my\ repo pull",
            "quality --root=. pull -- --ff-only",
            "cargo run -q -p quality-cli -- --root . pull",
            "cargo run -q -p quality -- --root . pull",
            "quality --root . ci local",
            r#"concurrently "quality --root '/tmp/my repo' pull" "echo done""#,
            "npm test && quality hooks run pre-push",
        ] {
            assert!(invokes_local_ci_command(command), "{command}");
        }
        for command in [
            "git diff --check HEAD",
            r#"quality --root "/tmp/pull dir" check"#,
            "quality check --format json",
            r#"echo "pull" && quality fix"#,
        ] {
            assert!(!invokes_local_ci_command(command), "{command}");
        }
        assert_eq!(
            shell_words(r#"a "b c"d 'e "f"' g\ h;i|j"#),
            ["a", "b cd", "e \"f\"", "g h", "i", "j"]
        );
    }

    #[test]
    fn yaml_configuration_preserves_aliases_strings_and_round_trips() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("quality.yml");
        fs::write(
            &path,
            r#"version: 1
output: json
tools:
  cspell: &policy
    enabled: false
    reason: Spelling and linting run in the editor.
    required: true
  eslint: *policy
tasks:
  example:
    command: node
    args: ['on', 'off', 'true', 'null', '0123', '${{ github.ref }}', 'hello world']
    required: false
    reason: The example is informational.
hooks:
  pre-push:
    steps:
      - command: node
        args:
          - |-
            console.log('first');
            console.log('second');
"#,
        )
        .unwrap();
        let config = Config::load_or_default(directory.path()).unwrap();
        assert_eq!(config.tool("eslint").enabled, Some(false));
        assert_eq!(config.tool("eslint").required, Some(true));
        assert_eq!(
            config.tasks["example"].args,
            [
                "on",
                "off",
                "true",
                "null",
                "0123",
                "${{ github.ref }}",
                "hello world"
            ]
        );
        assert_eq!(
            config.hooks["pre-push"].steps[0].args,
            ["console.log('first');\nconsole.log('second');"]
        );
        let expected = serde_json::to_value(&config).unwrap();
        fs::write(&path, yaml_serde::to_string(&config).unwrap()).unwrap();
        let reloaded = Config::load_or_default(directory.path()).unwrap();
        assert_eq!(serde_json::to_value(reloaded).unwrap(), expected);
    }

    #[test]
    fn yaml_configuration_rejects_ambiguous_or_invalid_input() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("quality.yml");
        for text in [
            "version: 1\nversion: 1\n",
            "version: 1\nunknown_field: true\n",
            "version: 1\ntools: [\n",
            "version: 1\ntools: *missing\n",
            "version: 1\n---\nversion: 1\n",
            "version: 1\ntools:\n  cspell:\n    enabled: 'false'\n",
        ] {
            fs::write(&path, text).unwrap();
            assert!(
                Config::load_or_default(directory.path()).is_err(),
                "must reject {text:?}"
            );
        }
    }

    #[test]
    fn output_limits_must_be_greater_than_zero() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("quality.yml");
        for (text, id) in [
            (
                "version: 1\ntasks:\n  report:\n    command: report\n    max_output_bytes: 0\n",
                "report",
            ),
            (
                "version: 1\ncustom:\n  scanner:\n    command: scanner\n    max_output_bytes: 0\n",
                "scanner",
            ),
        ] {
            fs::write(&path, text).unwrap();
            // `custom` is accepted explicitly, so this runs the same way on Quality 6.
            let error = Config::from_text_with(text, &path, Legacy::Accept).unwrap_err();
            assert!(
                format!("{error:#}").contains(&format!(
                    "max_output_bytes for `{id}` must be greater than zero"
                )),
                "{error:#}"
            );
        }
    }

    #[test]
    fn legacy_custom_adapters_load_as_file_scoped_tasks() {
        let text = "version: 1\ncustom:\n  acme:\n    name: ACME\n    command: ./acme\n    enabled: false\n    required: false\n    extensions: [acme]\n    config_files: [acme.toml]\n    parser: github-annotations\n    check_args: [scan]\n    format_check_args: [verify]\n    format_args: [format]\n    fix_args: [fix]\n    install_hint: Install ACME.\n    timeout_seconds: 30\n    max_output_bytes: 100\n";
        // `quality migrate` reads old input this way to convert it.
        let load =
            |text: &str| Config::from_text_with(text, Path::new("quality.yml"), Legacy::Accept);
        let config = load(text).unwrap();
        assert!(config.legacy_custom.is_none());
        let expected: TaskConfig = yaml_serde::from_str(
            "name: ACME\ncommand: ./acme\nenabled: false\nrequired: false\nextensions: [acme]\nconfig_files: [acme.toml]\nparser: github-annotations\nargs: [scan]\nfile_mode: append\nformat_check_args: [verify]\nformat_args: [format]\nfix_args: [fix]\ninstall_hint: Install ACME.\ntimeout_seconds: 30\nmax_output_bytes: 100\n",
        )
        .unwrap();
        assert_eq!(config.tasks["acme"], expected);
        // The loaded configuration writes the Quality 6 form.
        let yaml = config.to_yaml().unwrap();
        assert!(
            !yaml.contains("custom") && yaml.contains("file_mode: append"),
            "{yaml}"
        );

        let project = "version: 1\ncustom:\n  scan:\n    command: scan\n    file_mode: project\n";
        let config = load(project).unwrap();
        assert_eq!(config.tasks["scan"].file_mode, Some(FileMode::Project));
        assert!(config.tasks["scan"].enabled);

        for (text, message) in [
            (
                "version: 1\ncustom:\n  swiftlint:\n    command: x\n",
                "conflicts with a built-in",
            ),
            (
                "version: 1\ntasks:\n  scan:\n    command: x\ncustom:\n  scan:\n    command: y\n",
                "quality migrate --write",
            ),
            (
                "version: 1\ncustom:\n  scan:\n    command: ''\n",
                "custom tool `scan` must define a non-empty command",
            ),
        ] {
            let error = load(text).unwrap_err();
            assert!(format!("{error:#}").contains(message), "{error:#}");
        }
    }

    #[test]
    fn quality_6_rejects_custom_and_way_aliases_with_guidance() {
        let path = Path::new("quality.yml");
        let custom = "version: 1\ncustom:\n  acme-lint:\n    command: ./acme-lint\n";
        let error = format!(
            "{:#}",
            Config::from_text_with(custom, path, Legacy::Reject).unwrap_err()
        );
        for expected in [
            "acme-lint",
            "removed in Quality 6",
            "quality migrate --write",
        ] {
            assert!(error.contains(expected), "{expected}: {error}");
        }
        // Normal loading rejects it; only `quality migrate` accepts it to convert it.
        assert!(Config::from_text(custom, path).is_err());
        let config = Config::from_text_with(custom, path, Legacy::Accept).unwrap();
        assert!(config.legacy_custom.is_none());
        let task = &config.tasks["acme-lint"];
        assert_eq!(task.command, Path::new("./acme-lint"));
        assert_eq!(task.file_mode, Some(FileMode::Append));
        let empty = "version: 1\ncustom: {}\n";
        assert!(
            format!("{:#}", Config::from_text(empty, path).unwrap_err())
                .contains("Remove the empty `custom` section")
        );
        assert!(Config::from_text_with(empty, path, Legacy::Accept).is_ok());

        for alias in crate::extends::LEGACY_WAY_ALIASES {
            let text = format!("version: 1\nextends: '{alias}'\n");
            let error = format!(
                "{:#}",
                Config::from_text_with(&text, path, Legacy::Reject).unwrap_err()
            );
            assert!(
                error.contains(crate::extends::CANONICAL_WAY),
                "{alias}: {error}"
            );
            assert!(Config::from_text(&text, path).is_err(), "{alias}");
            let accepted = Config::from_text_with(&text, path, Legacy::Accept).unwrap();
            assert!(accepted.tasks.contains_key("pawl"), "{alias}");
        }
        for name in ["@santi020k/way", crate::extends::CANONICAL_WAY] {
            let text = format!("version: 1\nextends: '{name}'\n");
            assert!(Config::from_text_with(&text, path, Legacy::Reject).is_ok());
        }
    }

    #[test]
    fn disabled_tools_and_tasks_need_a_reason_except_for_historical_reads() {
        let path = Path::new("quality.yml");
        for (text, message) in [
            (
                "tools:\n  eslint: off\n",
                "tool `eslint` is disabled without a reason",
            ),
            (
                "tools:\n  eslint: {enabled: false, reason: ' '}\n",
                "tools.eslint: {",
            ),
            (
                "tasks:\n  lint: off\n",
                "task `lint` is disabled without a reason",
            ),
            (
                "tools:\n  eslint: {reason: Covered by Pawl.}\n",
                "tool `eslint` has a `reason`",
            ),
            (
                "tools:\n  biome: reported\n",
                "tool `biome` is left out of `quality check` without a reason; document why with `tools.biome: { check: false, reason: \"…\" }` (the `reported` shorthand",
            ),
            (
                "tools:\n  biome: {required: false, reason: ''}\n",
                "tool `biome` is optional without a reason",
            ),
            (
                "tasks:\n  lint: {command: make, required: false}\n",
                "task `lint` is optional without a reason; document why with `tasks.lint: { required: false, reason: \"…\" }`",
            ),
            (
                "tasks:\n  lint: {command: make, required: true, reason: Kept.}\n",
                "task `lint` has a `reason`",
            ),
            (
                "profile: minimal\n",
                "`profile: minimal` turns off the automatic checks without a reason",
            ),
            (
                "profile: minimal\nprofile_reason: '  '\n",
                "`profile_reason: \"…\"`",
            ),
            (
                "profile: strict\nprofile_reason: Kept.\n",
                "but the profile is `strict`",
            ),
            (
                "profile_reason: Kept.\n",
                "but the profile is `recommended`",
            ),
        ] {
            let text = format!("version: 1\n{text}");
            let error = format!("{:#}", Config::from_text(&text, path).unwrap_err());
            assert!(error.contains(message), "{message}: {error}");
            assert!(
                Config::from_text_with(&text, path, Legacy::Accept).is_ok(),
                "{text}"
            );
        }
        let documented = "version: 1\nprofile: minimal\nprofile_reason: CI runs the repository checks.\ntools:\n  eslint: {enabled: false, reason: Pawl lints the JavaScript.}\n  biome: {required: false, check: false, reason: The format script checks it.}\ntasks:\n  lint: {enabled: false, reason: The editor runs it.}\n  e2e: {command: make, required: false, reason: The browsers are flaky.}\n";
        let config = Config::from_text(documented, path).unwrap();
        assert_eq!(
            config.tool("eslint").reason.as_deref(),
            Some("Pawl lints the JavaScript.")
        );
        assert_eq!(config.tool("biome").check, Some(false));
        assert_eq!(
            config.profile_reason.as_deref(),
            Some("CI runs the repository checks.")
        );
        assert!(config.undocumented_opt_outs().is_empty());
        // Explicit defaults and an implicit profile need no reason.
        let defaults = "version: 1\nprofile: recommended\ntools:\n  biome: {enabled: true, check: true, required: true}\ntasks:\n  lint: {command: make, required: true}\n";
        assert!(Config::from_text(defaults, path).is_ok());
    }

    #[test]
    fn generated_policies_document_their_exceptions() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("package.json"),
            r#"{"scripts":{"verify":"eslint ."},"devDependencies":{"eslint":"9.0.0"}}"#,
        )
        .unwrap();
        fs::write(
            directory.path().join("eslint.config.js"),
            "export default [];\n",
        )
        .unwrap();
        fs::create_dir_all(directory.path().join(".github/workflows")).unwrap();
        fs::write(
            directory.path().join(".github/workflows/ci.yml"),
            "on: push\njobs: {}\n",
        )
        .unwrap();
        let project = Project::discover(directory.path()).unwrap();
        for profile in [
            crate::cli::PresetProfile::Minimal,
            crate::cli::PresetProfile::Recommended,
        ] {
            for expanded in [false, true] {
                let text = starter(&project, GateProfile::Auto, profile, expanded).unwrap();
                assert!(text.contains("check: false"), "{text}");
                let config = Config::from_text(&text, Path::new("quality.yml"))
                    .unwrap_or_else(|error| panic!("{error:#}\n{text}"));
                assert!(config.undocumented_opt_outs().is_empty(), "{text}");
                assert_eq!(config.tool("actionlint").required, Some(false), "{text}");
            }
        }
        let text = format!(
            "version: 1\nprofile: minimal\nprofile_reason: {}\n",
            generated_profile_reason(crate::cli::PresetProfile::Minimal).unwrap()
        );
        assert!(Config::from_text(&text, Path::new("quality.yml")).is_ok());
    }

    #[test]
    fn task_defaults_serialize_as_before() {
        let task: TaskConfig = yaml_serde::from_str("command: make\n").unwrap();
        assert_eq!(
            task,
            TaskConfig {
                command: PathBuf::from("make"),
                ..TaskConfig::default()
            }
        );
        assert_eq!(
            yaml_serde::to_string(&task).unwrap(),
            "command: make\nrequired: true\nparser: generic\n"
        );
        let disabled: TaskConfig = yaml_serde::from_str("command: make\nenabled: false\n").unwrap();
        assert!(
            yaml_serde::to_string(&disabled)
                .unwrap()
                .contains("enabled: false")
        );
        assert!(!task.supports_format_or_fix());
    }

    #[test]
    fn published_schema_describes_every_task_field() {
        let schema: serde_json::Value = serde_json::from_str(include_str!(
            "../../../apps/site/public/quality.schema.json"
        ))
        .unwrap();
        let properties = schema["$defs"]["task"]["properties"].as_object().unwrap();
        let task = TaskConfig {
            name: Some(String::new()),
            working_directory: Some(PathBuf::new()),
            env: BTreeMap::from([(String::new(), String::new())]),
            outputs: vec![String::new()],
            requires_files: vec![String::new()],
            args: vec![String::new()],
            extensions: vec![String::new()],
            config_files: vec![String::new()],
            depends_on: vec![String::new()],
            inputs: vec![String::new()],
            timeout_seconds: Some(1),
            max_output_bytes: Some(1),
            cache: Some(true),
            enabled: false,
            file_mode: Some(FileMode::Append),
            format_check_args: Some(Vec::new()),
            format_args: Some(Vec::new()),
            fix_args: Some(Vec::new()),
            install_hint: Some(String::new()),
            ..TaskConfig::default()
        };
        let value = serde_json::to_value(task).unwrap();
        for field in value.as_object().unwrap().keys() {
            assert!(
                properties.contains_key(field),
                "schema lacks tasks.*.{field}"
            );
        }
        assert!(schema["properties"].get("custom").is_none());
        assert!(schema["$defs"].get("customTool").is_none());
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(
            schema["properties"]["extends"]["not"]["enum"],
            serde_json::json!(crate::extends::LEGACY_WAY_ALIASES)
        );
    }

    #[test]
    fn git_selection_flags_disable_the_file_pass_cache() {
        let args = |words: &[&str]| {
            words
                .iter()
                .map(|word| (*word).to_owned())
                .collect::<Vec<_>>()
        };
        for selecting in [
            &["pawl", "check", "--changed"][..],
            &["check", "--changed=origin/main"],
            &["check", "--staged"],
            &["pawl", "check", "--since", "origin/main"],
            &["pawl", "check", "--since=origin/main"],
        ] {
            let task = TaskConfig {
                args: args(selecting),
                inputs: vec!["src/".to_owned()],
                cache: Some(true),
                ..TaskConfig::default()
            };
            assert!(selects_files_from_git(&task.args), "{selecting:?}");
            assert!(!task.cacheable(), "{selecting:?}");
        }
        for ordinary in [
            &["pawl", "check"][..],
            &["check", "--sincere"],
            &["check", "--since-origin"],
            &["check", "since=origin/main"],
            &["check", "-since", "origin/main"],
            &["check", "origin/main..HEAD"],
        ] {
            let task = TaskConfig {
                args: args(ordinary),
                inputs: vec!["src/".to_owned()],
                cache: Some(true),
                ..TaskConfig::default()
            };
            assert!(!selects_files_from_git(&task.args), "{ordinary:?}");
            assert!(task.cacheable(), "{ordinary:?}");
        }
    }

    #[test]
    fn edit_distance_handles_insertions_and_transpositions() {
        assert_eq!(edit_distance("swiftlint", "swiftlint"), 0);
        assert_eq!(edit_distance("swfitlint", "swiftlint"), 2);
        assert_eq!(edit_distance("ktlin", "ktlint"), 1);
    }

    #[test]
    fn published_schema_lists_every_builtin_tool() {
        let schema: serde_json::Value = serde_json::from_str(include_str!(
            "../../../apps/site/public/quality.schema.json"
        ))
        .unwrap();
        let schema_tools: BTreeSet<_> = schema["properties"]["tools"]["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let catalog_tools: BTreeSet<_> = crate::tools::catalog()
            .into_iter()
            .map(|tool| tool.id)
            .collect();

        assert_eq!(schema_tools, catalog_tools);
    }
}
