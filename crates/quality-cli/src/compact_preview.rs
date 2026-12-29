//! An opt-in, reflowed preview. The caller reloads the result and compares the
//! entire typed configuration before printing it.
use anyhow::Result;
use yaml_serde::{Mapping, Value};

use crate::compact::split_url;

fn entries(value: Option<&mut Value>) -> impl Iterator<Item = (&Value, &mut Value)> {
    value
        .and_then(Value::as_mapping_mut)
        .into_iter()
        .flat_map(|map| map.iter_mut())
}

/// The widest line the preview writes on its own, including indentation.
const WIDTH: usize = 104;

fn steps(value: Option<&mut Value>) {
    if let Some(items) = value.and_then(Value::as_sequence_mut) {
        items.iter_mut().for_each(command);
    }
}

fn command(value: &mut Value) {
    let Some(map) = value.as_mapping_mut() else {
        return;
    };
    if !map.contains_key("command") || !map.contains_key("args") {
        return;
    }
    let Some(args) = map.get("args").and_then(Value::as_sequence) else {
        return;
    };
    if args
        .iter()
        .any(|arg| arg.as_str().is_none_or(|s| s.contains('\n')))
    {
        return;
    }
    let mut run = vec![map["command"].clone()];
    run.extend_from_slice(args);
    map.shift_remove("command");
    map.shift_remove("args");
    map.insert("run".into(), Value::Sequence(run));
}

fn location(value: &mut Value) {
    if value.as_mapping().is_some_and(|m| m.len() == 1) && value["file"].is_string() {
        *value = value["file"].clone();
    }
}

// Only consecutive locations with identical matching rules can share a list.
// Preserve the order in which a release rewrites the files.
fn group_locations(items: &mut Vec<Value>) {
    let mut groups: Vec<Value> = Vec::new();
    for mut item in std::mem::take(items) {
        if let Some(map) = item.as_mapping_mut()
            && map.get("every") == Some(&Value::Bool(true))
            && let Some(pattern) = map.shift_remove("pattern")
        {
            map.shift_remove("every");
            map.insert("replace_all".into(), pattern);
        }
        if let Some(map) = item.as_mapping_mut()
            && let Some(file) = map.shift_remove("file")
        {
            if let Some(previous) = groups.last_mut().and_then(Value::as_mapping_mut)
                && previous.len() == map.len() + 1
                && map.iter().all(|(k, v)| previous.get(k) == Some(v))
                && let Some(files) = previous.get_mut("files").and_then(Value::as_sequence_mut)
            {
                files.push(file);
                continue;
            }
            map.insert("files".into(), Value::Sequence(vec![file]));
        }
        groups.push(item);
    }
    for item in &mut groups {
        if let Some(map) = item.as_mapping_mut()
            && map.len() == 2
            && map.get("pattern").and_then(Value::as_str) == Some(crate::compact::CARGO_VERSION)
            && map["files"].as_sequence().is_some_and(|files| {
                files.iter().all(|file| {
                    file.as_str()
                        .is_some_and(|path| path.rsplit('/').next() == Some("Cargo.toml"))
                })
            })
        {
            let files = std::mem::take(&mut map["files"]);
            map.clear();
            map.insert("cargo_version".into(), files);
            continue;
        }
        if let Some(map) = item.as_mapping_mut()
            && map
                .get("files")
                .and_then(Value::as_sequence)
                .is_some_and(|files| files.len() == 1)
        {
            let file = map["files"][0].clone();
            map.shift_remove("files");
            map.insert("file".into(), file);
            location(item);
        }
    }
    *items = groups;
}

// Write `revision_url` on the target, with `check` as paths, only when every
// URL shares the revision origin and expanding the result gives the same check.
fn shorten_check(target: &mut Value) {
    let Some(map) = target.as_mapping_mut() else {
        return;
    };
    let Some(check) = map
        .get("check")
        .filter(|_| !map.contains_key("revision_url"))
    else {
        return;
    };
    let revision = check.get("revision_url");
    let urls = check.get("urls").and_then(Value::as_sequence);
    let first = revision.or_else(|| urls?.first());
    let Some((origin, _)) = first.and_then(Value::as_str).and_then(split_url) else {
        return;
    };
    let mut short = Mapping::new();
    if let Some(revision) = revision {
        short.insert("revision_url".into(), revision.clone());
    }
    if let Some(urls) = urls {
        let relative = |url: &Value| {
            let (host, path) = split_url(url.as_str()?)?;
            (host == origin).then(|| Value::from(path))
        };
        let Some(paths) = urls.iter().map(relative).collect::<Option<Vec<_>>>() else {
            return;
        };
        if revision.is_some() {
            short.insert("check".into(), Value::Sequence(paths));
        } else if paths.len() > 1 {
            let mut fields = Mapping::new();
            fields.insert("origin".into(), origin.into());
            fields.insert("urls".into(), Value::Sequence(paths));
            short.insert("check".into(), Value::Mapping(fields));
        } else {
            return;
        }
    }
    let mut expanded = short.clone();
    if crate::compact::expand_target(&mut expanded, "preview").is_ok()
        && expanded.get("check") == Some(check)
    {
        map.shift_remove("check");
        map.extend(short);
    }
}

