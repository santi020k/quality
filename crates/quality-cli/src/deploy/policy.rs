//! Recognize direct commands and ordinary package scripts without evaluating a shell.
use std::collections::BTreeSet;
use std::path::Path;

use anyhow::Result;
use serde_json::Value;

use super::{DeploySettings, Planner};
use crate::config::shell_words;

/// Split only at unquoted command boundaries. In particular, instructions
/// printed by echo, comments and quoted Node programs are not shell commands.
fn commands(script: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut quote = None;
    let mut escaped = false;
    let mut comment = false;
    for (index, ch) in script.char_indices() {
        if comment {
            if ch == '\n' {
                comment = false;
                start = index + 1;
            }
        } else if escaped {
            escaped = false;
        } else if ch == '\\' && quote != Some('\'') {
            escaped = true;
        } else if quote == Some(ch) {
            quote = None;
        } else if quote.is_none() {
            match ch {
                '\'' | '"' | '`' => quote = Some(ch),
                '#' if index == start || script[..index].ends_with(char::is_whitespace) => {
                    parts.push(&script[start..index]);
                    comment = true;
                }
                '\n' | '&' | '|' | ';' => {
                    parts.push(&script[start..index]);
                    start = index + 1;
                }
                _ => {}
            }
        }
    }
    if !comment {
        parts.push(&script[start..]);
    }
    parts
}

#[derive(PartialEq, Eq)]
enum Command<'a> {
    Validate,
    Publish,
    Build(&'a str),
    Script(&'a str),
    Other,
}

fn classify<'a>(mut words: &[&'a str]) -> Command<'a> {
    while let [word, rest @ ..] = words {
        if !matches!(*word, "env" | "exec" | "then" | "if" | "else")
            && !word.split_once('=').is_some_and(|(key, _)| {
                !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            })
        {
            break;
        }
        words = rest;
    }
    let publish = if words.contains(&"--dry-run") {
        Command::Other
    } else {
        Command::Publish
    };
    if let ["pnpm" | "npm" | "yarn" | "bun" | "npx", rest @ ..] = words {
        let mut args = rest;
        loop {
            match args {
                ["-w", tail @ ..] if words[0] == "pnpm" => args = tail,
                [
                    "--filter" | "-F" | "--workspace" | "-w" | "--dir" | "-C" | "workspace",
                    _,
                    tail @ ..,
                ] => args = tail,
                [flag, tail @ ..] if flag.starts_with('-') => args = tail,
                _ => break,
            }
        }
        match args {
            ["exec" | "dlx", rest @ ..] => words = rest,
            [
                "quality" | "turbo" | "wrangler" | "pawl" | "biome" | "eslint" | "vitest" | "jest"
                | "tsc",
                ..,
            ] => words = args,
            _ => {
                let args = match args {
                    ["run" | "run-script", tail @ ..] => tail,
                    _ => args,
                };
                return match args.first().copied() {
                    Some(
                        "lint" | "check" | "typecheck" | "type-check" | "test" | "validate"
                        | "verify" | "check:types" | "test:unit",
                    ) => Command::Validate,
                    Some("deploy" | "publish") if words.contains(&"--dry-run") => Command::Other,
                    Some("publish") => Command::Publish,
                    Some(name) => Command::Script(name),
                    None => Command::Other,
                };
            }
        }
    }
    if let Some(args) = quality_args(words) {
        return match args {
            ["check", ..] if !args.contains(&"--dry-run") => Command::Validate,
            ["ci", "local", ..] | ["impact", "run", ..] | ["perf", "check", ..] => {
                Command::Validate
            }
            ["deploy", "run", ..] | ["release", "publish", ..] => publish,
            _ => Command::Other,
        };
    }
    match words {
        ["pawl" | "biome", "check", ..]
        | ["eslint" | "vitest" | "jest" | "pytest", ..]
        | ["cargo", "test" | "clippy", ..]
        | ["go" | "swift", "test", ..] => Command::Validate,
        ["tsc", args @ ..] if args.contains(&"--noEmit") => Command::Validate,
        ["turbo", "run", tasks @ ..] => {
            let mut names = tasks
                .iter()
                .copied()
                .take_while(|arg| !arg.starts_with('-'));
            if names
                .clone()
                .any(|name| matches!(name, "lint" | "test" | "check" | "typecheck" | "validate"))
            {
                Command::Validate
            } else if names.any(|name| name == "build") {
                Command::Build("build")
            } else {
                Command::Other
            }
        }
        [
            "opennextjs-cloudflare" | "astro" | "vite" | "next",
            "build",
            ..,
        ] => Command::Build("build"),
        ["wrangler", "deploy", ..]
        | ["wrangler", "pages", "deploy", ..]
        | ["cargo", "publish", ..] => publish,
        _ => Command::Other,
    }
}

