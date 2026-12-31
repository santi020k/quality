//! Recognize direct commands and ordinary package scripts without evaluating a shell.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::Value;

use super::graph::Workspace;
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
    /// A package script, and whether the manager also runs its `pre` and `post` scripts.
    Script(&'a str, bool),
    /// `npm publish` of a folder, which runs the package's publish lifecycle scripts.
    PublishPackage,
    Other,
}

/// The scripts `npm publish` runs for a folder: `prepublishOnly`, `publish` and
/// `postpublish` itself, and `prepack`, `prepare` and `postpack` through npm pack.
const NPM_PUBLISH_SCRIPTS: [&str; 6] = [
    "prepublishOnly",
    "prepack",
    "prepare",
    "postpack",
    "publish",
    "postpublish",
];

/// The folder that `npm publish <args>` packs. A tarball, a registry or git
/// spec, or a word this module cannot place runs no package scripts.
fn npm_publish_folder(args: &[&str]) -> Option<Selector> {
    let mut rest = args;
    let mut operands = false;
    while let [word, tail @ ..] = rest {
        rest = tail;
        if *word == "--" && !operands {
            operands = true;
        } else if operands || !word.starts_with('-') {
            // npm-package-arg treats words that start with `.`, `/` or `\` as files.
            let file = word.strip_prefix("file:");
            let path = file.unwrap_or(word);
            let lower = path.to_ascii_lowercase();
            return if [".tgz", ".tar.gz", ".tar"]
                .iter()
                .any(|ext| lower.ends_with(ext))
                || (file.is_none() && !path.starts_with(['.', '/', '\\']))
            {
                None
            } else if path == "." || path == "./" {
                Some(Selector::Here)
            } else {
                Some(Selector::Directory(path.to_owned()))
            };
        } else if !word.contains('=')
            && matches!(
                *word,
                "--tag"
                    | "--access"
                    | "--otp"
                    | "--registry"
                    | "--scope"
                    | "--auth-type"
                    | "--provenance-file"
                    | "--userconfig"
                    | "--cache"
                    | "--loglevel"
                    | "--workspace"
                    | "-w"
                    | "--prefix"
                    | "-C"
            )
        {
            rest = rest.get(1..).unwrap_or_default();
        }
    }
    Some(Selector::Here)
}

/// The package whose scripts a package manager command runs.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Selector {
    /// The directory where the command starts.
    Here,
    /// A directory relative to the one where the command starts.
    Directory(String),
    /// A workspace package by name.
    Package(String),
    /// A workspace package by its directory, relative to the workspace root or to the start.
    Member { path: String, from_root: bool },
    /// The workspace root.
    WorkspaceRoot,
    /// Several packages, a pattern or an option this module does not resolve.
    /// Its scripts are not followed, and never fall back to another package.
    Unknown,
}

/// A second location option makes the selection ambiguous.
fn choose(current: &mut Selector, next: Selector) {
    *current = if *current == Selector::Here {
        next
    } else {
        Selector::Unknown
    };
}

/// A workspace selector names one package, or the package in one directory.
fn package(selector: &str, from_root: bool) -> Selector {
    if selector.is_empty()
        || selector.contains("...")
        || selector.contains(['*', '?', '{', '}', '[', ']', '!', '^', '$', '`', '~'])
    {
        Selector::Unknown
    } else if selector.starts_with('.')
        || (from_root && selector.contains('/') && !selector.starts_with('@'))
    {
        Selector::Member {
            path: selector.to_owned(),
            from_root,
        }
    } else {
        Selector::Package(selector.to_owned())
    }
}

