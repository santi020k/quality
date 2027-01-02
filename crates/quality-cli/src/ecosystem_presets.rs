//! Opt-in `uses:` presets for quality.yml tasks and hook steps.
//!
//! A preset fills in only the fields that a task or hook step leaves out. Fields
//! written beside `uses` always win, so adopting a preset never changes what runs.
//! Presets expand on the YAML value before it becomes a typed [`Config`], which is
//! the only place where a written value can be told apart from a default.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;
use serde::Serialize;
use yaml_serde::{Mapping, Value};

use crate::config::{Config, DiagnosticParser, HookStepConfig, TaskConfig};

/// A shared quality gate that a task names with `uses`.
pub(crate) struct TaskPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub command: &'static str,
    pub args: &'static [&'static str],
    pub parser: DiagnosticParser,
}

/// A shared Git hook step that a step names with `uses`.
pub(crate) struct HookPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub command: &'static str,
    pub args: &'static [&'static str],
    parser: DiagnosticParser,
    pass_hook_args: bool,
}

/// Task presets. Every preset is required, like a task without `required: false`.
pub(crate) const TASK_PRESETS: &[TaskPreset] = &[
    TaskPreset {
        id: "pawl",
        name: "Pawl",
        command: "pnpm",
        args: &[
            "--silent", "exec", "pawl", "check", "--ci", "--format", "json",
        ],
        parser: DiagnosticParser::PawlJson,
    },
    TaskPreset {
        id: "astro-doctor",
        name: "Astro Doctor",
        command: "pnpm",
        args: &[
            "--silent",
            "exec",
            "astro-doctor",
            "--require-files",
            "--format",
            "github",
            "--no-telemetry",
            "--fail-on",
            "warning",
        ],
        parser: DiagnosticParser::GithubAnnotations,
    },
    TaskPreset {
        id: "og-audit",
        name: "Open Graph audit",
        command: "pnpm",
        args: &["--silent", "exec", "santi-og", "audit", "--json"],
        parser: DiagnosticParser::SantiOgJson,
    },
];

/// Hook step presets.
pub(crate) const HOOK_PRESETS: &[HookPreset] = &[
    HookPreset {
        id: "frozen-lockfile",
        name: "Verify the frozen lockfile",
        command: "pnpm",
        args: &[
            "install",
            "--frozen-lockfile",
            "--lockfile-only",
            "--ignore-scripts",
        ],
        parser: DiagnosticParser::Generic,
        pass_hook_args: false,
    },
    HookPreset {
        id: "stack-check",
        name: "Check tool versions",
        command: "quality",
        args: &["stack", "check"],
        parser: DiagnosticParser::Generic,
        pass_hook_args: false,
    },
    HookPreset {
        id: "actionlint",
        name: "Check GitHub Actions workflows",
        command: "quality",
        args: &["check", "--only", "actionlint", "--require-checks"],
        parser: DiagnosticParser::Generic,
        pass_hook_args: false,
    },
    HookPreset {
        id: "pawl-changed",
        name: "Check changed files with Pawl",
        command: "pnpm",
        args: &[
            "--silent",
            "exec",
            "pawl",
            "check",
            "--changed",
            "--ci",
            "--format",
            "json",
        ],
        parser: DiagnosticParser::PawlJson,
        pass_hook_args: false,
    },
    HookPreset {
        id: "commit-check",
        name: "Validate commit message",
        command: "quality",
        args: &["commit", "check"],
        parser: DiagnosticParser::Generic,
        pass_hook_args: true,
    },
    HookPreset {
        id: "whitespace-check",
        name: "Check local edits for whitespace errors",
        command: "git",
        args: &["diff", "--check", "HEAD", "--"],
        parser: DiagnosticParser::Generic,
        pass_hook_args: false,
    },
];

impl TaskPreset {
    fn defaults(&self) -> Vec<(&'static str, Value)> {
        vec![
            ("name", string(self.name)),
            ("command", string(self.command)),
            ("args", strings(self.args)),
            ("required", Value::Bool(true)),
            ("parser", parser_value(self.parser)),
        ]
    }

    /// Whether the task runs exactly this preset's command and reads its report.
    fn matches(&self, task: &TaskConfig) -> bool {
        task.command.as_path() == Path::new(self.command)
            && task.args == self.args
            && task.parser == self.parser
    }
}

impl HookPreset {
    fn defaults(&self) -> Vec<(&'static str, Value)> {
        vec![
            ("name", string(self.name)),
            ("command", string(self.command)),
            ("args", strings(self.args)),
            ("parser", parser_value(self.parser)),
            ("pass_hook_args", Value::Bool(self.pass_hook_args)),
        ]
    }

