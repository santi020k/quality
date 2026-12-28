//! Explicit quality.yml shorthands, expanded to the full configuration before `extends`
//! and `uses` are applied.
//!
//! - A command entry (task, hook step, release step, deploy step) may write
//!   `run: [program, arg, ...]` instead of `command` and `args`.
//! - A task or step may be the bare list `[program, arg, ...]`, which means
//!   the same as a step with only `run`.
//! - A task may be `off` to set `enabled: false`. A tool may be the scalar `required`, `reported`, or `off`.
//! - A release package `version` and each `sync` item may be a file path.
//! - A deploy target may write `worker: <directory>` for a single `wrangler deploy` step.

use anyhow::{Result, bail};
use yaml_serde::{Mapping, Value};

/// Rewrites every shorthand in a parsed quality.yml into the configuration it stands for.
pub(crate) fn expand(value: &mut Value) -> Result<()> {
    let Some(root) = value.as_mapping_mut() else {
        return Ok(());
    };
    if let Some(tools) = root.get_mut(key("tools")).and_then(Value::as_mapping_mut) {
        for (id, tool) in tools.iter_mut() {
            expand_tool(&name(id), tool)?;
        }
    }
    if let Some(tasks) = root.get_mut(key("tasks")).and_then(Value::as_mapping_mut) {
        for (id, task) in tasks.iter_mut() {
            if task.as_str() == Some("off") {
                *task = Value::Mapping(Mapping::from_iter([(key("enabled"), Value::Bool(false))]));
            } else {
                expand_command(task, &format!("task `{}`", name(id)))?;
            }
        }
    }
    if let Some(hooks) = root.get_mut(key("hooks")).and_then(Value::as_mapping_mut) {
        for (event, hook) in hooks.iter_mut() {
            let event = name(event);
            if hook.is_sequence() {
                let mut fields = Mapping::new();
                fields.insert(key("steps"), std::mem::take(hook));
                *hook = Value::Mapping(fields);
            }
            if let Some(steps) = hook
                .as_mapping_mut()
                .and_then(|hook| hook.get_mut(key("steps")))
            {
                expand_steps(steps, &format!("hook `{event}`"))?;
            }
        }
    }
    if let Some(release) = root.get_mut(key("release")).and_then(Value::as_mapping_mut) {
        expand_release(release)?;
    }
    if let Some(targets) = root
        .get_mut(key("deploy"))
        .and_then(Value::as_mapping_mut)
        .and_then(|deploy| deploy.get_mut(key("targets")))
        .and_then(Value::as_mapping_mut)
    {
        for (id, target) in targets.iter_mut() {
            if let Some(target) = target.as_mapping_mut() {
                expand_target(target, &format!("deploy target `{}`", name(id)))?;
            }
        }
    }
    Ok(())
}

pub(crate) fn expand_tool(id: &str, tool: &mut Value) -> Result<()> {
    let Value::String(mode) = tool else {
        return Ok(());
    };
    let fields: &[(&str, bool)] = match mode.as_str() {
        "required" => &[("enabled", true), ("required", true)],
        "reported" => &[("enabled", true), ("required", true), ("check", false)],
        "off" => &[("enabled", false)],
        other => bail!("tool `{id}` is `{other}`; use `required`, `reported`, `off`, or a mapping"),
    };
    let mut mapping = Mapping::new();
    for (field, flag) in fields {
        mapping.insert(key(field), Value::Bool(*flag));
    }
    *tool = Value::Mapping(mapping);
    Ok(())
}

fn expand_steps(steps: &mut Value, label: &str) -> Result<()> {
    let Some(steps) = steps.as_sequence_mut() else {
        return Ok(());
    };
    for (index, step) in steps.iter_mut().enumerate() {
        expand_command(step, &format!("step {} in {label}", index + 1))?;
    }
    Ok(())
}

/// Both list forms use the same validation and replace inherited arguments.
fn expand_command(value: &mut Value, label: &str) -> Result<()> {
    if value.is_sequence() {
        *value = Value::Mapping(Mapping::from_iter([(key("run"), std::mem::take(value))]));
    }
    let Some(entry) = value.as_mapping_mut() else {
        bail!("{label} must be a mapping or a list such as [pnpm, lint]");
    };
    let Some(run) = entry.shift_remove("run") else {
        return Ok(());
    };
    if entry.contains_key(key("command")) || entry.contains_key(key("args")) {
        bail!("{label} sets `run` with `command` or `args`; use one form");
    }
    let Value::Sequence(items) = run else {
        bail!("`run` for {label} must be a list such as [pnpm, run, test]");
    };
    if !items.iter().all(Value::is_string) {
        bail!("`run` for {label} must list only strings");
    }
    let mut words = items.into_iter();
    let Some(command) = words.next().filter(|word| word.as_str() != Some("")) else {
        bail!("`run` for {label} must start with a command");
    };
    entry.insert(key("command"), command);
    entry.insert(key("args"), Value::Sequence(words.collect()));
    Ok(())
}