/// Interpret one leading package manager option. Returns `None` when `args`
/// does not start with an option, else the location it selects, if any, and
/// the words after the option and its value.
fn option<'w, 'a>(manager: &str, args: &'w [&'a str]) -> Option<(Option<Selector>, &'w [&'a str])> {
    let (&word, mut tail) = args.split_first()?;
    if !word.starts_with('-') || word == "--" {
        return None;
    }
    let (flag, mut value) = match word.split_once('=') {
        Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
        _ => (word, None),
    };
    let takes_value = matches!(
        flag,
        "--filter"
            | "-F"
            | "--filter-prod"
            | "--workspace"
            | "-w"
            | "--dir"
            | "-C"
            | "--prefix"
            | "--cwd"
    ) && !(manager == "pnpm" && flag == "-w");
    if takes_value
        && value.is_none()
        && let [next, rest @ ..] = tail
    {
        value = Some(*next);
        tail = rest;
    }
    let selector = match (manager, flag, value) {
        ("pnpm", "-w" | "--workspace-root", _) => Selector::WorkspaceRoot,
        ("pnpm", "--dir" | "-C", Some(path))
        | ("npm", "--prefix" | "-C", Some(path))
        | ("yarn" | "bun", "--cwd", Some(path)) => Selector::Directory(path.to_owned()),
        ("pnpm" | "bun", "--filter" | "-F", Some(filter)) => package(filter, false),
        ("npm", "--workspace" | "-w", Some(name)) => package(name, true),
        (
            _,
            "-r"
            | "--recursive"
            | "--workspaces"
            | "-ws"
            | "--include-workspace-root"
            | "-g"
            | "--global",
            _,
        ) => Selector::Unknown,
        _ if takes_value => Selector::Unknown,
        _ => return Some((None, tail)),
    };
    Some((Some(selector), tail))
}

/// Whether the manager runs its own command for `name` instead of a package
/// script of that name. npm runs scripts only through `run` and a few aliases.
fn builtin(manager: &str, name: &str) -> bool {
    match manager {
        "npm" => !matches!(name, "test" | "start" | "stop" | "restart"),
        _ => {
            matches!(
                name,
                "install" | "i" | "add" | "remove" | "update" | "publish" | "init" | "audit"
            ) || (name == "npm" && matches!(manager, "yarn" | "bun"))
        }
    }
}

#[cfg(test)]
fn classify<'a>(words: &[&'a str]) -> Command<'a> {
    invocation(words).0
}

/// Classify a command, together with the package whose scripts it runs.
fn invocation<'a>(mut words: &[&'a str]) -> (Command<'a>, Selector) {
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
    if let [
        manager @ ("pnpm" | "npm" | "yarn" | "bun" | "npx"),
        rest @ ..,
    ] = words
    {
        let manager: &str = manager;
        let mut selector = Selector::Here;
        let mut args = rest;
        loop {
            if let ["workspace", name, tail @ ..] = args {
                let next = if manager == "yarn" {
                    package(name, false)
                } else {
                    Selector::Unknown
                };
                choose(&mut selector, next);
                args = tail;
            } else if let Some((next, tail)) = option(manager, args) {
                if let Some(next) = next {
                    choose(&mut selector, next);
                }
                args = tail;
            } else {
                break;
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
                let (explicit, mut args) = match args {
                    ["run" | "run-script", tail @ ..] => (true, tail),
                    _ => (false, args),
                };
                // Options between `run` and the script name belong to the manager.
                // npm still runs the named script with --ignore-scripts.
                if explicit {
                    while let Some((next, tail)) = option(manager, args) {
                        if let Some(next) = next {
                            choose(&mut selector, next);
                        }
                        args = tail;
                    }
                }
                // npm also reads its options after the script name. Options
                // after the separator belong to the script, not to npm.
                if manager == "npm" {
                    let mut options = args.get(1..).unwrap_or_default();
                    while let [word, tail @ ..] = options {
                        if *word == "--" {
                            break;
                        }
                        match option(manager, options) {
                            Some((next, rest)) => {
                                if let Some(next) = next {
                                    choose(&mut selector, next);
                                }
                                options = rest;
                            }
                            None => options = tail,
                        }
                    }
                }
                let lifecycle = manager == "npm"
                    && !words
                        .iter()
                        .take_while(|word| **word != "--")
                        .any(|word| matches!(*word, "--ignore-scripts" | "--ignore-scripts=true"));
                let command = match args.first().copied() {
                    None => Command::Other,
                    // `npm ci` installs dependencies, while `npm run ci` runs a script.
                    Some(name) if !explicit && builtin(manager, name) => {
                        match (name, args.get(1).copied()) {
                            ("publish", _)
                                if manager == "npm" && lifecycle && publish == Command::Publish =>
                            {
                                match npm_publish_folder(&args[1..]) {
                                    Some(folder) => {
                                        // npm ignores workspace selection for an explicit path.
                                        if folder != Selector::Here {
                                            selector = folder;
                                        } else if matches!(selector, Selector::Directory(_)) {
                                            selector = Selector::Unknown;
                                        }
                                        Command::PublishPackage
                                    }
                                    None => Command::Publish,
                                }
                            }
                            ("publish", _) | ("npm", Some("publish")) => publish,
                            (
                                "t" | "tst" | "it" | "cit" | "install-test" | "install-ci-test",
                                _,
                            ) => Command::Validate,
                            _ => Command::Other,
                        }
                    }
                    Some(
                        "lint" | "check" | "typecheck" | "type-check" | "test" | "validate"
                        | "verify" | "check:types" | "test:unit",
                    ) => Command::Validate,
                    Some("deploy" | "publish") if words.contains(&"--dry-run") => Command::Other,
                    Some("publish") => Command::Publish,
                    Some(name) => Command::Script(
                        name,
                        lifecycle && (explicit || matches!(name, "start" | "stop" | "restart")),
                    ),
                };
                return (command, selector);
            }
        }
    }
    (direct(words, publish), Selector::Here)
}