    fn matches(&self, step: &HookStepConfig) -> bool {
        step.command.as_path() == Path::new(self.command)
            && step.args == self.args
            && (self.parser == DiagnosticParser::Generic || step.parser == self.parser)
            && (!self.pass_hook_args || step.pass_hook_args)
    }
}

pub(crate) fn task_preset(id: &str) -> Option<&'static TaskPreset> {
    TASK_PRESETS.iter().find(|preset| preset.id == id)
}

pub(crate) fn hook_preset(id: &str) -> Option<&'static HookPreset> {
    HOOK_PRESETS.iter().find(|preset| preset.id == id)
}

fn string(text: &str) -> Value {
    Value::String(text.to_owned())
}

fn strings(items: &[&str]) -> Value {
    Value::Sequence(items.iter().map(|item| string(item)).collect())
}

fn parser_value(parser: DiagnosticParser) -> Value {
    yaml_serde::to_value(parser).unwrap_or(Value::Null)
}

fn key(name: &str) -> Value {
    string(name)
}

fn names<T>(presets: &[T], id: impl Fn(&T) -> &'static str) -> String {
    presets.iter().map(id).collect::<Vec<_>>().join(", ")
}

/// Which entries of a loaded quality.yml named a preset.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct PresetUses {
    pub tasks: BTreeMap<String, &'static str>,
    /// By hook event and zero-based step index.
    pub hook_steps: BTreeMap<(String, usize), &'static str>,
}

impl PresetUses {
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty() && self.hook_steps.is_empty()
    }
}

/// Parses quality.yml text and expands its presets, or returns `None` when it names none.
/// Text that is not valid YAML also returns `None`, so the typed parser reports the error.
pub(crate) fn expand_text(text: &str) -> Result<Option<(Value, PresetUses)>> {
    let Ok(mut value) = yaml_serde::from_str::<Value>(text) else {
        return Ok(None);
    };
    // Keep the typed YAML parser and its source locations for expanded files.
    let original = value.clone();
    crate::compact::expand(&mut value)?;
    let uses = expand(&mut value)?;
    Ok((!uses.is_empty() || value != original).then_some((value, uses)))
}

/// Replaces each `uses` with the preset fields that the entry does not write itself.
pub(crate) fn expand(config: &mut Value) -> Result<PresetUses> {
    let mut uses = PresetUses::default();
    let Some(root) = config.as_mapping_mut() else {
        return Ok(uses);
    };
    if let Some(tasks) = root.get_mut(key("tasks")).and_then(Value::as_mapping_mut) {
        for (id, task) in tasks.iter_mut() {
            let id = id.as_str().unwrap_or_default().to_owned();
            let Some(task) = task.as_mapping_mut() else {
                continue;
            };
            let label = format!("task `{id}`");
            let Some(name) = take_uses(task, &label)? else {
                continue;
            };
            let Some(preset) = task_preset(&name) else {
                let hint = if hook_preset(&name).is_some() {
                    format!(" `{name}` is a hook step preset.")
                } else {
                    String::new()
                };
                anyhow::bail!(
                    "{label} uses unknown preset `{name}`.{hint} Task presets: {}",
                    names(TASK_PRESETS, |preset| preset.id)
                );
            };
            fill(task, preset.defaults());
            uses.tasks.insert(id, preset.id);
        }
    }
    if let Some(hooks) = root.get_mut(key("hooks")).and_then(Value::as_mapping_mut) {
        for (event, hook) in hooks.iter_mut() {
            let event = event.as_str().unwrap_or_default().to_owned();
            let Some(steps) = hook
                .as_mapping_mut()
                .and_then(|hook| hook.get_mut(key("steps")))
                .and_then(Value::as_sequence_mut)
            else {
                continue;
            };
            for (index, step) in steps.iter_mut().enumerate() {
                let Some(step) = step.as_mapping_mut() else {
                    continue;
                };
                let label = format!("step {} in hook `{event}`", index + 1);
                let Some(name) = take_uses(step, &label)? else {
                    continue;
                };
                let Some(preset) = hook_preset(&name) else {
                    let hint = if task_preset(&name).is_some() {
                        format!(" `{name}` is a task preset.")
                    } else {
                        String::new()
                    };
                    anyhow::bail!(
                        "{label} uses unknown preset `{name}`.{hint} Hook step presets: {}",
                        names(HOOK_PRESETS, |preset| preset.id)
                    );
                };
                fill(step, preset.defaults());
                uses.hook_steps.insert((event.clone(), index), preset.id);
            }
        }
    }
    Ok(uses)
}