fn expand_release(release: &mut Mapping) -> Result<()> {
    for field in ["before_publish", "after_version"] {
        if let Some(steps) = release.get_mut(key(field)) {
            expand_steps(steps, &format!("release `{field}`"))?;
        }
    }
    let Some(packages) = release
        .get_mut(key("packages"))
        .and_then(Value::as_mapping_mut)
    else {
        return Ok(());
    };
    for (_, package) in packages.iter_mut() {
        let Some(package) = package.as_mapping_mut() else {
            continue;
        };
        if let Some(version) = package.get_mut(key("version")) {
            expand_location(version);
        }
        if let Some(sync) = package
            .get_mut(key("sync"))
            .and_then(Value::as_sequence_mut)
        {
            for mut item in std::mem::take(sync) {
                let files = item.as_mapping_mut().and_then(|m| m.shift_remove("files"));
                if let Some(files) = files {
                    let Some(paths) = files.as_sequence().filter(|paths| !paths.is_empty()) else {
                        bail!("sync files must be a non-empty list of paths");
                    };
                    if item.get("file").is_some() {
                        bail!("a sync entry cannot use both file and files");
                    }
                    for file in paths {
                        if file.as_str().is_none_or(str::is_empty) {
                            bail!("each sync file must be a non-empty path");
                        }
                        item["file"] = file.clone();
                        sync.push(item.clone());
                    }
                } else {
                    expand_location(&mut item);
                    sync.push(item);
                }
            }
        }
    }
    Ok(())
}

/// A bare path is a version location in that file at the default pointer.
fn expand_location(location: &mut Value) {
    if let Value::String(file) = location {
        let mut mapping = Mapping::new();
        mapping.insert(key("file"), Value::String(std::mem::take(file)));
        *location = Value::Mapping(mapping);
    }
}

pub(crate) fn valid_origin(value: &str) -> bool {
    value.strip_prefix("https://").is_some_and(|host| {
        host.starts_with(|c: char| c.is_ascii_alphanumeric())
            && host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
    })
}

pub(crate) fn expand_target(target: &mut Mapping, label: &str) -> Result<()> {
    if let Some(check) = target.get_mut("check").and_then(Value::as_mapping_mut)
        && let Some(origin) = check.shift_remove("origin")
    {
        let Some(origin) = origin.as_str().filter(|s| valid_origin(s)) else {
            bail!("{label} needs an HTTPS origin without a path");
        };
        let prefix = |value: &mut Value| -> Result<()> {
            let Some(path) = value
                .as_str()
                .filter(|s| s.starts_with('/') && !s.starts_with("//") && !s.contains('\\'))
            else {
                bail!("{label} expects paths starting with a single / when origin is set");
            };
            *value = Value::String(format!("{origin}{path}"));
            Ok(())
        };
        if let Some(urls) = check.get_mut("urls").and_then(Value::as_sequence_mut) {
            urls.iter_mut().try_for_each(prefix)?;
        }
        if let Some(revision) = check.get_mut("revision_url") {
            prefix(revision)?;
        }
    }
    for mode in ["worker", "open_next"] {
        let Some(directory) = target.shift_remove(mode) else {
            continue;
        };
        if target.contains_key("steps") {
            bail!("{label} sets both `{mode}` and `steps`; use one form");
        }
        let Some(directory) = directory.as_str().filter(|s| !s.is_empty()) else {
            bail!("`{mode}` for {label} must be a directory such as apps/web");
        };
        let step = |name: &str, command: &str, args: &[&str]| {
            let mut fields = Mapping::new();
            fields.insert(key("name"), string(name));
            fields.insert(key("command"), string(command));
            fields.insert(
                key("args"),
                Value::Sequence(args.iter().map(|s| string(s)).collect()),
            );
            fields.insert(key("working_directory"), string(directory));
            Value::Mapping(fields)
        };
        let deploy = "Deploy to Cloudflare Workers";
        let steps = if mode == "worker" {
            vec![step(deploy, "wrangler", &["deploy"])]
        } else {
            vec![
                step(
                    "Build the Worker with OpenNext",
                    "pnpm",
                    &["exec", "opennextjs-cloudflare", "build"],
                ),
                step(deploy, "pnpm", &["exec", "opennextjs-cloudflare", "deploy"]),
            ]
        };
        target.insert(key("steps"), Value::Sequence(steps));
    }
    if let Some(steps) = target.get_mut(key("steps")) {
        expand_steps(steps, label)?;
    }
    Ok(())
}