/// Classify a command that is not a package script.
fn direct<'a>(words: &[&'a str], publish: Command<'a>) -> Command<'a> {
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

pub(super) fn validates(root: &Path, program: &str, args: &[String]) -> Result<bool> {
    let mut problems = Problems::new(root);
    let mut pending = Vec::new();
    problems.step(program, args, None, &mut pending);
    problems.follow(root, None, pending)?;
    Ok(problems.validation)
}

/// What a workflow `run` script does, directly and through package scripts.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Effects {
    pub(super) validation: bool,
    pub(super) publication: bool,
}

/// Share manifest and workspace lookups across workflow steps, but evaluate
/// each step independently so its guard only applies to its own commands.
pub(super) struct WorkflowScripts(Problems);

impl WorkflowScripts {
    pub(super) fn new(root: &Path) -> Self {
        Self(Problems::new(root))
    }

    pub(super) fn effects(&mut self, directory: Option<&Path>, script: &str) -> Result<Effects> {
        let problems = &mut self.0;
        problems.visited.clear();
        problems.validation = false;
        problems.publication = false;
        let mut pending = Vec::new();
        problems.script(script, None, &mut pending);
        if let Some(directory) = directory {
            problems.follow(directory, None, pending)?;
        }
        Ok(Effects {
            validation: problems.validation,
            publication: problems.publication,
        })
    }
}

/// Package scripts already inspected, by package directory.
pub(super) type Inspected = BTreeSet<(PathBuf, String)>;

/// The package lifecycle can publish a project with or without a Quality deploy
/// target. Scripts in `inspected` were already reported with a target.
pub(super) fn root_deploy_validates(root: &Path, inspected: Inspected) -> Result<bool> {
    let mut problems = Problems {
        visited: inspected,
        ..Problems::new(root)
    };
    problems.follow(root, None, here(lifecycle("deploy")))?;
    Ok(problems.validation)
}

/// A script together with the `pre` and `post` scripts that run around it.
fn lifecycle(name: &str) -> Vec<String> {
    vec![format!("post{name}"), format!("pre{name}"), name.to_owned()]
}

/// Scripts of the package where the command starts.
fn here(names: Vec<String>) -> Vec<(Selector, String)> {
    names
        .into_iter()
        .map(|name| (Selector::Here, name))
        .collect()
}

/// Whether a path names one directory without shell expansion.
fn static_path(path: &str) -> bool {
    !path.is_empty() && !path.contains(['$', '`']) && !path.starts_with('~')
}

/// `path` relative to `cwd`, a directory relative to the start.
fn under(cwd: &str, path: &str) -> String {
    if cwd.is_empty() || path.starts_with('/') {
        path.to_owned()
    } else {
        format!("{cwd}/{path}")
    }
}

/// A selector relative to the start, for a command run in `cwd`. A command
/// in an unknown directory never selects a package by location.
fn rebase(selector: Selector, cwd: Option<&str>) -> Selector {
    match (selector, cwd) {
        (selector, Some("")) => selector,
        (Selector::Here, Some(cwd)) => Selector::Directory(cwd.to_owned()),
        (Selector::Directory(path), Some(cwd)) => Selector::Directory(under(cwd, &path)),
        (
            Selector::Member {
                path,
                from_root: false,
            },
            Some(cwd),
        ) => Selector::Member {
            path: under(cwd, &path),
            from_root: false,
        },
        (Selector::Here | Selector::Directory(_) | Selector::Member { .. }, None) => {
            Selector::Unknown
        }
        (selector, _) => selector,
    }
}