/// Return the subcommand words when the program is Quality, invoked bare or
/// through a path such as `$RUNNER_TEMP/quality` or `.\bin\quality.exe`,
/// after an optional global `--root <path>` or `--root=<path>`.
fn quality_args<'w, 'a>(words: &'w [&'a str]) -> Option<&'w [&'a str]> {
    let (program, rest) = words.split_first()?;
    let name = program.rsplit(['/', '\\']).next()?;
    if name != "quality" && !name.eq_ignore_ascii_case("quality.exe") {
        return None;
    }
    match rest {
        ["--root", _, tail @ ..] => Some(tail),
        ["--root"] => None,
        [flag, tail @ ..] if flag.starts_with("--root=") => Some(tail),
        _ => Some(rest),
    }
}

fn any_command(script: &str, predicate: impl Fn(Command<'_>) -> bool) -> bool {
    commands(script).into_iter().any(|part| {
        let words = shell_words(part);
        predicate(classify(
            &words.iter().map(String::as_str).collect::<Vec<_>>(),
        ))
    })
}

pub(super) fn publishes(script: &str) -> bool {
    any_command(script, |cmd| {
        matches!(cmd, Command::Publish | Command::Script("deploy"))
    })
}

pub(super) fn validation_command(script: &str) -> bool {
    any_command(script, |cmd| cmd == Command::Validate)
}

pub(super) fn validates(root: &Path, program: &str, args: &[String]) -> Result<bool> {
    let mut problems = Problems::default();
    let mut pending = Vec::new();
    problems.step(program, args, None, &mut pending);
    problems.follow(root, None, pending)?;
    Ok(problems.validation)
}

/// The package lifecycle can publish a project without a Quality deploy target.
pub(super) fn root_deploy_validates(root: &Path) -> Result<bool> {
    let mut problems = Problems::default();
    problems.follow(root, None, vec!["deploy".to_owned()])?;
    Ok(problems.validation)
}

#[derive(Default)]
struct Problems {
    validation: bool,
    duplicate: bool,
}

impl Problems {
    fn step(
        &mut self,
        program: &str,
        args: &[String],
        build: Option<&str>,
        pending: &mut Vec<String>,
    ) {
        let words = std::iter::once(program)
            .chain(args.iter().map(String::as_str))
            .collect::<Vec<_>>();
        if let ["sh" | "bash" | "zsh", "-c" | "-ec" | "-lc", script, ..] = words.as_slice() {
            self.script(script, build, pending);
        } else {
            self.record(classify(&words), build, pending);
        }
    }

    fn record(&mut self, cmd: Command<'_>, build: Option<&str>, pending: &mut Vec<String>) {
        match cmd {
            Command::Validate => self.validation = true,
            Command::Build(task) => self.duplicate |= build == Some(task),
            Command::Script(name) => {
                self.duplicate |= build == Some(name);
                pending.push(name.to_owned());
            }
            _ => {}
        }
    }

    fn script(&mut self, script: &str, build: Option<&str>, pending: &mut Vec<String>) {
        for part in commands(script) {
            let words = shell_words(part);
            self.record(
                classify(&words.iter().map(String::as_str).collect::<Vec<_>>()),
                build,
                pending,
            );
        }
    }

    fn follow(
        &mut self,
        directory: &Path,
        build: Option<&str>,
        mut pending: Vec<String>,
    ) -> Result<()> {
        let manifest = directory.join("package.json");
        if pending.is_empty() || !manifest.is_file() {
            return Ok(());
        }
        let manifest: Value = serde_json::from_slice(&std::fs::read(manifest)?)?;
        let mut seen = BTreeSet::new();
        while let Some(name) = pending.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            if name == "deploy" {
                pending.extend(["predeploy".to_owned(), "postdeploy".to_owned()]);
            }
            if let Some(script) = manifest["scripts"][&name].as_str() {
                self.script(script, build, &mut pending);
            }
        }
        Ok(())
    }
}

