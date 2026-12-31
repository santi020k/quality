//! Explicit quality.yml shorthands, expanded to the full configuration before `extends`
//! and `uses` are applied.
//!
//! - A command entry (task, hook step, release step, deploy step) may write
//!   `run: [program, arg, ...]` instead of `command` and `args`.
//! - A task or step may be the bare list `[program, arg, ...]`, which means
//!   the same as a step with only `run`.
//! - A task may be `off` to set `enabled: false`. A tool may be the scalar `required`, `reported`, or `off`.
//!   `off` and `reported` carry no `reason`, so they load only where `extends` supplies one.
//! - A release package `version` and each `sync` item may be a file path.
//! - A deploy target may write `worker: <directory>` for a single `wrangler deploy` step,
//!   or `open_next: <directory>` for the OpenNext build and deploy steps. `true` runs
//!   them at the repository root.
//! - A deploy target may write `revision_url: <https URL>` with `check: [/path, ...]`
//!   for `check: {revision_url, urls}` on the same origin, or `revision_url` alone
//!   for a check of the revision marker only.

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
    let Some(deploy) = root.get_mut("deploy").and_then(Value::as_mapping_mut) else {
        return Ok(());
    };
    expand_paths(deploy, "shared")?;
    expand_paths(deploy, "ignore")?;
    if let Some(targets) = deploy.get_mut("targets").and_then(Value::as_mapping_mut) {
        for (id, target) in targets.iter_mut() {
            if let Some(target) = target.as_mapping_mut() {
                expand_paths(target, "inputs")?;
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

/// One level of path groups is only a layout choice. Flatten before merging
/// presets so matching, precedence and deployment history see the same list.
fn expand_paths(fields: &mut Mapping, field: &str) -> Result<()> {
    let Some(paths) = fields.get_mut(field).and_then(Value::as_sequence_mut) else {
        return Ok(());
    };
    if !paths.iter().any(Value::is_sequence) {
        return Ok(());
    }
    for item in std::mem::take(paths) {
        if let Value::Sequence(group) = item {
            if group.is_empty() || group.iter().any(|p| p.as_str().is_none_or(str::is_empty)) {
                bail!("each group in `{field}` must contain one or more non-empty paths");
            }
            paths.extend(group);
        } else {
            paths.push(item);
        }
    }
    Ok(())
}

fn expand_replace_all(item: &mut Value) -> Result<()> {
    let Some(fields) = item.as_mapping_mut() else {
        return Ok(());
    };
    let Some(pattern) = fields.shift_remove("replace_all") else {
        return Ok(());
    };
    if pattern.as_str().is_none_or(str::is_empty) {
        bail!("sync `replace_all` must be a non-empty pattern");
    }
    if ["pattern", "pointer", "every"]
        .iter()
        .any(|key| fields.contains_key(*key))
    {
        bail!("sync `replace_all` cannot be combined with `pattern`, `pointer` or `every`");
    }
    fields.insert(key("pattern"), pattern);
    fields.insert(key("every"), Value::Bool(true));
    Ok(())
}

pub(crate) const CARGO_VERSION: &str = r#"^version = "{version}"$"#;

/// Keep tag metadata together in YAML, but merge each setting independently
/// with an inherited release policy.
fn expand_tag(package: &mut Mapping) -> Result<()> {
    let Some(fields) = package.get_mut("tag").and_then(Value::as_mapping_mut) else {
        return Ok(());
    };
    let mut fields = std::mem::take(fields);
    let Some(name) = fields.shift_remove("name").filter(Value::is_string) else {
        bail!("release tag needs a string `name`");
    };
    if package.contains_key("title") || package.contains_key("major_tag") {
        bail!("put `title` and `major` inside the release tag or use a string tag");
    }
    package.insert(key("tag"), name);
    for (nested, field) in [("title", "title"), ("major", "major_tag")] {
        if let Some(value) = fields.shift_remove(nested) {
            if (nested == "major" && !value.is_bool()) || (nested == "title" && !value.is_string())
            {
                bail!("release tag expects a string `title` and a boolean `major`");
            }
            package.insert(key(field), value);
        }
    }
    if !fields.is_empty() {
        bail!("release tag accepts only `name`, `title` and `major`");
    }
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
        expand_tag(package)?;
        expand_paths(package, "paths")?;
        if let Some(version) = package.get_mut(key("version")) {
            expand_location(version);
        }
        if let Some(sync) = package
            .get_mut(key("sync"))
            .and_then(Value::as_sequence_mut)
        {
            for mut item in std::mem::take(sync) {
                if let Some(fields) = item.as_mapping_mut()
                    && let Some(files) = fields.shift_remove("cargo_version")
                {
                    if !fields.is_empty() {
                        bail!("sync `cargo_version` must be the only field in its entry");
                    }
                    fields.insert(key("files"), files);
                    fields.insert(key("pattern"), string(CARGO_VERSION));
                }
                expand_replace_all(&mut item)?;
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

fn valid_origin(value: &str) -> bool {
    value.strip_prefix("https://").is_some_and(|host| {
        host.starts_with(|c: char| c.is_ascii_alphanumeric())
            && host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
    })
}

/// A path on the checked host: a single leading `/`, no backslash or whitespace.
fn valid_path(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains(|c: char| c == '\\' || c.is_whitespace())
}

/// Splits an HTTPS URL into its origin and a non-empty path, or rejects it.
pub(crate) fn split_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://")?;
    let slash = "https://".len() + rest.find('/')?;
    let (origin, path) = url.split_at(slash);
    (valid_origin(origin) && valid_path(path)).then_some((origin, path))
}

/// `revision_url` on the target, with `check` as a list of paths on the same
/// origin, stands for `check: {revision_url, urls}`.
fn expand_check(target: &mut Mapping, label: &str) -> Result<()> {
    let list = target.get("check").is_some_and(Value::is_sequence);
    let Some(revision) = target.shift_remove("revision_url") else {
        if list {
            bail!("{label} lists `check` paths without a target-level `revision_url`");
        }
        return Ok(());
    };
    if target.contains_key("check") && !list {
        bail!("{label} sets `revision_url` with a `check` mapping; use one form");
    }
    let Some((origin, path)) = revision.as_str().and_then(split_url) else {
        bail!("`revision_url` for {label} must be an HTTPS URL with a path");
    };
    let mut check = Mapping::new();
    if let Some(paths) = target.shift_remove("check") {
        if paths.as_sequence().is_none_or(Vec::is_empty) {
            bail!("`check` for {label} must list one or more paths, or be omitted");
        }
        check.insert(key("urls"), paths);
    }
    check.insert(key("origin"), string(origin));
    check.insert(key("revision_url"), string(path));
    target.insert(key("check"), Value::Mapping(check));
    Ok(())
}

pub(crate) fn expand_target(target: &mut Mapping, label: &str) -> Result<()> {
    expand_check(target, label)?;
    if let Some(check) = target.get_mut("check").and_then(Value::as_mapping_mut)
        && let Some(origin) = check.shift_remove("origin")
    {
        let Some(origin) = origin.as_str().filter(|s| valid_origin(s)) else {
            bail!("{label} needs an HTTPS origin without a path");
        };
        let prefix = |value: &mut Value| -> Result<()> {
            let Some(path) = value.as_str().filter(|s| valid_path(s)) else {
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
    if target.contains_key("worker") && target.contains_key("open_next") {
        bail!("{label} sets both `worker` and `open_next`; use one form");
    }
    for mode in ["worker", "open_next"] {
        let Some(directory) = target.shift_remove(mode) else {
            continue;
        };
        if target.contains_key("steps") {
            bail!("{label} sets both `{mode}` and `steps`; use one form");
        }
        // `true` runs the steps at the repository root, without a working directory.
        let directory = match &directory {
            Value::Bool(true) => None,
            Value::String(path) if !path.is_empty() => Some(path.as_str()),
            _ => bail!("`{mode}` for {label} must be `true` or a directory such as apps/web"),
        };
        let step = |name: &str, command: &str, args: &[&str]| {
            let mut fields = Mapping::new();
            fields.insert(key("name"), string(name));
            fields.insert(key("command"), string(command));
            fields.insert(
                key("args"),
                Value::Sequence(args.iter().map(|s| string(s)).collect()),
            );
            if let Some(directory) = directory {
                fields.insert(key("working_directory"), string(directory));
            }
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
    fn true_runs_generated_deploy_steps_at_the_repository_root() {
        same(
            "deploy:\n  targets:\n    web:\n      package: web\n      worker: true\n",
            "deploy:\n  targets:\n    web:\n      package: web\n      steps:\n        - name: Deploy to Cloudflare Workers\n          command: wrangler\n          args: [deploy]\n",
        );
        same(
            "deploy:\n  targets:\n    web:\n      package: web\n      open_next: true\n",
            "deploy:\n  targets:\n    web:\n      package: web\n      steps:\n        - name: Build the Worker with OpenNext\n          command: pnpm\n          args: [exec, opennextjs-cloudflare, build]\n        - name: Deploy to Cloudflare Workers\n          command: pnpm\n          args: [exec, opennextjs-cloudflare, deploy]\n",
        );
        same(
            "deploy:\n  targets:\n    web:\n      open_next: apps/web\n",
            "deploy:\n  targets:\n    web:\n      steps:\n        - name: Build the Worker with OpenNext\n          command: pnpm\n          args: [exec, opennextjs-cloudflare, build]\n          working_directory: apps/web\n        - name: Deploy to Cloudflare Workers\n          command: pnpm\n          args: [exec, opennextjs-cloudflare, deploy]\n          working_directory: apps/web\n",
        );
        for mode in ["worker", "open_next"] {
            for invalid in ["false", "''", "1", "[apps/web]", "{dir: apps/web}", "~"] {
                let message = error(&format!(
                    "deploy:\n  targets:\n    web:\n      {mode}: {invalid}\n"
                ));
                assert!(message.contains("`true` or a directory"), "{message}");
            }
            assert!(
                error(&format!(
                    "deploy:\n  targets:\n    web:\n      {mode}: true\n      steps: []\n"
                ))
                .contains(&format!("both `{mode}` and `steps`"))
            );
        }
        for (worker, open_next) in [("true", "true"), ("apps/web", "true"), ("true", "apps/web")] {
            assert!(
                error(&format!(
                    "deploy:\n  targets:\n    web:\n      worker: {worker}\n      open_next: {open_next}\n"
                ))
                .contains("both `worker` and `open_next`")
            );
        }
    }

    #[test]
    fn malformed_groups_and_conflicting_sync_rules_are_rejected() {
        for group in ["[]", "[1]", "['']", "[[nested]]"] {
            let message = error(&format!("deploy: {{ignore: [{group}]}}"));
            assert!(message.contains("group in `ignore`"), "{message}");
        }
        for rule in [
            "replace_all: ''",
            "replace_all: true",
            "replace_all: v, pattern: p",
            "replace_all: v, pointer: /version",
            "replace_all: v, every: false",
        ] {
            let message = error(&format!(
                "release:\n  packages:\n    app:\n      sync: [{{file: a.md, {rule}}}]"
            ));
            assert!(message.contains("replace_all"), "{message}");
        }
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
    fn release_shortcuts_reject_mixed_or_invalid_settings() {
        for fields in [
            "tag: {major: true}",
            "tag: {name: v, major: null}",
            "tag: {name: v, extra: true}",
            "tag: {name: v}\n      title: duplicate",
            "tag: {name: v}\n      major_tag: false",
            "sync: [{cargo_version: []}]",
            "sync: [{cargo_version: [Cargo.toml], file: other}]",
        ] {
            let policy = format!("release:\n  packages:\n    app:\n      {fields}\n");
            assert!(expanded(&policy).is_err(), "{fields}");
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
    fn check_paths_share_the_revision_origin_and_preserve_query_strings() {
        let policy = |revision: &str, path: &str| {
            format!(
                "deploy:\n  targets:\n    web:\n      revision_file: dist/release.json\n      revision_url: '{revision}'\n      check: ['/', '{path}']\n"
            )
        };
        same(
            &policy("https://example.com/release.json", "/docs/?a=1"),
            "deploy:\n  targets:\n    web:\n      revision_file: dist/release.json\n      check:\n        urls: ['https://example.com/', 'https://example.com/docs/?a=1']\n        revision_url: https://example.com/release.json\n",
        );
        for path in [
            "//other.host",
            "https://other.host/",
            "relative",
            "/\\other.host",
            "/a b",
            "",
        ] {
            let message = error(&policy("https://example.com/release.json", path));
            assert!(message.contains("single /"), "{path}: {message}");
        }
        for revision in [
            "http://example.com/release.json",
            "https://example.com",
            "https://example.com@other.host/release.json",
            "https://example.com:8443/release.json",
            "https://-example.com/release.json",
            "https://example.com//release.json",
            "https://example.com/release .json",
            "/release.json",
        ] {
            let message = error(&policy(revision, "/"));
            assert!(
                message.contains("HTTPS URL with a path"),
                "{revision}: {message}"
            );
        }
    }

    #[test]
    fn revision_url_alone_checks_only_the_marker() {
        same(
            "deploy:\n  targets:\n    web:\n      external_revision: true\n      revision_url: https://example.com/release.json\n",
            "deploy:\n  targets:\n    web:\n      external_revision: true\n      check:\n        revision_url: https://example.com/release.json\n",
        );
    }

    #[test]
    fn mixed_and_malformed_check_forms_are_rejected() {
        let target = |fields: &str| format!("deploy:\n  targets:\n    web:\n{fields}");
        let revision = "      revision_url: https://example.com/release.json\n";
        for (fields, message) in [
            (
                format!("{revision}      check:\n        urls: ['https://example.com/']\n"),
                "with a `check` mapping",
            ),
            (
                format!(
                    "{revision}      check:\n        revision_url: https://example.com/release.json\n"
                ),
                "with a `check` mapping",
            ),
            (
                format!("{revision}      check: /\n"),
                "with a `check` mapping",
            ),
            (
                format!("{revision}      check: ~\n"),
                "with a `check` mapping",
            ),
            (format!("{revision}      check: []\n"), "one or more paths"),
            (format!("{revision}      check: [1]\n"), "single /"),
            (format!("{revision}      check: [[/]]\n"), "single /"),
            ("      check: [/]\n".to_owned(), "without a target-level"),
            (
                "      revision_url: 1\n".to_owned(),
                "HTTPS URL with a path",
            ),
            (
                "      revision_url: [https://example.com/]\n".to_owned(),
                "HTTPS URL with a path",
            ),
        ] {
            let error = error(&target(&fields));
            assert!(error.contains(message), "{message} missing from {error}");
        }
    }

    #[test]
    fn long_form_checks_are_unchanged() {
        let text = "deploy:\n  targets:\n    web:\n      revision_file: dist/release.json\n      check:\n        urls: ['https://example.com/', 'https://other.example/']\n        revision_url: https://example.com/release.json\n";
        same(text, text);
    }

    #[test]
    fn full_configuration_is_unchanged() {
        let text = "tools:\n  eslint:\n    enabled: true\ntasks:\n  t:\n    command: pnpm\n    args: [test]\n";
        same(text, text);
        same("[1, 2]\n", "[1, 2]\n");
    }
}