struct Problems {
    validation: bool,
    publication: bool,
    duplicate: bool,
    visited: Inspected,
    root: PathBuf,
    /// The canonical root, when it exists. Nothing outside it is read.
    canonical: Option<PathBuf>,
    /// Loaded on the first workspace selector. `None` inside when it cannot be loaded.
    workspace: std::cell::OnceCell<Option<Workspace>>,
    manifests: BTreeMap<PathBuf, Option<Value>>,
}

impl Problems {
    fn new(root: &Path) -> Self {
        Self {
            validation: false,
            publication: false,
            duplicate: false,
            visited: Inspected::new(),
            root: root.to_owned(),
            canonical: root.canonicalize().ok(),
            workspace: std::cell::OnceCell::new(),
            manifests: BTreeMap::new(),
        }
    }

    fn step(
        &mut self,
        program: &str,
        args: &[String],
        build: Option<&str>,
        pending: &mut Vec<(Selector, String)>,
    ) {
        let words = std::iter::once(program)
            .chain(args.iter().map(String::as_str))
            .collect::<Vec<_>>();
        if let ["sh" | "bash" | "zsh", "-c" | "-ec" | "-lc", script, ..] = words.as_slice() {
            self.script(script, build, pending);
        } else {
            let (cmd, selector) = invocation(&words);
            self.record(cmd, selector, build, pending);
        }
    }

    fn record(
        &mut self,
        cmd: Command<'_>,
        selector: Selector,
        build: Option<&str>,
        pending: &mut Vec<(Selector, String)>,
    ) {
        match cmd {
            Command::Validate => self.validation = true,
            Command::Publish => self.publication = true,
            Command::Build(task) => self.duplicate |= build == Some(task),
            Command::Script(name, hooks) => {
                self.duplicate |= build == Some(name);
                self.publication |= name == "deploy";
                let names = if hooks {
                    lifecycle(name)
                } else {
                    vec![name.to_owned()]
                };
                pending.extend(names.into_iter().map(|name| (selector.clone(), name)));
            }
            Command::PublishPackage => {
                self.publication = true;
                pending.extend(
                    NPM_PUBLISH_SCRIPTS
                        .iter()
                        .map(|name| (selector.clone(), (*name).to_owned())),
                );
            }
            Command::Other => {}
        }
    }

    /// Record each command, relative to the directory that earlier static `cd`
    /// commands selected. After any other `cd`, the start directory is unknown.
    fn script(&mut self, script: &str, build: Option<&str>, pending: &mut Vec<(Selector, String)>) {
        let mut cwd = Some(String::new());
        for part in commands(script) {
            let words = shell_words(part);
            let words = words.iter().map(String::as_str).collect::<Vec<_>>();
            match words.as_slice() {
                ["cd" | "pushd", dir] if static_path(dir) && !dir.starts_with('-') => {
                    cwd = cwd.map(|cwd| under(&cwd, dir));
                }
                ["cd" | "pushd" | "popd", ..] => cwd = None,
                _ => {
                    let (cmd, selector) = invocation(&words);
                    self.record(cmd, rebase(selector, cwd.as_deref()), build, pending);
                }
            }
        }
    }

    /// Whether `path` exists inside the root, after resolving symbolic links.
    fn inside(&self, path: &Path) -> bool {
        match (&self.canonical, path.canonicalize()) {
            (Some(root), Ok(path)) => path.starts_with(root),
            _ => false,
        }
    }