pub(super) fn violations(root: &Path, settings: &DeploySettings) -> Result<Vec<String>> {
    let planner = settings
        .targets
        .values()
        .any(|t| t.package.is_some())
        .then(|| Planner::new(root, settings))
        .transpose()?;
    let mut findings = Vec::new();
    for (id, target) in &settings.targets {
        let task = planner.as_ref().and_then(|p| p.build_task(target));
        let build = task.as_deref();
        let mut problems = Problems::default();
        if target.steps.is_empty()
            && let (Some(planner), Some(name)) = (&planner, &target.package)
        {
            let directory = root.join(&planner.workspace.members[name].directory);
            problems.follow(&directory, build, vec!["deploy".to_owned()])?;
        }
        for step in &target.steps {
            let mut pending = Vec::new();
            problems.step(&step.command, &step.args, build, &mut pending);
            let directory = step
                .working_directory
                .as_ref()
                .map_or_else(|| root.to_owned(), |p| root.join(p));
            problems.follow(&directory, build, pending)?;
        }
        if problems.validation {
            findings.push(format!("deploy target `{id}` runs source validation. Move it to required CI before deployment."));
        }
        if problems.duplicate {
            findings.push(format!("deploy target `{id}` repeats the Turbo build. Remove the second build or set `build: false` if the deploy script owns it."));
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v6_recognizes_validation_in_command_position_only() {
        for script in [
            "CI=true pnpm --filter web run typecheck &",
            "pnpm -w test",
            "pnpm exec tsc -p tsconfig.json --noEmit",
            "pnpm exec pawl check packages/mcp",
            "cargo test --workspace && wrangler deploy",
            "pnpm exec turbo run build lint",
            "npm run 'test'",
            "quality impact run --full",
        ] {
            assert!(validation_command(script), "{script}");
        }
        for script in [
            "echo 'example && pnpm test'",
            "echo ok # try this: pnpm test && quality check",
            "pnpm run check:security",
            "pnpm run test:smoke",
            "quality deploy artifact verify dist",
            "quality release check",
            "test -n \"$TOKEN\"",
        ] {
            assert!(!validation_command(script), "{script}");
        }
        assert!(publishes("pnpm exec wrangler deploy --config worker.jsonc"));
        assert!(!publishes("wrangler deploy --dry-run"));
        assert!(!publishes("pnpm run deploy --dry-run"));
        assert!(!publishes("echo '&& npm publish'"));
    }

    #[test]
    fn v6_recognizes_quality_invoked_through_a_path() {
        for script in [
            "\"$RUNNER_TEMP/quality\" release publish",
            "./target/debug/quality --root=app deploy run",
            "pnpm exec ./bin/quality deploy run --target web",
            "'C:\\tools\\quality.exe' --root . release publish",
        ] {
            assert!(publishes(script), "{script}");
        }
        for script in [
            "\"$RUNNER_TEMP/quality\" release publish --dry-run",
            "./target/debug/quality --root=app deploy run --dry-run",
            "./target/debug/quality --root deploy run",
            "echo './target/debug/quality release publish'",
            "./target/debug/quality release check",
            "./bin/quality-wrapper deploy run",
            "./quality/run deploy run",
            "quality --root",
        ] {
            assert!(!publishes(script), "{script}");
        }
        for script in [
            "quality --root . check",
            "\"$RUNNER_TEMP/quality\" --root=app check --changed",
            "./target/debug/quality ci local",
            "./target/debug/quality perf check --quick",
            "'.\\target\\debug\\quality.exe' impact run --full",
        ] {
            assert!(validation_command(script), "{script}");
        }
        for script in [
            "quality --root . check --dry-run",
            "./target/debug/quality --root check",
            "./target/release/quality-extra check",
            "quality --root . release check",
            "cat ./target/debug/quality check",
        ] {
            assert!(!validation_command(script), "{script}");
        }
        assert!(classify(&[r"C:\bin\quality.exe", "--root=app", "check"]) == Command::Validate);
        assert!(classify(&[r".\quality", "release", "publish"]) == Command::Publish);
        assert!(classify(&[r".\quality", "release", "publish", "--dry-run"]) == Command::Other);
    }
}