// Only use a generated workflow when every step and option matches. Put the
// shortcut last, where expanding it will insert the steps on the next preview.
fn generated_steps(target: &mut Value) -> Result<()> {
    let Some(map) = target.as_mapping_mut() else {
        return Ok(());
    };
    let Some(steps) = map.get("steps").and_then(Value::as_sequence) else {
        return Ok(());
    };
    let mode = match steps.len() {
        1 => "worker",
        2 => "open_next",
        _ => return Ok(()),
    };
    let directory = match steps[0].get("working_directory") {
        None => Value::Bool(true),
        Some(Value::String(path)) if !path.is_empty() => Value::String(path.clone()),
        _ => return Ok(()),
    };
    let mut example = yaml_serde::Mapping::from_iter([(Value::from(mode), directory.clone())]);
    crate::compact::expand_target(&mut example, "preview")?;
    if example.get("steps") == map.get("steps") {
        map.shift_remove("steps");
        map.insert(mode.into(), directory);
    }
    Ok(())
}

pub(crate) fn render(mut policy: Value, base: &Value) -> Result<String> {
    for (_, tool) in entries(policy.get_mut("tools")) {
        for mode in ["required", "reported", "off"] {
            let mut example = Value::String(mode.into());
            crate::compact::expand_tool("preview", &mut example)?;
            if *tool == example {
                *tool = mode.into();
                break;
            }
        }
    }
    for (id, task) in entries(policy.get_mut("tasks")) {
        if let Some(map) = task.as_mapping_mut() {
            let parent = &base["tasks"][id];
            if map.get("required") == Some(&Value::Bool(true)) && parent.get("required").is_none() {
                map.shift_remove("required");
            }
            if map.get("parser").and_then(Value::as_str) == Some("generic")
                && !map.contains_key("uses")
                && parent.is_null()
            {
                map.shift_remove("parser");
            }
        }
        if task.as_mapping().is_some_and(|m| m.len() == 1) && task["enabled"] == Value::Bool(false)
        {
            *task = "off".into();
        } else {
            command(task);
            if task.as_mapping().is_some_and(|m| m.len() == 1) && task["run"].is_sequence() {
                *task = std::mem::take(&mut task["run"]);
            }
        }
    }
    for (_, hook) in entries(policy.get_mut("hooks")) {
        steps(hook.get_mut("steps"));
        if hook.as_mapping().is_some_and(|m| m.len() == 1) && hook["steps"].is_sequence() {
            *hook = std::mem::take(&mut hook["steps"]);
        }
    }
    if let Some(release) = policy.get_mut("release") {
        for (_, package) in entries(release.get_mut("packages")) {
            if let Some(map) = package.as_mapping_mut()
                && map.get("tag").is_some_and(Value::is_string)
                && (map.contains_key("title") || map.contains_key("major_tag"))
            {
                let mut tag = yaml_serde::Mapping::new();
                tag.insert("name".into(), std::mem::take(&mut map["tag"]));
                for (field, nested) in [("title", "title"), ("major_tag", "major")] {
                    if let Some(value) = map.shift_remove(field) {
                        tag.insert(nested.into(), value);
                    }
                }
                map.insert("tag".into(), Value::Mapping(tag));
            }
            if let Some(version) = package.get_mut("version") {
                location(version);
            }
            if let Some(sync) = package.get_mut("sync").and_then(Value::as_sequence_mut) {
                group_locations(sync);
            }
        }
        for field in ["before_publish", "after_version"] {
            steps(release.get_mut(field));
        }
    }
    for (_, target) in entries(
        policy
            .get_mut("deploy")
            .and_then(|deploy| deploy.get_mut("targets")),
    ) {
        shorten_check(target);
        generated_steps(target)?;
        steps(target.get_mut("steps"));
    }
    Ok(format!("{}\n", block(&policy, 0)?))
}