    /// The package directory a selector names, from the directory where the
    /// command starts. Anything this module cannot resolve is not followed.
    fn resolve(&self, from: &Path, selector: &Selector) -> Option<PathBuf> {
        let path = static_path;
        let target = match selector {
            Selector::Here => Some(from.to_owned()),
            Selector::Directory(directory) if path(directory.as_str()) => {
                Some(from.join(directory))
            }
            Selector::WorkspaceRoot => Some(self.root.clone()),
            Selector::Package(name) => {
                let directory = self.workspace()?.members.get(name)?.directory.clone();
                Some(self.root.join(directory))
            }
            Selector::Member {
                path: member,
                from_root,
            } if path(member.as_str()) => {
                let base = if *from_root {
                    self.root.clone()
                } else {
                    from.to_owned()
                };
                let wanted = base.join(member).canonicalize().ok()?;
                let root = self.root.clone();
                self.workspace()?
                    .members
                    .values()
                    .filter_map(|m| root.join(&m.directory).canonicalize().ok())
                    .find(|directory| *directory == wanted)
            }
            _ => None,
        }?
        .canonicalize()
        .ok()?;
        target
            .starts_with(self.canonical.as_ref()?)
            .then_some(target)
    }

    fn workspace(&self) -> Option<&Workspace> {
        let root = &self.root;
        self.workspace
            .get_or_init(|| Workspace::load(root).ok())
            .as_ref()
    }

    /// The manifest in `directory`, read once, when it is a file inside the root.
    fn manifest(&mut self, directory: &Path) -> Result<Option<&Value>> {
        if !self.manifests.contains_key(directory) {
            let path = directory.join("package.json");
            let manifest = if path.is_file() && self.inside(&path) {
                Some(serde_json::from_slice::<Value>(&std::fs::read(&path)?)?)
            } else {
                None
            };
            self.manifests.insert(directory.to_owned(), manifest);
        }
        Ok(self.manifests[directory].as_ref())
    }

    fn follow(
        &mut self,
        directory: &Path,
        build: Option<&str>,
        pending: Vec<(Selector, String)>,
    ) -> Result<()> {
        if pending.is_empty() || !self.inside(directory) {
            return Ok(());
        }
        let mut work = Vec::new();
        for (selector, name) in pending {
            if let Some(target) = self.resolve(directory, &selector) {
                work.push((target, name));
            }
        }
        // The visited set makes recursive and mutually recursive scripts
        // terminate, including across packages.
        while let Some((directory, name)) = work.pop() {
            if !self.visited.insert((directory.clone(), name.clone())) {
                continue;
            }
            let Some(script) = self
                .manifest(&directory)?
                .and_then(|manifest| manifest["scripts"][&name].as_str())
                .map(str::to_owned)
            else {
                continue;
            };
            let mut next = Vec::new();
            self.script(&script, build, &mut next);
            for (selector, name) in next {
                if let Some(target) = self.resolve(&directory, &selector) {
                    work.push((target, name));
                }
            }
        }
        Ok(())
    }
}