fn take_uses(entry: &mut Mapping, label: &str) -> Result<Option<String>> {
    match entry.remove(key("uses")) {
        None => Ok(None),
        Some(Value::String(name)) => Ok(Some(name)),
        Some(_) => anyhow::bail!("`uses` for {label} must be a preset name"),
    }
}

fn fill(entry: &mut Mapping, defaults: Vec<(&'static str, Value)>) {
    for (name, value) in defaults {
        if !entry.contains_key(key(name)) {
            entry.insert(key(name), value);
        }
    }
}

/// The entry with `uses` first and without the fields that the preset already gives.
fn with_uses(entry: &Mapping, preset: &str, defaults: &[(&'static str, Value)]) -> Mapping {
    let mut compact = Mapping::new();
    compact.insert(key("uses"), string(preset));
    // Typed serialization omits empty arguments and absent labels. Both can
    // explicitly override nonempty preset defaults.
    if !entry.contains_key(key("args")) {
        compact.insert(key("args"), Value::Sequence(Vec::new()));
    }
    if !entry.contains_key(key("name")) {
        compact.insert(key("name"), Value::Null);
    }
    for (name, value) in entry {
        let redundant = defaults
            .iter()
            .any(|(field, default)| key(field) == *name && default == value);
        if !redundant {
            compact.insert(name.clone(), value.clone());
        }
    }
    compact
}

/// Puts `uses` back into a serialized configuration and leaves out what it implies,
/// so a rewritten quality.yml keeps following the preset.
pub(crate) fn compact(config: &mut Value, uses: &PresetUses) {
    let Some(root) = config.as_mapping_mut() else {
        return;
    };
    if let Some(tasks) = root.get_mut(key("tasks")).and_then(Value::as_mapping_mut) {
        for (id, preset) in &uses.tasks {
            let Some(preset) = task_preset(preset) else {
                continue;
            };
            if let Some(task) = tasks.get_mut(key(id)).and_then(Value::as_mapping_mut) {
                *task = with_uses(task, preset.id, &preset.defaults());
            }
        }
    }
    if let Some(hooks) = root.get_mut(key("hooks")).and_then(Value::as_mapping_mut) {
        for ((event, index), preset) in &uses.hook_steps {
            let Some(preset) = hook_preset(preset) else {
                continue;
            };
            let step = hooks
                .get_mut(key(event))
                .and_then(Value::as_mapping_mut)
                .and_then(|hook| hook.get_mut(key("steps")))
                .and_then(Value::as_sequence_mut)
                .and_then(|steps| steps.get_mut(*index))
                .and_then(Value::as_mapping_mut);
            if let Some(step) = step {
                *step = with_uses(step, preset.id, &preset.defaults());
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum PresetKind {
    Task,
    HookStep,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Target {
    Task(String),
    /// A hook event and a zero-based step index.
    HookStep(String, usize),
}

/// A task or hook step that runs exactly what a preset runs.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct Suggestion {
    pub kind: PresetKind,
    /// Such as `tasks.pawl` or `hooks.pre-push.steps[2]`, counting steps from 1.
    pub location: String,
    pub preset: &'static str,
    /// Fields that stay beside `uses` because they differ from the preset.
    pub overrides: Vec<String>,
    #[serde(skip)]
    pub target: Target,
}

/// The layout-preserving migration skips flow mappings and short hook lists.
/// In the reflowed preview we can replace these too. Hook lists are inherited
/// as a whole, so no individual step can be a partial override of a base step.
pub(crate) fn shorten_hooks(local: &mut Value, config: &Config, skipped: Vec<Suggestion>) {
    let mut uses = PresetUses::default();
    for suggestion in skipped {
        if let Target::HookStep(event, index) = suggestion.target
            && config.hooks[&event].steps[index].name.is_some()
        {
            uses.hook_steps.insert((event, index), suggestion.preset);
        }
    }
    compact(local, &uses);
}

/// An entry that already names a preset.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct Adopted {
    pub kind: PresetKind,
    pub location: String,
    pub preset: &'static str,
}

/// Preset use in one repository, for `quality tasks presets` and cross-repository adoption.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct PresetReport {
    pub adopted: Vec<Adopted>,
    pub suggestions: Vec<Suggestion>,
}

fn step_location(event: &str, index: usize) -> String {
    format!("hooks.{event}.steps[{}]", index + 1)
}

/// The fields left beside `uses` once the preset's own values are removed.
fn remaining(
    entry: &impl Serialize,
    preset: &str,
    defaults: &[(&'static str, Value)],
) -> Vec<String> {
    let Ok(value) = yaml_serde::to_value(entry) else {
        return Vec::new();
    };
    value
        .as_mapping()
        .map(|mapping| {
            with_uses(mapping, preset, defaults)
                .iter()
                .filter_map(|(name, _)| name.as_str())
                .filter(|name| *name != "uses")
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Tasks and hook steps that could name a preset without changing what runs. Only an
/// exact command, argument, and report-format match counts; other fields stay as overrides.
pub(crate) fn suggestions(config: &Config) -> Vec<Suggestion> {
    let mut found = Vec::new();
    for (id, task) in &config.tasks {
        if config.presets.tasks.contains_key(id) {
            continue;
        }
        let Some(preset) = TASK_PRESETS.iter().find(|preset| preset.matches(task)) else {
            continue;
        };
        found.push(Suggestion {
            kind: PresetKind::Task,
            location: format!("tasks.{id}"),
            preset: preset.id,
            overrides: remaining(task, preset.id, &preset.defaults()),
            target: Target::Task(id.clone()),
        });
    }
    for (event, hook) in &config.hooks {
        for (index, step) in hook.steps.iter().enumerate() {
            if config
                .presets
                .hook_steps
                .contains_key(&(event.clone(), index))
            {
                continue;
            }
            let Some(preset) = HOOK_PRESETS.iter().find(|preset| preset.matches(step)) else {
                continue;
            };
            found.push(Suggestion {
                kind: PresetKind::HookStep,
                location: step_location(event, index),
                preset: preset.id,
                overrides: remaining(step, preset.id, &preset.defaults()),
                target: Target::HookStep(event.clone(), index),
            });
        }
    }
    found
}

/// Preset use in a loaded configuration.
pub(crate) fn report_config(config: &Config) -> PresetReport {
    let tasks = config.presets.tasks.iter().map(|(id, preset)| Adopted {
        kind: PresetKind::Task,
        location: format!("tasks.{id}"),
        preset,
    });
    let steps = config
        .presets
        .hook_steps
        .iter()
        .map(|((event, index), preset)| Adopted {
            kind: PresetKind::HookStep,
            location: step_location(event, *index),
            preset,
        });
    PresetReport {
        adopted: tasks.chain(steps).collect(),
        suggestions: suggestions(config),
    }
}

/// Preset use in the repository at `root`. It reads quality.yml and changes nothing.
pub(crate) fn report(root: &Path) -> Result<PresetReport> {
    Ok(report_config(&Config::load_or_default(root)?))
}

/// One line for each suggestion, for `quality doctor`. A `custom` section or a removed Way alias
/// never gets here: loading refuses it with guidance to run `quality migrate`.
pub(crate) fn doctor_hints(config: &Config) -> Vec<String> {
    suggestions(config)
        .iter()
        .map(|suggestion| {
            format!(
                "Review {} for `uses: {}` with `quality tasks presets`.",
                suggestion.location, suggestion.preset
            )
        })
        .collect()
}

/// The result of rewriting quality.yml text to name presets.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Migration {
    #[serde(skip)]
    pub text: String,
    pub applied: Vec<Suggestion>,
    /// Entries that could not be rewritten without losing a comment or changing the result.
    pub skipped: Vec<Suggestion>,
}

/// Rewrites each suggested entry in place. Comments and formatting elsewhere stay as they
/// are, and an entry is rewritten only when the result loads to the same configuration.
pub(crate) fn migrate_text(text: &str, path: &Path) -> Result<Migration> {
    let original = Config::from_text(text, path)?;
    let expected = serde_json::to_value(&original)?;
    let mut current = text.to_owned();
    let mut applied = Vec::new();
    let mut skipped = Vec::new();
    for suggestion in suggestions(&original) {
        let accepted = drop_fields(&suggestion, &original)
            .and_then(|fields| edit(&current, &suggestion, &fields))
            .filter(|candidate| {
                Config::from_text(candidate, path)
                    .ok()
                    .and_then(|parsed| serde_json::to_value(parsed).ok())
                    .is_some_and(|parsed| parsed == expected)
            });
        match accepted {
            Some(candidate) => {
                current = candidate;
                applied.push(suggestion);
            }
            None => skipped.push(suggestion),
        }
    }
    Ok(Migration {
        text: current,
        applied,
        skipped,
    })
}

/// The written fields that the preset makes redundant.
fn drop_fields(suggestion: &Suggestion, config: &Config) -> Option<Vec<&'static str>> {
    let mut fields = vec!["command", "args"];
    match &suggestion.target {
        Target::Task(id) => {
            let task = config.tasks.get(id)?;
            let preset = task_preset(suggestion.preset)?;
            fields.push("parser");
            if task.name.as_deref() == Some(preset.name) {
                fields.push("name");
            }
            if task.required {
                fields.push("required");
            }
        }
        Target::HookStep(event, index) => {
            let step = config.hooks.get(event)?.steps.get(*index)?;
            let preset = hook_preset(suggestion.preset)?;
            if step.name.as_deref() == Some(preset.name) {
                fields.push("name");
            }
            if step.pass_hook_args == preset.pass_hook_args {
                fields.push("pass_hook_args");
            }
            if step.parser == preset.parser {
                fields.push("parser");
            }
        }
    }
    Some(fields)
}

fn indentation(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

fn is_comment(line: &str) -> bool {
    line.trim_start().starts_with('#')
}

/// The plain key of a `key: value` or `key:` line.
fn key_of(line: &str) -> Option<&str> {
    let (name, rest) = line.trim_start().split_once(':')?;
    let plain = !name.is_empty()
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'));
    (plain && (rest.is_empty() || rest.starts_with([' ', '\n', '\r']))).then_some(name)
}

/// Whether a `key:` line opens a nested block instead of holding a value.
fn opens_block(line: &str) -> bool {
    line.split_once(':').is_some_and(|(_, rest)| {
        let rest = rest.trim();
        rest.is_empty() || rest.starts_with('#')
    })
}

/// The end, exclusive, of the block that the line at `start` opens.
fn block_end(lines: &[&str], start: usize) -> usize {
    let indent = indentation(lines[start]);
    (start + 1..lines.len())
        .find(|&index| !is_blank(lines[index]) && indentation(lines[index]) <= indent)
        .unwrap_or(lines.len())
}

/// The line that opens the `name:` block among the direct children in `start..end`.
fn child_block(lines: &[&str], start: usize, end: usize, name: &str) -> Option<usize> {
    let indent = lines[start..end]
        .iter()
        .find(|line| !is_blank(line) && !is_comment(line))
        .map(|line| indentation(line))?;
    (start..end).find(|&index| {
        let line = lines[index];
        indentation(line) == indent && key_of(line) == Some(name) && opens_block(line)
    })
}

/// Drops blank lines from the end of `start..end`.
fn trim_end(lines: &[&str], start: usize, mut end: usize) -> usize {
    while end > start && is_blank(lines[end - 1]) {
        end -= 1;
    }
    end
}

struct Chunk {
    key: Option<String>,
    lines: Vec<String>,
}

/// Splits a block mapping into its properties, each with its continuation lines.
/// Comments at the property level stand alone, so they are always kept.
fn properties(body: &[String]) -> Option<(usize, Vec<Chunk>)> {
    let indent = body
        .iter()
        .find(|line| !is_blank(line) && !is_comment(line))
        .map(|line| indentation(line))?;
    let mut chunks: Vec<Chunk> = Vec::new();
    for line in body {
        let depth = indentation(line);
        if is_blank(line) || depth > indent {
            chunks.last_mut()?.lines.push(line.clone());
        } else if is_comment(line) {
            chunks.push(Chunk {
                key: None,
                lines: vec![line.clone()],
            });
        } else if depth == indent {
            chunks.push(Chunk {
                key: Some(key_of(line)?.to_owned()),
                lines: vec![line.clone()],
            });
        } else {
            return None;
        }
    }
    Some((indent, chunks))
}

/// The mapping in `body` with a `uses` line first and without `fields`. `prefix` starts
/// the `uses` line; without it, the line is indented like the other properties.
fn rebuild(prefix: Option<&str>, body: &[String], preset: &str, fields: &[&str]) -> Option<String> {
    let (indent, chunks) = properties(body)?;
    let mut text = match prefix {
        Some(prefix) => format!("{prefix}uses: {preset}\n"),
        None => format!("{}uses: {preset}\n", " ".repeat(indent)),
    };
    if !chunks
        .iter()
        .any(|chunk| chunk.key.as_deref() == Some("name"))
    {
        text.push_str(&format!("{}name: null\n", " ".repeat(indent)));
    }
    for chunk in chunks {
        let name = chunk.key.as_deref();
        if name == Some("uses") {
            return None;
        }
        if name.is_some_and(|name| fields.contains(&name)) {
            // A comment on a removed field would be lost.
            if chunk.lines[0].contains(" #")
                || chunk.lines[1..]
                    .iter()
                    .any(|line| line.contains(" #") || is_comment(line))
            {
                return None;
            }
            continue;
        }
        for line in chunk.lines {
            text.push_str(&line);
        }
    }
    Some(text)
}

fn owned(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|line| (*line).to_owned()).collect()
}

fn splice(lines: &[&str], start: usize, end: usize, replacement: &str) -> String {
    let mut text: String = lines[..start].concat();
    text.push_str(replacement);
    if !replacement.is_empty() && !replacement.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&lines[end..].concat());
    text
}

/// The text with one entry rewritten to name its preset, or `None` when its layout is
/// not one this conservative editor understands.
fn edit(text: &str, suggestion: &Suggestion, fields: &[&str]) -> Option<String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    match &suggestion.target {
        Target::Task(id) => {
            let tasks = child_block(&lines, 0, lines.len(), "tasks")?;
            let end = block_end(&lines, tasks);
            let entry = child_block(&lines, tasks + 1, end, id)?;
            let end = trim_end(&lines, entry + 1, block_end(&lines, entry));
            let rebuilt = rebuild(
                None,
                &owned(&lines[entry + 1..end]),
                suggestion.preset,
                fields,
            )?;
            Some(splice(&lines, entry + 1, end, &rebuilt))
        }
        Target::HookStep(event, index) => {
            let hooks = child_block(&lines, 0, lines.len(), "hooks")?;
            let end = block_end(&lines, hooks);
            let hook = child_block(&lines, hooks + 1, end, event)?;
            let end = block_end(&lines, hook);
            let steps = child_block(&lines, hook + 1, end, "steps")?;
            let end = trim_end(&lines, steps + 1, block_end(&lines, steps));
            let items = &lines[steps + 1..end];
            let sequence = items
                .iter()
                .find(|line| !is_blank(line) && !is_comment(line))
                .map(|line| indentation(line))?;
            let mut starts = Vec::new();
            for (offset, line) in items.iter().enumerate() {
                if is_blank(line) || is_comment(line) || indentation(line) != sequence {
                    continue;
                }
                let item = line.trim_start();
                if !item.starts_with("- ") {
                    return None;
                }
                starts.push(steps + 1 + offset);
            }
            let start = *starts.get(*index)?;
            let stop = trim_end(&lines, start, starts.get(index + 1).copied().unwrap_or(end));
            let first = lines[start];
            let after_dash = &first[sequence + 1..];
            let property = sequence + 1 + indentation(after_dash);
            if is_blank(&first[property..]) || is_comment(&first[property..]) {
                return None;
            }
            let mut body = vec![format!("{}{}", " ".repeat(property), &first[property..])];
            body.extend(owned(&lines[start + 1..stop]));
            if properties(&body)?.0 != property {
                return None;
            }
            let rebuilt = rebuild(Some(&first[..property]), &body, suggestion.preset, fields)?;
            Some(splice(&lines, start, stop, &rebuilt))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(text: &str) -> Result<Config> {
        Config::from_text(text, Path::new("quality.yml"))
    }

    #[test]
    fn task_presets_fill_only_missing_fields() {
        let config = load(
            "version: 1\ntasks:\n  pawl:\n    uses: pawl\n  site-doctor:\n    uses: astro-doctor\n    name: Site doctor\n    working_directory: apps/site\n    required: false\n    reason: The doctor is advisory.\n  og:\n    uses: og-audit\n    args: [--silent, exec, santi-og, audit, --json, --strict]\n",
        )
        .unwrap();
        let pawl = &config.tasks["pawl"];
        assert_eq!(pawl.name.as_deref(), Some("Pawl"));
        assert_eq!(pawl.command, Path::new("pnpm"));
        assert_eq!(
            pawl.args,
            [
                "--silent", "exec", "pawl", "check", "--ci", "--format", "json"
            ]
        );
        assert!(pawl.required);
        assert_eq!(pawl.parser, DiagnosticParser::PawlJson);

        let doctor = &config.tasks["site-doctor"];
        assert_eq!(doctor.name.as_deref(), Some("Site doctor"));
        assert_eq!(
            doctor.working_directory.as_deref(),
            Some(Path::new("apps/site"))
        );
        assert!(!doctor.required);
        assert_eq!(doctor.parser, DiagnosticParser::GithubAnnotations);
        assert_eq!(doctor.args.last().map(String::as_str), Some("warning"));

        let og = &config.tasks["og"];
        assert_eq!(og.args.last().map(String::as_str), Some("--strict"));
        assert_eq!(og.parser, DiagnosticParser::SantiOgJson);
        assert_eq!(config.presets.tasks["og"], "og-audit");
    }

    #[test]
    fn hook_presets_fill_steps() {
        let config = load(
            "version: 1\nhooks:\n  pre-push:\n    steps:\n      - uses: stack-check\n      - uses: frozen-lockfile\n        name: Lockfile\n      - uses: actionlint\n",
        )
        .unwrap();
        let steps = &config.hooks["pre-push"].steps;
        assert_eq!(steps[0].command, Path::new("quality"));
        assert_eq!(steps[0].args, ["stack", "check"]);
        assert_eq!(steps[1].name.as_deref(), Some("Lockfile"));
        assert_eq!(
            steps[1].args,
            [
                "install",
                "--frozen-lockfile",
                "--lockfile-only",
                "--ignore-scripts"
            ]
        );
        assert_eq!(steps[2].command, Path::new("quality"));
        assert_eq!(
            steps[2].args,
            ["check", "--only", "actionlint", "--require-checks"]
        );
        assert_eq!(
            config.presets.hook_steps[&("pre-push".to_owned(), 1)],
            "frozen-lockfile"
        );
    }

    #[test]
    fn hook_preset_overrides_survive_serialization() {
        let config = load(
            "hooks:\n  pre-commit: [{uses: pawl-changed, parser: generic}]\n  commit-msg: [{uses: commit-check, pass_hook_args: false}]\n",
        ).unwrap();
        let updated = load(&config.to_yaml().unwrap()).unwrap();
        assert_eq!(
            updated.hooks["pre-commit"].steps[0].parser,
            DiagnosticParser::Generic
        );
        assert!(!updated.hooks["commit-msg"].steps[0].pass_hook_args);
        assert_eq!(updated.presets, config.presets);
    }

    #[test]
    fn unknown_or_misplaced_presets_are_rejected() {
        for (text, message) in [
            (
                "version: 1\ntasks:\n  lint:\n    uses: eslint\n",
                "task `lint` uses unknown preset `eslint`",
            ),
            (
                "version: 1\ntasks:\n  lint:\n    uses: actionlint\n",
                "`actionlint` is a hook step preset",
            ),
            (
                "version: 1\nhooks:\n  pre-push:\n    steps:\n      - uses: pawl\n",
                "`pawl` is a task preset",
            ),
            (
                "version: 1\ntasks:\n  lint:\n    uses: [pawl]\n",
                "`uses` for task `lint` must be a preset name",
            ),
        ] {
            let error = format!("{:#}", load(text).unwrap_err());
            assert!(error.contains(message), "{error}");
        }
    }

    #[test]
    fn configurations_without_presets_parse_as_before() {
        let text = "version: 1\ntasks:\n  lint:\n    command: pnpm\n    args: [lint]\n";
        let config = load(text).unwrap();
        assert!(config.presets.is_empty());
        assert!(expand_text(text).unwrap().is_none());
        // A missing command is still an error without a preset.
        assert!(load("version: 1\ntasks:\n  lint:\n    args: [lint]\n").is_err());
    }

    #[test]
    fn serialized_configuration_keeps_uses_and_only_overrides() {
        let config = load(
            "version: 1\ntasks:\n  pawl:\n    uses: pawl\n    timeout_seconds: 60\nhooks:\n  pre-push:\n    steps:\n      - uses: frozen-lockfile\n",
        )
        .unwrap();
        let text = config.to_yaml().unwrap();
        assert!(text.contains("uses: pawl"), "{text}");
        assert!(text.contains("uses: frozen-lockfile"), "{text}");
        assert!(text.contains("timeout_seconds: 60"), "{text}");
        assert!(!text.contains("pawl-json"), "{text}");
        assert!(!text.contains("--frozen-lockfile"), "{text}");
        let reloaded = load(&text).unwrap();
        assert_eq!(
            serde_json::to_value(&reloaded).unwrap(),
            serde_json::to_value(&config).unwrap()
        );
        assert_eq!(reloaded.presets, config.presets);
    }

    #[test]
    fn compact_preserves_explicit_empty_arguments_and_unset_labels() {
        let original = load("version: 1\ntasks:\n  lint: {uses: pawl, args: [], name: null}\nhooks:\n  pre-push:\n    steps: [{uses: stack-check, args: [], name: null}]\n").unwrap();
        let reloaded = load(&original.to_yaml().unwrap()).unwrap();
        assert_eq!(
            serde_json::to_value(original).unwrap(),
            serde_json::to_value(reloaded).unwrap()
        );
    }

    #[test]
    fn suggestions_require_an_exact_command_match() {
        let config = load(
            "version: 1\ntasks:\n  pawl:\n    name: Shared policy\n    command: pnpm\n    args: [--silent, exec, pawl, check, --ci, --format, json]\n    required: true\n    parser: pawl-json\n  pawl-text:\n    command: pnpm\n    args: [--silent, exec, pawl, check, --ci, --format, json]\n  adopted:\n    uses: og-audit\nhooks:\n  pre-push:\n    steps:\n      - command: cargo\n        args: [run, --quiet, --, stack, check]\n      - command: quality\n        args: [stack, check]\n",
        )
        .unwrap();
        let report = report_config(&config);
        assert_eq!(report.adopted.len(), 1);
        assert_eq!(report.adopted[0].location, "tasks.adopted");
        let found: Vec<_> = report
            .suggestions
            .iter()
            .map(|suggestion| (suggestion.location.as_str(), suggestion.preset))
            .collect();
        assert_eq!(
            found,
            [
                ("tasks.pawl", "pawl"),
                ("hooks.pre-push.steps[2]", "stack-check")
            ]
        );
        assert_eq!(report.suggestions[0].overrides, ["name"]);
        assert_eq!(report.suggestions[1].overrides, ["name"]);
        assert_eq!(doctor_hints(&config).len(), 2);
    }

    #[test]
    fn bundled_way_hooks_keep_their_v1_behavior_without_local_migration_hints() {
        let inherited = load("version: 1\nextends: '@santi020k/way@1'\n").unwrap();
        // The original explicit steps freeze the v1 commands, labels and hook arguments.
        let original = load(
            r#"version: 1
extends: "@santi020k/way@1"
hooks:
  commit-msg:
    steps:
      - name: Validate commit message
        command: quality
        args: [commit, check]
        pass_hook_args: true
  pre-pull:
    steps:
      - name: Check local changes for whitespace errors
        command: git
        args: [diff, --check, HEAD, --]
"#,
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(&inherited).unwrap(),
            serde_json::to_value(&original).unwrap()
        );
        assert!(suggestions(&inherited).is_empty());
        assert_eq!(suggestions(&original).len(), 2);
        assert!(!inherited.to_yaml().unwrap().contains("hooks:"));
    }

    #[test]
    fn doctor_has_no_alias_hint_because_loading_refuses_removed_aliases() {
        let path = Path::new("quality.yml");
        let error = Config::from_text("version: 1\nextends: santi020k@1\n", path).unwrap_err();
        assert!(
            format!("{error:#}").contains("quality migrate --write"),
            "{error:#}"
        );
        let config = Config::from_text("version: 1\nextends: '@santi020k/way@1'\n", path).unwrap();
        let hints = doctor_hints(&config);
        assert!(
            !hints.iter().any(|hint| hint.contains("extends")),
            "{hints:?}"
        );
    }

    #[test]
    fn migration_rewrites_matches_and_keeps_comments_and_overrides() {
        let text = "\
# Repository policy
version: 1
tasks:
  pawl:
    # The shared policy
    name: Shared JavaScript and documentation policy
    command: pnpm
    args: [--silent, exec, pawl, check, --ci, --format, json]
    required: true
    parser: pawl-json
  astro-doctor:
    name: Astro Doctor
    command: pnpm
    args:
      - --silent
      - exec
      - astro-doctor
      - --require-files
      - --format
      - github
      - --no-telemetry
      - --fail-on
      - warning
    working_directory: apps/site
    parser: github-annotations

  custom:
    command: make
# Hooks
hooks:
  pre-push:
    steps:
      - name: Check tool versions
        command: quality
        args: [stack, check]
      - name: Verify the frozen lockfile
        command: pnpm
        args: [install, --frozen-lockfile, --lockfile-only, --ignore-scripts]
      - name: Lint workflows
        command: quality # keep this note
        args: [check, --only, actionlint, --require-checks]
";
        let migration = migrate_text(text, Path::new("quality.yml")).unwrap();
        let applied: Vec<_> = migration
            .applied
            .iter()
            .map(|suggestion| suggestion.location.as_str())
            .collect();
        assert_eq!(
            applied,
            [
                "tasks.astro-doctor",
                "tasks.pawl",
                "hooks.pre-push.steps[1]",
                "hooks.pre-push.steps[2]"
            ]
        );
        assert_eq!(migration.skipped.len(), 1);
        assert_eq!(migration.skipped[0].location, "hooks.pre-push.steps[3]");
        assert_eq!(
            migration.text,
            "\
# Repository policy
version: 1
tasks:
  pawl:
    uses: pawl
    # The shared policy
    name: Shared JavaScript and documentation policy
  astro-doctor:
    uses: astro-doctor
    working_directory: apps/site

  custom:
    command: make
# Hooks
hooks:
  pre-push:
    steps:
      - uses: stack-check
      - uses: frozen-lockfile
      - name: Lint workflows
        command: quality # keep this note
        args: [check, --only, actionlint, --require-checks]
"
        );
        let before = load(text).unwrap();
        let after = load(&migration.text).unwrap();
        assert_eq!(
            serde_json::to_value(&after).unwrap(),
            serde_json::to_value(&before).unwrap()
        );
        assert_eq!(suggestions(&after).len(), 1);
    }
}
