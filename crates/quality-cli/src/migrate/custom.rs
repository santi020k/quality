//! Moves a Quality 4 `custom` section into `tasks`.
//!
//! Quality 6 refuses `custom`, but `quality migrate` still reads each adapter as the task that
//! runs the same command. `quality migrate --write` makes that explicit in quality.yml: each
//! entry moves under `tasks`, `check_args` becomes `args`, and `file_mode: append` is written
//! where the adapter relied on that default. Each edit is made to the text, so comments and
//! layout stay, and the edited text must load to exactly the configuration that the adapters
//! described before anything is written.

use std::path::Path;

use anyhow::Result;

use crate::config::{Config, Legacy};

/// What the conversion would do.
#[derive(Debug, PartialEq)]
pub(super) enum Outcome {
    /// quality.yml has no `custom` adapters.
    Absent,
    /// The converted text, and the adapters it moves.
    Converted { text: String, ids: Vec<String> },
    /// The adapters, and why their layout is left for a person.
    Manual { ids: Vec<String>, reason: String },
}

/// Guidance for moving `custom` into `tasks` by hand.
pub(super) const MANUAL_STEPS: &str = "Move each `custom` entry under `tasks`, rename `check_args` to `args`, and add `file_mode: append` unless the entry sets `file_mode`. See docs/migrate.md.";

/// Plans the conversion of quality.yml text. An error means the text does not load.
#[cfg(test)]
pub(super) fn convert(text: &str) -> Result<Outcome> {
    convert_at(text, Path::new("quality.yml"))
}

/// The IDs in a `custom` section, read without validation, so a file that does not load yet
/// still reports them. `None` when the text does not parse.
pub(super) fn ids(text: &str) -> Option<Vec<String>> {
    let legacy = Config::parse_yaml(text).ok()?;
    Some(legacy.legacy_custom?.into_keys().collect())
}

/// Plans the conversion of the quality.yml text read from `path`, which locates `extends`.
/// Legacy spellings are read the same way on every release, so Quality 6 can convert them too.
pub(super) fn convert_at(text: &str, path: &Path) -> Result<Outcome> {
    let legacy = Config::parse_yaml(text)?;
    let Some(custom) = legacy.legacy_custom else {
        return Ok(Outcome::Absent);
    };
    let ids: Vec<String> = custom.into_keys().collect();
    if ids.is_empty() {
        return Ok(Outcome::Manual {
            ids,
            reason: "remove the empty `custom` section".to_owned(),
        });
    }
    let load = |text: &str| Config::from_text_with(text, path, Legacy::Accept);
    let expected = serde_json::to_value(load(text)?)?;
    let Some(edited) = edit(text, &ids) else {
        return Ok(Outcome::Manual {
            ids,
            reason: "`custom` uses a layout that cannot be edited safely (flow style, tabs, quoted keys, anchors, or a `tasks` section that is not a block)".to_owned(),
        });
    };
    let equivalent = Config::parse_yaml(&edited).is_ok_and(|parsed| parsed.legacy_custom.is_none())
        && load(&edited)
            .ok()
            .and_then(|config| serde_json::to_value(config).ok())
            .is_some_and(|value| value == expected);
    if !equivalent {
        return Ok(Outcome::Manual {
            ids,
            reason: "moving `custom` into `tasks` would not keep the same configuration".to_owned(),
        });
    }
    Ok(Outcome::Converted { text: edited, ids })
}