/// Report each target, with the package scripts that the targets inspected.
pub(super) fn violations(
    root: &Path,
    settings: &DeploySettings,
) -> Result<(Vec<String>, Inspected)> {
    let planner = settings
        .targets
        .values()
        .any(|t| t.package.is_some())
        .then(|| Planner::new(root, settings))
        .transpose()?;
    let mut findings = Vec::new();
    let mut inspected = Inspected::new();
    for (id, target) in &settings.targets {
        let task = planner.as_ref().and_then(|p| p.build_task(target));
        let build = task.as_deref();
        let mut problems = Problems::new(root);
        if target.steps.is_empty()
            && let (Some(planner), Some(name)) = (&planner, &target.package)
        {
            let directory = root.join(&planner.workspace.members[name].directory);
            problems.follow(&directory, build, here(lifecycle("deploy")))?;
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
        // A script that validates marks every target that reaches it, so the
        // root audit only needs the scripts that no target inspected.
        inspected.append(&mut problems.visited);
        if problems.duplicate {
            findings.push(format!("deploy target `{id}` repeats the Turbo build. Remove the second build or set `build: false` if the deploy script owns it."));
        }
    }
    Ok((findings, inspected))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn publishes(script: &str) -> bool {
        WorkflowScripts::new(Path::new("."))
            .effects(None, script)
            .unwrap()
            .publication
    }

    fn validation_command(script: &str) -> bool {
        WorkflowScripts::new(Path::new("."))
            .effects(None, script)
            .unwrap()
            .validation
    }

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

    #[test]
    fn v6_only_npm_runs_lifecycle_scripts_around_a_named_script() {
        let script = |words: &[&str]| match classify(words) {
            Command::Script(name, hooks) => (name.to_owned(), hooks),
            _ => panic!("{words:?}"),
        };
        assert_eq!(script(&["npm", "run", "ship"]), ("ship".to_owned(), true));
        assert_eq!(
            script(&["npm", "run-script", "ship"]),
            ("ship".to_owned(), true)
        );
        assert_eq!(
            script(&["npm", "run", "ship", "--", "--ignore-scripts"]),
            ("ship".to_owned(), true)
        );
        assert_eq!(script(&["npm", "start"]), ("start".to_owned(), true));
        for words in [
            &["pnpm", "run", "ship"][..],
            &["yarn", "run", "ship"],
            &["bun", "run", "ship"],
            &["npx", "ship"],
            &["npm", "run", "ship", "--ignore-scripts"],
            &["npm", "--ignore-scripts", "run", "ship"],
            &["npm", "run", "--ignore-scripts", "ship"],
            &["npm", "run", "ship", "--ignore-scripts=true"],
        ] {
            assert_eq!(script(words), ("ship".to_owned(), false), "{words:?}");
        }
    }

    #[test]
    fn v6_follows_the_npm_publish_lifecycle_of_the_published_folder() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "package.json",
            r#"{"scripts":{"prepublishOnly":"npm test","ship":"npm publish ./lib"}}"#,
        );
        write(
            "lib/package.json",
            r#"{"scripts":{"prepack":"pnpm run lint"}}"#,
        );
        write("plain/package.json", r#"{"scripts":{"build":"tsc"}}"#);
        let effects = |script: &str| {
            WorkflowScripts::new(root)
                .effects(Some(root), script)
                .unwrap()
        };
        for script in [
            "npm publish",
            "npm publish .",
            "npm publish --tag next --access public",
            "npm publish --provenance -- .",
            "npm publish ./lib",
            "npm publish file:lib",
            "npm publish -w plain ./lib",
            "npm publish ./lib/ --ignore-scripts=false",
            "npm run ship",
        ] {
            let effects = effects(script);
            assert!(effects.publication && effects.validation, "{script}");
        }
        for script in [
            "npm publish --ignore-scripts",
            "npm --ignore-scripts publish ./lib",
            "npm publish ./plain",
            "npm publish --ignore-scripts=true",
            "npm publish ./lib/pkg-1.0.0.tgz",
            "npm publish lib",
            "npm publish pkg@1.0.0",
            "npm publish --prefix lib",
            "pnpm publish",
        ] {
            let effects = effects(script);
            assert!(effects.publication && !effects.validation, "{script}");
        }
        let dry = effects("npm publish --dry-run");
        assert!(!dry.publication && !dry.validation);
        // A folder outside the checkout is never read.
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(
            outside.path().join("package.json"),
            r#"{"scripts":{"prepublishOnly":"npm test"}}"#,
        )
        .unwrap();
        let escape = format!("npm publish '{}'", outside.path().display());
        assert!(!effects(&escape).validation);
    }

    #[test]
    fn v6_follows_package_scripts_in_the_directory_a_static_cd_selects() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "package.json",
            r#"{"scripts":{"ci":"npm test","prepublishOnly":"npm test","release":"cd web && npm publish"}}"#,
        );
        write(
            "web/package.json",
            r#"{"scripts":{"ci":"tsc","prepack":"pnpm run lint"}}"#,
        );
        write("plain/package.json", r#"{"scripts":{"ci":"tsc"}}"#);
        let effects = |script: &str| {
            WorkflowScripts::new(root)
                .effects(Some(root), script)
                .unwrap()
        };
        // The scripts of the selected package run, never those of the root.
        for script in [
            "cd web && npm run ci && npm publish",
            "cd ./web; npm publish",
            "cd plain && cd ../web && npm publish",
            "npm run release",
        ] {
            let effects = effects(script);
            assert!(effects.publication && effects.validation, "{script}");
        }
        for script in [
            "cd plain && npm run ci && npm publish",
            "cd missing && npm run ci && npm publish",
            "cd \"$PACKAGE\" && npm run ci && npm publish",
            "cd && npm run ci && npm publish",
            "cd - && npm run ci && npm publish",
            "pushd web && popd && npm run ci && npm publish",
            "cd .. && npm run ci && npm publish",
        ] {
            let effects = effects(script);
            assert!(effects.publication && !effects.validation, "{script}");
        }
    }
}