fn name(id: &Value) -> String {
    id.as_str().unwrap_or_default().to_owned()
}

fn string(text: &str) -> Value {
    Value::String(text.to_owned())
}

fn key(name: &str) -> Value {
    string(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expanded(text: &str) -> Result<Value> {
        let mut value: Value = yaml_serde::from_str(text)?;
        expand(&mut value)?;
        Ok(value)
    }

    fn same(compact: &str, full: &str) {
        let full: Value = yaml_serde::from_str(full).unwrap();
        assert_eq!(expanded(compact).unwrap(), full);
    }

    fn error(text: &str) -> String {
        expanded(text).unwrap_err().to_string()
    }

    #[test]
    fn run_expands_in_every_command_entry() {
        same(
            "tasks:\n  test:\n    name: Test\n    run: [pnpm, run, test]\n\
             hooks:\n  pre-commit:\n    steps:\n      - run: [pnpm, lint]\n\
             release:\n  before_publish:\n    - run: [pnpm, build]\n  after_version:\n    - run: [cargo]\n\
             deploy:\n  targets:\n    web:\n      steps:\n        - name: Ship\n          run: [npx, ship, now]\n",
            "tasks:\n  test:\n    name: Test\n    command: pnpm\n    args: [run, test]\n\
             hooks:\n  pre-commit:\n    steps:\n      - command: pnpm\n        args: [lint]\n\
             release:\n  before_publish:\n    - command: pnpm\n      args: [build]\n  after_version:\n    - command: cargo\n      args: []\n\
             deploy:\n  targets:\n    web:\n      steps:\n        - name: Ship\n          command: npx\n          args: [ship, now]\n",
        );
    }

    #[test]
    fn run_rejects_empty_mixed_and_malformed_forms() {
        assert!(error("tasks:\n  t:\n    run: []\n").contains("must start with a command"));
        assert!(error("tasks:\n  t:\n    run: ['']\n").contains("must start with a command"));
        assert!(error("tasks:\n  t:\n    run: [pnpm]\n    command: pnpm\n").contains("one form"));
        assert!(error("tasks:\n  t:\n    run: [pnpm]\n    args: [x]\n").contains("one form"));
        assert!(error("tasks:\n  t:\n    run: pnpm test\n").contains("must be a list"));
        assert!(error("tasks:\n  t:\n    run: [pnpm, 1]\n").contains("only strings"));
        assert!(
            error("hooks:\n  pre-push:\n    steps:\n      - run: []\n")
                .contains("step 1 in hook `pre-push`")
        );
    }

    #[test]
    fn bare_lists_are_run_only_hook_and_release_steps() {
        let bare = "hooks:\n  pre-commit: [[pnpm, lint], {name: Test, run: [pnpm, test]}]\n  pre-push:\n    expose_push_range: true\n    steps: [[cargo]]\n\
             release:\n  before_publish: [[pnpm, build, '--', 'a b']]\n  after_version: [[pnpm, install]]\n";
        let run = "hooks:\n  pre-commit: [{run: [pnpm, lint]}, {name: Test, run: [pnpm, test]}]\n  pre-push:\n    expose_push_range: true\n    steps: [{run: [cargo]}]\n\
             release:\n  before_publish: [{run: [pnpm, build, '--', 'a b']}]\n  after_version: [{run: [pnpm, install]}]\n";
        assert_eq!(expanded(bare).unwrap(), expanded(run).unwrap());
        same(
            "hooks:\n  pre-commit: [[pnpm, lint]]\n",
            "hooks:\n  pre-commit:\n    steps:\n      - command: pnpm\n        args: [lint]\n",
        );
    }

    #[test]
    fn bare_steps_reject_malformed_lists() {
        let hook = "step 1 in hook `pre-push`";
        for (steps, message) in [
            ("[[]]", format!("{hook} must start with a command")),
            ("[['']]", format!("{hook} must start with a command")),
            ("[[pnpm, 1]]", format!("{hook} must list only strings")),
            ("[[pnpm, [lint]]]", format!("{hook} must list only strings")),
            (
                "[pnpm, lint]",
                format!("{hook} must be a mapping or a list"),
            ),
            ("['pnpm lint']", "must be a mapping or a list".to_owned()),
        ] {
            let error = error(&format!("hooks:\n  pre-push: {steps}\n"));
            assert!(error.contains(&message), "{message} missing from {error}");
        }
        assert!(
            error("release:\n  after_version: [[pnpm], [7]]\n")
                .contains("step 2 in release `after_version` must list only strings")
        );
    }

    #[test]
    fn task_and_deploy_lists_use_the_same_argument_rules() {
        same(
            "tasks: {verify: [make], lint: off}\ndeploy: {targets: {web: {steps: [[wrangler, deploy]]}}}",
            "tasks: {verify: {command: make, args: []}, lint: {enabled: false}}\ndeploy: {targets: {web: {steps: [{command: wrangler, args: [deploy]}]}}}",
        );
        for invalid in ["[]", "[true]", "[make, 1]", "make test"] {
            assert!(expanded(&format!("tasks: {{verify: {invalid}}}")).is_err());
        }
    }

    #[test]
    fn tool_scalars_expand_and_mappings_stay() {
        same(
            "tools:\n  eslint: required\n  tsc: reported\n  ktlint: off\n  pawl:\n    required: false\n",
            "tools:\n  eslint:\n    enabled: true\n    required: true\n  tsc:\n    enabled: true\n    required: true\n    check: false\n  ktlint:\n    enabled: false\n  pawl:\n    required: false\n",
        );
        assert!(error("tools:\n  eslint: maybe\n").contains("tool `eslint`"));
    }

    #[test]
    fn release_locations_expand_paths() {
        same(
            "release:\n  packages:\n    app:\n      version: package.json\n      sync: [Cargo.toml, {file: x.json, pointer: /v}]\n",
            "release:\n  packages:\n    app:\n      version:\n        file: package.json\n      sync:\n        - file: Cargo.toml\n        - file: x.json\n          pointer: /v\n",
        );
    }

    #[test]
    fn worker_expands_to_wrangler_step() {
        same(
            "deploy:\n  targets:\n    web:\n      package: web\n      worker: apps/web\n",
            "deploy:\n  targets:\n    web:\n      package: web\n      steps:\n        - name: Deploy to Cloudflare Workers\n          command: wrangler\n          args: [deploy]\n          working_directory: apps/web\n",
        );
        assert!(
            error("deploy:\n  targets:\n    web:\n      worker: apps/web\n      steps: []\n")
                .contains("both `worker` and `steps`")
        );
        assert!(error("deploy:\n  targets:\n    web:\n      worker: ''\n").contains("directory"));
    }

    #[test]
    fn release_file_groups_keep_each_pattern_in_order() {
        same(
            "release:\n  packages:\n    cli:\n      sync:\n        - files: [a.md, b.md]\n          pattern: 'v{version}'\n          every: true\n",
            "release:\n  packages:\n    cli:\n      sync:\n        - {file: a.md, pattern: 'v{version}', every: true}\n        - {file: b.md, pattern: 'v{version}', every: true}\n",
        );
        for bad in ["{files: []}", "{file: a, files: [b]}", "{files: [1]}"] {
            assert!(
                expanded(&format!(
                    "release:\n  packages:\n    cli:\n      sync: [{bad}]"
                ))
                .is_err()
            );
        }
    }

    #[test]
    fn origin_requires_same_host_paths_and_preserves_query_strings() {
        let policy = |origin: &str, path: &str| {
            format!(
                "deploy:\n  targets:\n    web:\n      check:\n        origin: '{origin}'\n        urls: ['{path}']\n        revision_url: /release.json\n"
            )
        };
        same(
            &policy("https://example.com", "/ok?a=1"),
            "deploy:\n  targets:\n    web:\n      check:\n        urls: ['https://example.com/ok?a=1']\n        revision_url: https://example.com/release.json\n",
        );
        for path in [
            "//other.host",
            "https://other.host/",
            "relative",
            "/\\other.host",
        ] {
            assert!(expanded(&policy("https://example.com", path)).is_err());
        }
        for origin in [
            "http://example.com",
            "https://example.com/path",
            "https://example.com@other.host",
        ] {
            assert!(expanded(&policy(origin, "/")).is_err());
        }
    }

    #[test]
    fn full_configuration_is_unchanged() {
        let text = "tools:\n  eslint:\n    enabled: true\ntasks:\n  t:\n    command: pnpm\n    args: [test]\n";
        same(text, text);
        same("[1, 2]\n", "[1, 2]\n");
    }
}