fn indentation(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// Neither blank nor only a comment.
fn is_content(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty() && !trimmed.starts_with('#')
}

/// The block-style `key:` header, with nothing after it but a comment.
fn is_block_key(line: &str, indent: usize, key: &str) -> bool {
    is_content(line)
        && indentation(line) == indent
        && line[indent..]
            .strip_prefix(key)
            .and_then(|rest| rest.strip_prefix(':'))
            .is_some_and(|rest| rest.trim().is_empty() || rest.starts_with(" #"))
}

/// Whether `line` names `key` at `indent` in any style.
fn names_key(line: &str, indent: usize, key: &str) -> bool {
    is_content(line)
        && indentation(line) == indent
        && line[indent..]
            .strip_prefix(key)
            .is_some_and(|rest| rest.starts_with(':'))
}

/// The one top-level block-style `key:`, `Ok(None)` when absent, `Err` when it is not a block.
fn top_level(lines: &[String], key: &str) -> Result<Option<usize>, ()> {
    let named: Vec<usize> = (0..lines.len())
        .filter(|&index| names_key(&lines[index], 0, key))
        .collect();
    match named.as_slice() {
        [] => Ok(None),
        [index] if is_block_key(&lines[*index], 0, key) => Ok(Some(*index)),
        _ => Err(()),
    }
}

/// The first line after `header` that is no longer nested under it.
fn block_end(lines: &[String], header: usize) -> usize {
    let indent = indentation(&lines[header]);
    (header + 1..lines.len())
        .find(|&index| is_content(&lines[index]) && indentation(&lines[index]) <= indent)
        .unwrap_or(lines.len())
}

/// One line past the last content line in `start..end`, so trailing comments stay behind.
fn content_end(lines: &[String], start: usize, end: usize) -> usize {
    (start..end)
        .rev()
        .find(|&index| is_content(&lines[index]))
        .map_or(start, |index| index + 1)
}

fn adjust_indent(line: &str, from: usize, to: usize) -> String {
    if line.trim().is_empty() {
        return line.to_owned();
    }
    let indent = indentation(line);
    if to >= from {
        format!("{}{line}", " ".repeat(to - from))
    } else {
        let remove = (from - to).min(indent);
        line[remove..].to_owned()
    }
}

/// Rewrites each entry of the `custom` block in place, then moves the block under `tasks`.
fn edit(text: &str, ids: &[String]) -> Option<String> {
    if text.contains(['\t', '\r']) {
        return None;
    }
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    let custom = top_level(&lines, "custom").ok()??;
    let end = block_end(&lines, custom);
    let first = (custom + 1..end).find(|&index| is_content(&lines[index]))?;
    let entry_indent = indentation(&lines[first]);
    let headers: Vec<usize> = (first..end)
        .filter(|&index| is_content(&lines[index]) && indentation(&lines[index]) == entry_indent)
        .collect();
    if headers.len() != ids.len() {
        return None;
    }
    // Work from the last entry, so earlier line numbers stay valid.
    let mut end = end;
    for (position, &header) in headers.iter().enumerate().rev() {
        if !ids
            .iter()
            .any(|id| is_block_key(&lines[header], entry_indent, id))
        {
            return None;
        }
        let entry_end = headers.get(position + 1).copied().unwrap_or(end);
        let body = (header + 1..entry_end).find(|&index| is_content(&lines[index]))?;
        let field_indent = indentation(&lines[body]);
        if field_indent <= entry_indent {
            return None;
        }
        let fields = |lines: &[String], key: &str| -> Vec<usize> {
            (header + 1..entry_end)
                .filter(|&index| names_key(&lines[index], field_indent, key))
                .collect()
        };
        if !fields(&lines, "args").is_empty() {
            return None;
        }
        match fields(&lines, "check_args").as_slice() {
            [] => {}
            &[index] => {
                let renamed = format!(
                    "{}args{}",
                    &lines[index][..field_indent],
                    &lines[index][field_indent + "check_args".len()..]
                );
                lines[index] = renamed;
            }
            _ => return None,
        }
        match fields(&lines, "file_mode").len() {
            0 => {
                lines.insert(
                    header + 1,
                    format!("{}file_mode: append", " ".repeat(field_indent)),
                );
                end += 1;
            }
            1 => {}
            _ => return None,
        }
    }

    let Some(tasks) = top_level(&lines, "tasks").ok()? else {
        // Without a `tasks` section, the `custom` block becomes it.
        let renamed = format!("tasks{}", &lines[custom]["custom".len()..]);
        lines[custom] = renamed;
        return Some(lines.join("\n"));
    };
    let tasks_end = block_end(&lines, tasks);
    let task_first = (tasks + 1..tasks_end).find(|&index| is_content(&lines[index]))?;
    let task_indent = indentation(&lines[task_first]);
    if task_indent == 0 {
        return None;
    }
    let stop = content_end(&lines, custom + 1, end);
    let moved: Vec<String> = lines[custom + 1..stop]
        .iter()
        .map(|line| adjust_indent(line, entry_indent, task_indent))
        .collect();
    let insert_at = content_end(&lines, tasks + 1, tasks_end);
    let mut result = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        if index == insert_at {
            result.extend(moved.iter().cloned());
        }
        if (custom..stop).contains(&index) {
            continue;
        }
        result.push(line.clone());
    }
    if insert_at == lines.len() {
        result.extend(moved);
    }
    Some(result.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::FileMode;

    fn converted(text: &str) -> (String, Vec<String>) {
        match convert(text).unwrap() {
            Outcome::Converted { text, ids } => (text, ids),
            other => panic!("expected a conversion, got {other:?}"),
        }
    }

    #[test]
    fn renames_the_section_when_there_are_no_tasks() {
        let text = "\
version: 1
# Company analyzers
custom: # kept
  acme-lint:
    # The company linter
    name: ACME Lint
    command: ./acme-lint
    extensions: [acme]
    check_args: [scan]
  acme-format:
    command: ./acme-format
    file_mode: project
    format_args: [--write]
hooks:
  pre-push:
    steps:
      - command: quality
        args: [check]
";
        let (text, ids) = converted(text);
        assert_eq!(ids, ["acme-format", "acme-lint"]);
        assert_eq!(
            text,
            "\
version: 1
# Company analyzers
tasks: # kept
  acme-lint:
    file_mode: append
    # The company linter
    name: ACME Lint
    command: ./acme-lint
    extensions: [acme]
    args: [scan]
  acme-format:
    command: ./acme-format
    file_mode: project
    format_args: [--write]
hooks:
  pre-push:
    steps:
      - command: quality
        args: [check]
"
        );
        // The result loads on Quality 6, which rejects `custom`.
        let config =
            Config::from_text_with(&text, Path::new("quality.yml"), Legacy::Reject).unwrap();
        assert!(config.legacy_custom.is_none());
        let lint = &config.tasks["acme-lint"];
        assert_eq!(lint.args, ["scan"]);
        assert_eq!(lint.file_mode, Some(FileMode::Append));
        assert_eq!(
            config.tasks["acme-format"].file_mode,
            Some(FileMode::Project)
        );
        assert_eq!(convert(&text).unwrap(), Outcome::Absent);
    }

    #[test]
    fn appends_entries_to_an_existing_tasks_block() {
        let text = "\
version: 1
custom:
    scanner:
      command: scan
      check_args:
        - --all
tasks:
  typecheck:
    command: pnpm
    args: [run, typecheck]

# Hooks
hooks:
  pre-commit:
    steps:
      - command: 'true'
";
        let (text, ids) = converted(text);
        assert_eq!(ids, ["scanner"]);
        assert_eq!(
            text,
            "\
version: 1
tasks:
  typecheck:
    command: pnpm
    args: [run, typecheck]
  scanner:
    file_mode: append
    command: scan
    args:
      - --all

# Hooks
hooks:
  pre-commit:
    steps:
      - command: 'true'
"
        );
    }

    #[test]
    fn leaves_unsafe_layouts_for_a_person() {
        for text in [
            "version: 1\ncustom: {scanner: {command: scan}}\n",
            "version: 1\ncustom:\n  scanner: {command: scan}\n",
            "version: 1\ntasks: {gate: {command: make}}\ncustom:\n  scanner:\n    command: scan\n",
            "version: 1\ncustom:\n  \"scanner\":\n    command: scan\n",
        ] {
            assert!(
                matches!(convert(text).unwrap(), Outcome::Manual { .. }),
                "{text}"
            );
        }
        assert_eq!(
            convert("version: 1\ntasks:\n  gate:\n    command: make\n").unwrap(),
            Outcome::Absent
        );
        assert!(convert("version: 1\ncustom:\n  swiftlint:\n    command: x\n").is_err());
    }
}