// Keep lists of short arguments together. Let the YAML serializer quote scalars,
// with JSON string escapes for punctuation that is reserved in flow collections.
fn scalar(value: &Value) -> Result<String> {
    if let Some(text) = value.as_str()
        && (text.contains([',', '[', ']', '{', '}', '\n', '#']) || text.ends_with(':'))
    {
        return Ok(serde_json::to_string(text)?);
    }
    Ok(yaml_serde::to_string(value)?.trim_end().to_owned())
}

fn inline(value: &Value) -> Result<Option<String>> {
    match value {
        Value::Sequence(items) if items.iter().all(Value::is_string) => {
            let parts = items.iter().map(scalar).collect::<Result<Vec<_>>>()?;
            Ok(Some(format!("[{}]", parts.join(", "))))
        }
        Value::Mapping(map) if map.is_empty() => Ok(Some("{}".into())),
        Value::Mapping(map) if map.len() <= 3 && map.values().all(|v| !v.is_mapping()) => {
            let mut fields = Vec::new();
            for (key, field) in map {
                let Some(value) = inline(field)? else {
                    return Ok(None);
                };
                fields.push(format!("{}: {value}", scalar(key)?));
            }
            Ok(Some(format!("{{{}}}", fields.join(", "))))
        }
        Value::Sequence(_) | Value::Mapping(_) => Ok(None),
        _ => Ok(Some(scalar(value)?)),
    }
}

// Wrap a long list of strings, such as paths, over rows of the flow list instead
// of writing one entry per line. Continuation rows sit two columns deeper than
// the key. Entries keep their order and are never split, so a list with an entry
// that cannot fit on a row, or one that would not save lines, stays a block.
fn wrapped(key: &str, items: &[Value], indent: usize) -> Result<Option<String>> {
    if items.len() < 2
        || !items
            .iter()
            .all(|item| item.as_str().is_some_and(|s| !s.contains('\n')))
    {
        return Ok(None);
    }
    let pad = " ".repeat(indent + 2);
    // The caller indents the first row; continuation rows carry their padding.
    let mut rows = Vec::new();
    let mut row = format!("{key}: [");
    // `start` is the column of the row's first character. Every row ends with a
    // comma or the closing bracket, hence the strict comparisons.
    let mut start = indent;
    for (index, item) in items.iter().enumerate() {
        let part = scalar(item)?;
        if index > 0 && start + row.len() + 2 + part.len() < WIDTH {
            row.push_str(", ");
        } else if index > 0 {
            row.push(',');
            rows.push(std::mem::replace(&mut row, pad.clone()));
            start = 0;
        }
        if start + row.len() + part.len() >= WIDTH {
            return Ok(None);
        }
        row.push_str(&part);
    }
    row.push(']');
    rows.push(row);
    // A block list needs one line for the key and one for each entry.
    Ok((rows.len() <= items.len()).then(|| rows.join("\n")))
}

fn block(value: &Value, indent: usize) -> Result<String> {
    let pad = " ".repeat(indent);
    let mut lines = Vec::new();
    if let Some(mapping) = value.as_mapping() {
        for (key, child) in mapping {
            let key = scalar(key)?;
            if let Some(short) = inline(child)?
                && (!(child.is_mapping() || child.is_sequence())
                    || indent + key.len() + 2 + short.len() <= WIDTH)
                && (!child.is_mapping()
                    || indent > 0
                    || child.as_mapping().is_some_and(|m| m.is_empty()))
            {
                lines.push(format!("{key}: {short}"));
            } else if let Some(items) = child.as_sequence()
                && let Some(rows) = wrapped(&key, items, indent)?
            {
                lines.push(rows);
            } else {
                lines.push(format!("{key}:\n{pad}  {}", block(child, indent + 2)?));
            }
        }
    } else if let Some(items) = value.as_sequence() {
        for item in items {
            // Keep the run key for long steps. Other nested lists (such as
            // release groups) are data and must never acquire a run key.
            let candidate = match item.as_mapping() {
                Some(map) if map.len() == 1 => map.get("run"),
                _ => Some(item),
            };
            if let Some(value) = candidate
                && (value.is_sequence() || value.is_mapping())
                && let Some(short) = inline(value)?
                && indent + 2 + short.len() <= WIDTH
            {
                lines.push(format!("- {short}"));
            } else if item.as_str().is_some_and(|s| s.contains('\n')) {
                let literal = yaml_serde::to_string(item)?;
                lines.push(format!(
                    "- {}",
                    literal
                        .trim_end_matches('\n')
                        .replace('\n', &format!("\n{pad}"))
                ));
            } else {
                lines.push(format!("- {}", block(item, indent + 2)?));
            }
        }
    } else {
        return scalar(value);
    }
    Ok(lines.join(&format!("\n{pad}")))
}
