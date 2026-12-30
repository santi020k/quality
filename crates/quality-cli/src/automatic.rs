//! Automatic task discovery: canonical test, build, type-check, and lint commands
//! that a repository already declares, added as ordinary tasks.
//!
//! A discovered task never replaces configuration. A task ID that `quality.yml`
//! already names, even a disabled one, keeps its settings, and a command that an
//! existing task already runs, directly or through package scripts, is not added
//! again. Scripts that start Quality itself, watch for changes, or only print a
//! placeholder are skipped. Only browser tests and audits use change filters.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::config::{self, Config, TaskConfig};
use crate::project::Project;

type Scripts = Map<String, Value>;

const BUILD_SCRIPTS: &[&str] = &["build"];

/// The kind of package script a task runs, with the script names that provide it.
const KINDS: [(&str, &str, &[&str]); 4] = [
    (
        "typecheck",
        "Type check",
        &["typecheck", "type-check", "check:types", "types:check"],
    ),
    ("lint", "Lint", &["lint"]),
    ("test", "Tests", &["test", "test:unit", "tests"]),
    ("build", "Build", BUILD_SCRIPTS),
];

pub(crate) const CONDITIONAL: &[(&str, &[&str])] = &[
    ("auto-browser", &["test:browser", "test:site", "test:e2e"]),
    ("auto-audit", &["check:security", "audit:deps"]),
    ("auto-cargo-audit", &["check:rust-security", "audit:rust"]),
];

/// Tools that Quality checks through its own adapters, so a lint script that runs
/// one of them would repeat that work.
const ADAPTED: &[&str] = &[
    "actionlint",
    "astro",
    "biome",
    "clippy",
    "codespell",
    "cspell",
    "detekt",
    "eslint",
    "knip",
    "ktlint",
    "oxlint",
    "pawl",
    "prettier",
    "swiftformat",
    "swiftlint",
    "tilde",
    "typos",
];

/// Adds the tasks found in `root` to `config` and returns their IDs in order.
pub(crate) fn discover(project: &Project, config: &mut Config) -> Vec<String> {
    let mut added = Vec::new();
    javascript(project, config, &mut added);
    native(&project.root, config, &mut added);
    repository_checks(&project.root, config, &mut added);
    added
}

/// Use the running CLI for read-only checks so a different global installation
/// cannot change their behavior. These commands do not enter task discovery.
fn repository_checks(root: &Path, config: &mut Config, added: &mut Vec<String>) {
    let stack = config.stack.is_some();
    let release = config.release.is_some();
    if !stack && !release {
        return;
    }
    let scripts = read_manifest(&root.join("package.json"))
        .map(|manifest| scripts_of(&manifest))
        .unwrap_or_default();
    let mut check = |id: &str, name: &str, args: &[&str]| {
        let mut task = TaskConfig {
            name: Some(name.to_owned()),
            command: "quality".into(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            ..TaskConfig::default()
        };
        if !config.tasks.contains_key(id) && !covered(config, &scripts, &task) {
            if let Ok(executable) = std::env::current_exe() {
                task.command = executable;
            }
            config.tasks.insert(id.to_owned(), task);
            added.push(id.to_owned());
        }
    };
    if stack {
        check("auto-stack", "Tool versions", &["stack", "check"]);
    }
    if release {
        // Ordinary development can have pending changes. Only a release branch
        // must already have consumed them and prepared the final release notes.
        let releasing = crate::git::output(root, &["symbolic-ref", "--short", "-q", "HEAD"])
            .is_ok_and(|branch| branch.status.success() && branch.stdout.starts_with(b"release/"));
        if releasing {
            check("auto-release", "Release readiness", &["release", "check"]);
        } else {
            check(
                "auto-release",
                "Release versions",
                &["release", "sync", "--check"],
            );
        }
    }
}

fn javascript(project: &Project, config: &mut Config, added: &mut Vec<String>) {
    let Some(manifest) = read_manifest(&project.root.join("package.json")) else {
        return;
    };
    let manager = config::package_manager(project, &manifest);
    let scripts = scripts_of(&manifest);
    let members = workspace_members(project);
    if config.tasks.is_empty()
        && let Some(script) = usable_script(
            &scripts,
            &["verify:quality", "verify", "validate", "check"],
            "check",
        )
        && !unsafe_in_members(&scripts, &members, script)
    {
        let task = script_task(
            manager,
            script,
            "check",
            format!("Repository check ({script})"),
            None,
        );
        insert(config, &scripts, "auto-check".into(), task, added);
    }
    if config::declares_dependency(&manifest, "typescript")
        && project.root.join("tsconfig.json").is_file()
        && !config::declares_dependency(&manifest, "astro")
        && usable_script(&scripts, KINDS[0].2, "typecheck").is_none()
        && !typescript_covered(config, &scripts)
    {
        let args = config::local_binary_prefix(manager)
            .iter()
            .chain(&["tsc", "--noEmit"])
            .map(|arg| arg.to_string())
            .collect();
        insert(
            config,
            &scripts,
            "auto-typecheck".into(),
            TaskConfig {
                command: manager.into(),
                args,
                name: Some("TypeScript".into()),
                ..Default::default()
            },
            added,
        );
    }
    if config::declares_dependency(&manifest, "@santi020k/astro-doctor")
        && let Some(preset) = crate::ecosystem_presets::task_preset("astro-doctor")
    {
        let args = config::local_binary_prefix(manager)
            .iter()
            .chain(&preset.args[2..])
            .map(|arg| arg.to_string())
            .collect();
        insert(
            config,
            &scripts,
            preset.id.into(),
            TaskConfig {
                command: manager.into(),
                args,
                parser: preset.parser,
                name: Some(preset.name.into()),
                ..Default::default()
            },
            added,
        );
    }
    // Every build that discovery finds, with its ID and the scripts it runs from,
    // so browser tests can depend on whichever task actually runs it.
    let mut builds: Vec<(String, TaskConfig, &Scripts)> = Vec::new();
    // Member IDs are reserved even when the task is configured or covered, so a
    // skipped first member never hands its ID (and its override) to another.
    let mut allocated = BTreeSet::new();
    for (kind, label, names) in KINDS {
        if let Some(script) = usable_script(&scripts, names, kind) {
            let task = script_task(
                manager,
                script,
                kind,
                format!("{label} ({manager} run {script})"),
                None,
            );
            let id = format!("auto-{kind}");
            if kind == "build" {
                builds.push((id.clone(), task.clone(), &scripts));
            }
            if unsafe_in_members(&scripts, &members, script) {
                continue;
            }
            insert(config, &scripts, id, task, added);
            continue;
        }
        for (directory, member) in &members {
            let Some(script) = usable_script(member, names, kind) else {
                continue;
            };
            if leaves_package(member, script) {
                continue;
            }
            let base = format!("auto-{kind}-{}", slug(directory));
            let mut id = base.clone();
            let mut ordinal = 1;
            while added.contains(&id) || allocated.contains(&id) {
                ordinal += 1;
                id = format!("{base}-{ordinal}");
            }
            allocated.insert(id.clone());
            let name = format!("{label} in {directory} ({manager} run {script})");
            let task = script_task(manager, script, kind, name, Some(PathBuf::from(directory)));
            if kind == "build" {
                builds.push((id.clone(), task.clone(), member));
            }
            insert(config, member, id, task, added);
        }
    }
    for &(id, names) in CONDITIONAL {
        let browser = id == "auto-browser";
        let kind = if browser { "test" } else { "audit" };
        let Some(script) = usable_script(&scripts, names, kind) else {
            continue;
        };
        if unsafe_in_members(&scripts, &members, script) {
            continue;
        }
        let mut task = script_task(
            manager,
            script,
            kind,
            format!("{manager} run {script}"),
            None,
        );
        if browser {
            // A build may run as its own task, under a configured override of its
            // ID, or inside another task such as `auto-check` or a member task.
            // Disabled tasks never satisfy the dependency.
            task.depends_on = config
                .tasks
                .iter()
                .filter(|(id, existing)| {
                    existing.enabled
                        && builds.iter().any(|(build_id, build, build_scripts)| {
                            *id == build_id || covers(build_scripts, existing, build)
                        })
                })
                .map(|(id, _)| id.clone())
                .collect();
        }
        insert(config, &scripts, id.into(), task, added);
    }
}

/// Rust, Go, and Swift packages at the repository root.
fn native(root: &Path, config: &mut Config, added: &mut Vec<String>) {
    let mut candidates: Vec<(&str, &str, &str, &[&str])> = Vec::new();
    if root.join("Cargo.toml").is_file() {
        candidates.push((
            "auto-cargo-test",
            "Rust tests",
            "cargo",
            &["test", "--workspace"],
        ));
        candidates.push((
            "auto-cargo-build",
            "Rust build",
            "cargo",
            &["build", "--workspace"],
        ));
    }
    if root.join("pytest.ini").is_file()
        || fs::read_to_string(root.join("pyproject.toml")).is_ok_and(|t| t.contains("[tool.pytest"))
    {
        candidates.push((
            "auto-pytest",
            "Python tests",
            if cfg!(windows) { "python" } else { "python3" },
            &["-m", "pytest"],
        ));
    }
    if root.join("go.mod").is_file() {
        candidates.push(("auto-go-vet", "Go vet", "go", &["vet", "./..."]));
        candidates.push(("auto-go-test", "Go tests", "go", &["test", "./..."]));
        candidates.push(("auto-go-build", "Go build", "go", &["build", "./..."]));
    }
    if root.join("Package.swift").is_file() {
        candidates.push(("auto-swift-build", "Swift build", "swift", &["build"]));
        // `swift test` fails when the package has no test target.
        if root.join("Tests").is_dir() {
            candidates.push(("auto-swift-test", "Swift tests", "swift", &["test"]));
        }
    }
    let scripts = read_manifest(&root.join("package.json"))
        .map(|manifest| scripts_of(&manifest))
        .unwrap_or_default();
    for (id, name, command, args) in candidates {
        let task = TaskConfig {
            name: Some(name.to_owned()),
            command: PathBuf::from(command),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            install_hint: Some(format!("Install `{command}` or disable the `{id}` task.")),
            ..TaskConfig::default()
        };
        insert(config, &scripts, id.to_owned(), task, added);
    }
}

/// Adds the task unless its ID is configured or another root-level task already runs it.
fn insert(
    config: &mut Config,
    scripts: &Scripts,
    id: String,
    task: TaskConfig,
    added: &mut Vec<String>,
) {
    if config.tasks.contains_key(&id) || covered(config, scripts, &task) {
        return;
    }
    config.tasks.insert(id.clone(), task);
    added.push(id);
}

/// Match whole-project compiler commands using the same directory and enabled
/// checks as other tasks. A task name alone says nothing about its scope.
fn typescript_covered(config: &Config, scripts: &Scripts) -> bool {
    ["tsc", "vue-tsc", "npx", "npm", "pnpm", "yarn", "bun"]
        .into_iter()
        .any(|command| {
            let mut args = match command {
                "tsc" | "vue-tsc" => vec![],
                "npx" => vec!["tsc"],
                manager => {
                    let mut args = config::local_binary_prefix(manager).to_vec();
                    args.push("tsc");
                    args
                }
            };
            args.push("--noEmit");
            let task = TaskConfig {
                command: command.into(),
                args: args.into_iter().map(str::to_owned).collect(),
                ..Default::default()
            };
            covered(config, scripts, &task)
        })
}

fn covered(config: &Config, scripts: &Scripts, task: &TaskConfig) -> bool {
    config
        .tasks
        .values()
        .any(|existing| covers(scripts, existing, task))
}

/// Whether the enabled `existing` task runs `task` in the same directory.
fn covers(scripts: &Scripts, existing: &TaskConfig, task: &TaskConfig) -> bool {
    let directory = |task: &TaskConfig| {
        task.working_directory
            .as_deref()
            .filter(|path| !matches!(path.to_str(), Some("" | ".")))
            .map(Path::to_path_buf)
    };
    if !existing.enabled || directory(existing) != directory(task) {
        return false;
    }
    let target = command_line(task);
    let target_words = words(&target);
    let script = task
        .args
        .first()
        .filter(|arg| *arg == "run")
        .and(task.args.get(1));
    let argv = std::iter::once(existing.command.to_string_lossy().into_owned())
        .chain(existing.args.iter().cloned())
        .collect::<Vec<_>>();
    if same_command(&argv, &target_words) {
        return true;
    }
    // A task runs its arguments without a shell, so `sh -c "npm run test"` or an
    // argument `&&` must not read as a step that runs the script.
    if !argv.iter().all(|word| simple_word(word)) {
        return false;
    }
    let line = argv.join(" ");
    // Only the scripts of the manifest in the task's directory are known, so
    // steps that select other packages or directories do not count.
    // Implicit lifecycle hooks may not run, so only explicit invocations count.
    let reached = reached_scripts(scripts, &line, covering_steps, runs_script_directly, false);
    let native = matches!(
        target_words.first().map(String::as_str),
        Some("go" | "cargo" | "swift")
    );
    match script {
        Some(script) => reached.contains(script),
        None => std::iter::once(line.as_str())
            .chain(
                reached
                    .iter()
                    .filter_map(|name| scripts.get(name)?.as_str()),
            )
            .flat_map(root_steps)
            .filter(|step| simple_step(step))
            .any(|step| {
                // Extra arguments such as `pytest -k smoke` may narrow the run,
                // so other tools only count when the step matches exactly.
                if native {
                    runs_whole(step, &target_words)
                } else {
                    same_command(&words(step), &target_words)
                }
            }),
    }
}

/// Whether `command` runs the native subcommand of `target` without narrowing it
/// to fewer packages or targets, so `cargo test -p app` or `go test ./internal/x`
/// does not cover `cargo test --workspace` or `go test ./...`.
fn runs_whole(command: &str, target: &[String]) -> bool {
    let Some(head) = target.get(..2) else {
        return false;
    };
    // Only ignore options known to preserve scope. For example, a bare Cargo
    // command may use default-members, and a test filter may select just one test.
    command.split([';', '&', '|', '\n']).any(|step| {
        let mut args = words(step);
        if args.len() < 2 || !same_command(&args[..2], head) {
            return false;
        }
        match head[0].as_str() {
            "cargo" => {
                let options = [
                    "--locked",
                    "--frozen",
                    "--offline",
                    "--all-features",
                    "--release",
                    "--quiet",
                    "-q",
                ];
                args.retain(|arg| !options.contains(&arg.as_str()));
            }
            "go" => args.retain(|arg| !matches!(arg.as_str(), "-race" | "-v" | "-count=1")),
            "swift" => {
                if let [flag, mode] = &args[2..]
                    && matches!(flag.as_str(), "-c" | "--configuration")
                    && matches!(mode.as_str(), "debug" | "release")
                {
                    args.truncate(2);
                }
            }
            _ => {}
        }
        same_command(&args, target)
    })
}

/// Whether two commands match, ignoring the directory of the executable.
fn same_command(left: &[String], right: &[String]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .enumerate()
            .all(|(index, (left, right))| {
                if index == 0 {
                    file_name(left) == file_name(right)
                } else {
                    left == right
                }
            })
}

fn script_task(
    manager: &str,
    script: &str,
    kind: &str,
    name: String,
    directory: Option<PathBuf>,
) -> TaskConfig {
    let mut task = TaskConfig {
        name: Some(name),
        command: PathBuf::from(manager),
        args: vec!["run".to_owned(), script.to_owned()],
        working_directory: directory,
        ..TaskConfig::default()
    };
    // Test runners such as Vitest and Jest watch for changes outside CI.
    if matches!(kind, "test" | "check") {
        task.env.insert("CI".to_owned(), "true".to_owned());
    }
    task
}

/// The first script of `names` that is safe to run as a one-shot check.
fn usable_script<'a>(scripts: &Scripts, names: &[&'a str], kind: &str) -> Option<&'a str> {
    names.iter().copied().find(|name| {
        let Some(command) = scripts.get(*name).and_then(Value::as_str) else {
            return false;
        };
        let reached = reached_commands(scripts, &run(name));
        !placeholder(command)
            && !runs_quality_through(scripts, name)
            && !reached.iter().any(|command| unsuitable(command))
            && (kind != "lint" || !adapted_only(scripts, &reached))
    })
}

/// Whether every step of the reached commands runs an adapted tool or another
/// package script, so `eslint . && node scripts/check.mjs` still runs its own check.
fn adapted_only(scripts: &Scripts, reached: &[String]) -> bool {
    let mut adapted = false;
    let covered = reached
        .iter()
        .flat_map(|command| command.split([';', '&', '|', '\n']))
        .map(str::trim)
        .filter(|step| !step.is_empty())
        .all(|step| {
            if ADAPTED
                .iter()
                .any(|tool| crate::tools::command_mentions(step, tool))
            {
                adapted = true;
                return true;
            }
            scripts
                .keys()
                .any(|name| config::command_invokes_script(step, name))
        });
    covered && adapted
}

/// Whether a workspace command reached from `script` runs a member script that
/// is not safe to run, such as `pnpm -r run test` reaching `node --watch tests.js`.
fn unsafe_in_members(scripts: &Scripts, members: &[(String, Scripts)], script: &str) -> bool {
    reached_commands(scripts, &run(script))
        .iter()
        .flat_map(|command| command.split([';', '&', '|', '\n']))
        .filter(|step| selects_other_packages(step))
        .any(|step| {
            // Workspace runners also accept shorthand and comma-separated targets.
            tokens(step)
                .flat_map(|token| token.split(','))
                .any(|target| {
                    members.iter().any(|(_, member)| {
                        member.contains_key(target)
                            && (usable_script(member, &[target], "check").is_none()
                                || leaves_package(member, target))
                    })
                })
        })
}

/// Whether a member script, directly or through the scripts it reaches, may run
/// outside its own package, such as `cd ../.. && npm run check` or
/// `pnpm -w run check`. Its own scripts cannot show what runs there, so
/// skip the script if it could reach the root Quality check.
fn leaves_package(scripts: &Scripts, script: &str) -> bool {
    reached_commands(scripts, &run(script))
        .iter()
        .flat_map(|command| steps(command))
        .any(|step| {
            let words: Vec<&str> = tokens(step).collect();
            let start = words
                .iter()
                .position(|word| !assignment(word))
                .unwrap_or(words.len());
            let changes_directory = match &words[start..] {
                ["cd" | "pushd", rest @ ..] => !matches!(rest, ["."] | ["./"]),
                ["popd", ..] => true,
                _ => false,
            };
            let workspace_root = words[manager_options(&words)].iter().any(|option| {
                matches!(
                    option.split('=').next().unwrap_or_default(),
                    "-w" | "--workspace-root" | "--top-level" | "--cwd"
                )
            });
            changes_directory || workspace_root || selects_other_packages(step)
        })
}

/// Whether running the script starts Quality, which would check the repository again.
fn runs_quality_through(scripts: &Scripts, script: &str) -> bool {
    crate::config::script_invokes_quality(scripts, script)
        || reached_commands(scripts, &run(script))
            .iter()
            .any(|command| runs_quality(command))
}

fn runs_quality(command: &str) -> bool {
    let mut previous = "";
    tokens(command).any(|token| {
        let package_name = matches!(previous, "--package" | "-p");
        previous = token;
        !package_name
            && (token.contains("@santi020k/quality")
                || matches!(
                    file_name(token.trim_end_matches(".cmd").trim_end_matches(".exe")),
                    "quality" | "quality-cli"
                ))
    })
}

fn placeholder(command: &str) -> bool {
    command.contains("no test specified")
        || command
            .split(['&', '|', ';'])
            .map(str::trim)
            .filter(|step| !step.is_empty())
            .all(|step| {
                let first = step.split_whitespace().next().unwrap_or_default();
                matches!(first, "echo" | "true" | ":" | "printf") || step == "exit 0"
            })
}

fn unsuitable(command: &str) -> bool {
    steps(command).any(|step| {
        let words: Vec<&str> = tokens(step).collect();
        // Before the subcommand, `-w` is a package manager option, such as
        // `pnpm -w run unit` (workspace root) or `npm -w app run test`, not a watch flag.
        let options = manager_options(&words);
        words.iter().enumerate().any(|(index, token)| {
            if *token == "-w"
                && options.contains(&index)
                && matches!(file_name(words[options.start - 1]), "pnpm" | "npm")
            {
                return false;
            }
            matches!(
                *token,
                "--fix"
                    | "--write"
                    | "publish"
                    | "deploy"
                    | "--watch"
                    | "--watchAll"
                    | "-w"
                    | "watch"
                    | "dev"
                    | "serve"
                    | "start"
                    | "nodemon"
                    | "chokidar"
            ) || token.starts_with("--watch=")
        })
    })
}

/// The steps of a shell command, split the same way as script detection.
fn steps(command: &str) -> impl Iterator<Item = &str> {
    command.split([';', '&', '|', '(', ')', '\n'])
}

fn assignment(token: &str) -> bool {
    !token.starts_with('-')
        && token
            .split_once('=')
            .is_some_and(|(name, _)| !name.is_empty())
}

/// The position of the package manager in `words`, after any environment assignments.
fn manager_position(words: &[&str]) -> Option<usize> {
    let start = words.iter().position(|word| !assignment(word))?;
    matches!(file_name(words[start]), "pnpm" | "npm" | "yarn" | "bun").then_some(start)
}

/// The indexes of the options a package manager receives before its subcommand.
fn manager_options(words: &[&str]) -> std::ops::Range<usize> {
    let Some(start) = manager_position(words) else {
        return 0..0;
    };
    let end = words[start + 1..]
        .iter()
        .position(|word| !word.starts_with('-'))
        .map_or(words.len(), |offset| start + 1 + offset);
    start + 1..end
}

/// Whether a step runs scripts somewhere other than the root package, such as
/// `pnpm --filter app run test`, `npm -w app run test`, or `yarn workspace app test`.
fn selects_other_packages(step: &str) -> bool {
    if fans_out(step) {
        return true;
    }
    let words: Vec<&str> = tokens(step).collect();
    let Some(start) = manager_position(&words) else {
        return false;
    };
    let manager = file_name(words[start]);
    // npm reads its options anywhere before `--`; the others only before the subcommand.
    let options: &[&str] = if manager == "npm" {
        let rest = &words[start + 1..];
        &rest[..rest
            .iter()
            .position(|word| *word == "--")
            .unwrap_or(rest.len())]
    } else {
        &words[manager_options(&words)]
    };
    options.iter().any(|option| {
        let flag = option.split('=').next().unwrap_or_default();
        match manager {
            "npm" => matches!(flag, "-w" | "--workspace" | "--prefix" | "-C"),
            "pnpm" => matches!(flag, "-F" | "-C" | "--dir" | "--filter-prod"),
            "yarn" | "bun" => flag == "--cwd",
            _ => false,
        }
    }) || (manager == "yarn" && words.get(start + 1) == Some(&"workspace"))
}

/// Whether a step of `command` may be skipped or have its failure ignored, such as
/// `node verify.cjs || npm test`, `npm test | tee log`, `npm test; true`, a
/// background `&`, `!`, or `if`/`case`/loops. Without a shell parser, coverage
/// rejects the whole command; safety checks still follow all of its steps.
fn has_conditional_execution(command: &str) -> bool {
    let sequenced = command.replace("&&", "");
    steps(command).any(|step| tokens(step).next() == Some("exec"))
        || sequenced.contains(['|', ';', '\n', '&', '!', '`'])
        || tokens(command).any(|token| {
            matches!(
                token,
                "exit"
                    | "return"
                    | "if"
                    | "then"
                    | "else"
                    | "elif"
                    | "fi"
                    | "case"
                    | "esac"
                    | "while"
                    | "until"
                    | "for"
                    | "do"
                    | "done"
            )
        })
}

/// The steps of `command` that run in the root package, stopping at a `cd` that
/// leaves it. Ambiguous commands have no steps that certainly run.
fn root_steps(command: &str) -> Vec<&str> {
    let mut root = Vec::new();
    // Splitting at a quoted separator could turn printed text into a command.
    if command.contains(['\'', '"', '\\']) || has_conditional_execution(command) {
        return root;
    }
    for step in steps(command) {
        let words: Vec<&str> = tokens(step).collect();
        if let ["cd", rest @ ..] = words.as_slice()
            && !matches!(rest, [] | ["."] | ["./"])
        {
            break;
        }
        if !selects_other_packages(step) {
            root.push(step);
        }
    }
    root
}

/// The root steps that run each script they invoke whole, so
/// `npm run test -- --test-name-pattern=smoke` does not cover `npm run test`.
fn whole_root_steps(command: &str) -> Vec<&str> {
    root_steps(command)
        .into_iter()
        .filter(|step| !forwards_arguments(step))
        .collect()
}

/// The whole root steps that are simple commands, the only ones whose words coverage
/// can read without a shell parser.
fn covering_steps(command: &str) -> Vec<&str> {
    whole_root_steps(command)
        .into_iter()
        .filter(|step| simple_step(step))
        .collect()
}

/// Whether the shell passes every word of `step` on literally: no quotes, escapes,
/// expansions, redirection or globs, so `echo 'npm run test'` or `node -e "…"`
/// cannot look like a command.
fn simple_step(step: &str) -> bool {
    step.split_ascii_whitespace().all(simple_word)
}

fn simple_word(word: &str) -> bool {
    !word.is_empty()
        && word
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-._/:=@+,%".contains(character))
}

/// Whether the simple `step` runs `script` with the package manager in command
/// position, such as `CI=1 npm test` or `pnpm run test`, but not `echo npm run test`.
fn runs_script_directly(step: &str, script: &str) -> bool {
    if !simple_step(step) {
        return false;
    }
    let words: Vec<&str> = step.split_ascii_whitespace().collect();
    let Some(start) = manager_position(&words) else {
        return false;
    };
    let manager = file_name(words[start]);
    let mut index = manager_options(&words).end;
    if matches!(words.get(index), Some(&("run" | "run-script"))) {
        index += 1;
        while words.get(index).is_some_and(|word| word.starts_with('-')) {
            index += 1;
        }
        return words.get(index) == Some(&script);
    }
    words.get(index) == Some(&script)
        && if manager == "npm" {
            matches!(script, "test" | "start" | "restart" | "stop")
        } else {
            !crate::task_import::manager_builtin(manager, script)
        }
}

/// Whether a step passes arguments to the script it runs, which may narrow it,
/// such as `npm test -- -t smoke`, `npm run test smoke`, or `pnpm test --grep smoke`.
fn forwards_arguments(step: &str) -> bool {
    let words: Vec<&str> = tokens(step).collect();
    if words
        .iter()
        .position(|word| *word == "--")
        .is_some_and(|separator| separator + 1 < words.len())
    {
        return true;
    }
    let Some(start) = manager_position(&words) else {
        return false;
    };
    let mut script = manager_options(&words).end;
    if matches!(words.get(script), Some(&("run" | "run-script"))) {
        script += 1;
        while words.get(script).is_some_and(|word| word.starts_with('-')) {
            script += 1;
        }
    }
    let rest = words.get(script + 1..).unwrap_or_default();
    // npm reads options after the script name itself; only positionals reach the script.
    if file_name(words[start]) == "npm" {
        rest.iter().any(|word| !word.starts_with('-'))
    } else {
        !rest.is_empty()
    }
}

/// Follow nested scripts and, when `lifecycle` is set, their implicit pre and
/// post hooks. Coverage only counts steps in this package that certainly run:
/// package managers or their settings may skip implicit hooks (Yarn 4 never
/// runs `preverify`), so coverage leaves them out. Safety checks must still
/// inspect every step that may run, including invocations that `invokes` finds
/// anywhere in a step.
fn reached_scripts(
    scripts: &Scripts,
    command: &str,
    select: fn(&str) -> Vec<&str>,
    invokes: fn(&str, &str) -> bool,
    lifecycle: bool,
) -> BTreeSet<String> {
    let mut reached = BTreeSet::new();
    let mut pending = vec![command.to_owned()];
    while let Some(command) = pending.pop() {
        let steps = select(&command);
        for name in scripts
            .keys()
            .filter(|name| steps.iter().any(|step| invokes(step, name)))
        {
            let names = if lifecycle {
                vec![format!("pre{name}"), name.clone(), format!("post{name}")]
            } else {
                vec![name.clone()]
            };
            for name in names {
                if let Some(next) = scripts.get(&name).and_then(Value::as_str)
                    && reached.insert(name)
                {
                    pending.push(next.to_owned());
                }
            }
        }
    }
    reached
}

/// Whether the command runs a script in every workspace package.
fn fans_out(command: &str) -> bool {
    tokens(command).any(|token| {
        matches!(
            token,
            "turbo"
                | "nx"
                | "lerna"
                | "-r"
                | "--recursive"
                | "--filter"
                | "--workspaces"
                | "-ws"
                | "foreach"
        ) || token.starts_with("--filter=")
    })
}

fn reached_commands(scripts: &Scripts, command: &str) -> Vec<String> {
    reached_scripts(
        scripts,
        command,
        |line| vec![line],
        config::command_invokes_script,
        true,
    )
    .iter()
    .filter_map(|name| scripts.get(name)?.as_str().map(str::to_owned))
    .collect()
}

fn tokens(command: &str) -> impl Iterator<Item = &str> {
    command
        .split(|character: char| {
            character.is_ascii_whitespace()
                || matches!(character, ';' | '&' | '|' | '(' | ')' | '"' | '\'')
        })
        .filter(|token| !token.is_empty())
}

fn words(command: &str) -> Vec<String> {
    tokens(command).map(str::to_owned).collect()
}

fn file_name(word: &str) -> &str {
    word.rsplit(['/', '\\']).next().unwrap_or(word)
}

fn command_line(task: &TaskConfig) -> String {
    std::iter::once(task.command.to_string_lossy().into_owned())
        .chain(task.args.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ")
}

fn run(script: &str) -> String {
    format!("run {script}")
}

fn slug(directory: &str) -> String {
    directory
        .chars()
        .map(|character| match character.to_ascii_lowercase() {
            lower @ ('a'..='z' | '0'..='9' | '_') => lower,
            _ => '-',
        })
        .collect::<String>()
        .trim_matches('-')
        .to_owned()
}

fn read_manifest(path: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

fn scripts_of(manifest: &Value) -> Scripts {
    manifest
        .get("scripts")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

// Match only files already discovered inside the checkout, using the same
// workspace globs and exclusions as release planning.
fn workspace_members(project: &Project) -> Vec<(String, Scripts)> {
    let Ok(patterns) = crate::release::workspace::member_patterns(&project.root) else {
        return Vec::new();
    };
    project
        .paths_named("package.json")
        .filter_map(|path| {
            let directory = path.parent()?.to_str()?.replace('\\', "/");
            if directory.is_empty() {
                return None;
            }
            let name = format!("{directory}/package.json");
            let mut included = false;
            for (include, pattern) in &patterns {
                if pattern.is_match(&name) {
                    if !include {
                        return None;
                    }
                    included = true;
                }
            }
            if !included {
                return None;
            }
            let manifest = read_manifest(&project.root.join(path))?;
            Some((directory, scripts_of(&manifest)))
        })
        .collect()
}

pub(crate) fn affected(id: &str, path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return true;
    };
    match id {
        "auto-cargo-audit" => {
            matches!(name, "Cargo.lock" | "Cargo.toml")
                || path.ends_with(".cargo/config.toml")
                || path.ends_with(".cargo/config")
        }
        "auto-audit" => {
            matches!(
                name,
                "package.json"
                    | "pnpm-lock.yaml"
                    | "pnpm-workspace.yaml"
                    | "package-lock.json"
                    | "npm-shrinkwrap.json"
                    | "yarn.lock"
                    | "bun.lock"
                    | "bun.lockb"
                    | ".npmrc"
                    | ".yarnrc.yml"
            ) || name.ends_with(".patch")
        }
        "auto-browser" => {
            let extension = path.extension().and_then(|ext| ext.to_str());
            let source = (path.starts_with("src")
                || path.starts_with("apps") && path.iter().any(|part| part == "src"))
                && matches!(extension, Some("js" | "ts" | "mjs" | "mts" | "json" | "md"));
            let directory = path.parent().unwrap_or(Path::new(""));
            let ui_directory = directory.iter().any(|part| {
                matches!(
                    part.to_str(),
                    Some(
                        "public"
                            | "assets"
                            | "components"
                            | "pages"
                            | "layouts"
                            | "styles"
                            | "e2e"
                            | "cypress"
                    )
                )
            });
            ui_directory
                || source
                || (path.starts_with("tests")
                    || path.starts_with("apps") && path.iter().any(|part| part == "tests"))
                    && matches!(extension, Some("ts" | "js" | "mjs"))
                || matches!(
                    extension,
                    Some(
                        "astro"
                            | "vue"
                            | "svelte"
                            | "jsx"
                            | "tsx"
                            | "css"
                            | "scss"
                            | "sass"
                            | "less"
                            | "html"
                            | "mdx"
                    )
                )
                || [
                    "playwright.config.",
                    "cypress.config.",
                    "astro.config.",
                    "next.config.",
                    "vite.config.",
                    "tailwind.config.",
                ]
                .iter()
                .any(|prefix| name.starts_with(prefix))
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository(files: &[(&str, &str)]) -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        for (path, contents) in files {
            let path = directory.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
        directory
    }

    fn discovered(files: &[(&str, &str)]) -> (Vec<String>, Config) {
        let directory = repository(files);
        let mut config = Config::default();
        let added = discover(&Project::discover(directory.path()).unwrap(), &mut config);
        (added, config)
    }

    #[test]
    fn finds_package_scripts_with_the_package_manager() {
        let (added, config) = discovered(&[
            (
                "package.json",
                r#"{"scripts": {"test": "vitest", "build": "tsc -p .", "typecheck": "tsc --noEmit"}}"#,
            ),
            ("pnpm-lock.yaml", ""),
        ]);
        assert_eq!(added, ["auto-typecheck", "auto-test", "auto-build"]);
        let test = &config.tasks["auto-test"];
        assert_eq!(test.command, PathBuf::from("pnpm"));
        assert_eq!(test.args, ["run", "test"]);
        assert_eq!(test.env.get("CI").map(String::as_str), Some("true"));
        assert!(test.inputs.is_empty() && test.extensions.is_empty());
    }

    fn typescript_with(tasks: &[(&str, TaskConfig)]) -> (Vec<String>, Config) {
        let directory = repository(&[
            (
                "package.json",
                r#"{"devDependencies": {"typescript": "6.0.0"}, "scripts": {"verify": "tsc --noEmit && vitest"}}"#,
            ),
            ("tsconfig.json", "{}"),
            ("pnpm-lock.yaml", ""),
        ]);
        let mut config = Config::default();
        for (id, task) in tasks {
            config.tasks.insert((*id).to_owned(), task.clone());
        }
        let added = discover(&Project::discover(directory.path()).unwrap(), &mut config);
        (added, config)
    }

    fn command(command: &str, args: &[&str]) -> TaskConfig {
        task(command, args, None)
    }

    #[test]
    fn infers_typescript_unless_an_active_root_task_covers_it() {
        let disabled = TaskConfig {
            enabled: false,
            ..command("tsc", &["--noEmit"])
        };
        let elsewhere = TaskConfig {
            working_directory: Some(PathBuf::from("packages/app")),
            ..command("pnpm", &["exec", "tsc", "--noEmit"])
        };
        let old_typecheck = TaskConfig {
            enabled: false,
            ..command("pnpm", &["exec", "tsc", "--noEmit"])
        };
        for tasks in [
            vec![("old-types", disabled)],
            vec![("app-types", elsewhere)],
            vec![("tsconfig", command("node", &["scripts/check-tsconfig.js"]))],
            vec![("typecheck", old_typecheck)],
            vec![("typecheck", command("node", &["other.js"]))],
        ] {
            let (added, config) = typescript_with(&tasks);
            assert!(added.contains(&"auto-typecheck".to_owned()), "{tasks:?}");
            assert_eq!(
                config.tasks["auto-typecheck"].args,
                ["exec", "tsc", "--noEmit"]
            );
        }
        for tasks in [
            vec![("types", command("tsc", &["--noEmit"]))],
            vec![("types", command("pnpm", &["exec", "tsc", "--noEmit"]))],
            vec![("types", command("node_modules/.bin/tsc", &["--noEmit"]))],
            vec![("types", command("npx", &["tsc", "--noEmit"]))],
            vec![(
                "types",
                command("npm", &["exec", "--no", "--", "tsc", "--noEmit"]),
            )],
            vec![("verify", command("pnpm", &["run", "verify"]))],
            vec![("typecheck", command("vue-tsc", &["--noEmit"]))],
        ] {
            let (added, _) = typescript_with(&tasks);
            assert!(!added.contains(&"auto-typecheck".to_owned()), "{tasks:?}");
        }
        let override_task = TaskConfig {
            enabled: false,
            ..command(
                "pnpm",
                &["exec", "tsc", "--noEmit", "-p", "tsconfig.app.json"],
            )
        };
        let (added, config) = typescript_with(&[("auto-typecheck", override_task.clone())]);
        assert!(!added.contains(&"auto-typecheck".to_owned()));
        assert!(!config.tasks["auto-typecheck"].enabled);
        assert_eq!(config.tasks["auto-typecheck"].args, override_task.args);
    }

    #[test]
    fn skips_placeholders_watchers_quality_and_adapted_linters() {
        let (added, _) = discovered(&[(
            "package.json",
            r#"{"scripts": {
                "test": "echo \"Error: no test specified\" && exit 1",
                "build": "vite build --watch",
                "typecheck": "run-s check:*",
                "check:all": "pnpm verify",
                "verify": "cargo run -q -p quality -- check",
                "lint": "eslint ."
            }}"#,
        )]);
        assert!(added.is_empty(), "{added:?}");
    }

    #[test]
    fn respects_configured_ids_and_existing_commands() {
        let directory = repository(&[
            (
                "package.json",
                r#"{"scripts": {"verify": "npm test && npm run build", "test": "jest", "build": "tsc"}}"#,
            ),
            ("Cargo.toml", "[package]\nname = \"demo\"\n"),
        ]);
        let mut config = Config::default();
        config.tasks.insert(
            "repository-check".to_owned(),
            TaskConfig {
                command: PathBuf::from("npm"),
                args: vec!["run".to_owned(), "verify".to_owned()],
                ..TaskConfig::default()
            },
        );
        config.tasks.insert(
            "auto-cargo-build".to_owned(),
            TaskConfig {
                command: PathBuf::from("cargo"),
                enabled: false,
                ..TaskConfig::default()
            },
        );
        let added = discover(&Project::discover(directory.path()).unwrap(), &mut config);
        assert_eq!(added, ["auto-cargo-test"]);
        assert!(!config.tasks["auto-cargo-build"].enabled);
    }

    #[test]
    fn a_script_that_runs_cargo_test_covers_the_rust_task() {
        let (added, _) = discovered(&[
            (
                "package.json",
                r#"{"scripts": {"test": "cargo test --workspace"}}"#,
            ),
            ("Cargo.toml", "[workspace]\n"),
        ]);
        assert_eq!(added, ["auto-test", "auto-cargo-build"]);
    }

    #[test]
    fn workspace_members_run_in_their_directory_when_the_root_has_no_script() {
        let (added, config) = discovered(&[
            (
                "package.json",
                r#"{"workspaces": ["packages/*", "!packages/skip"]}"#,
            ),
            (
                "packages/app/package.json",
                r#"{"scripts": {"test": "node --test"}}"#,
            ),
            (
                "packages/skip/package.json",
                r#"{"scripts": {"test": "node --test"}}"#,
            ),
            (
                "packages/tool/package.json",
                r#"{"scripts": {"test": "quality check"}}"#,
            ),
        ]);
        assert_eq!(added, ["auto-test-packages-app"]);
        let task = &config.tasks["auto-test-packages-app"];
        assert_eq!(
            task.working_directory.as_deref(),
            Some(Path::new("packages/app"))
        );
        assert_eq!(task.command, PathBuf::from("npm"));
    }

    #[test]
    fn member_scripts_that_leave_their_package_are_skipped() {
        let (added, _) = discovered(&[
            (
                "package.json",
                r#"{"workspaces": ["apps/*"], "scripts": {"check": "quality check"}}"#,
            ),
            (
                "apps/up/package.json",
                r#"{"scripts": {"test": "cd ../.. && npm run check"}}"#,
            ),
            (
                "apps/nested/package.json",
                r#"{"scripts": {"test": "npm run unit", "unit": "cd .. && cd .. && npm run check"}}"#,
            ),
            (
                "apps/prefix/package.json",
                r#"{"scripts": {"test": "npm --prefix ../.. run check"}}"#,
            ),
            (
                "apps/root/package.json",
                r#"{"scripts": {"test": "pnpm -w run check"}}"#,
            ),
            (
                "apps/here/package.json",
                r#"{"scripts": {"test": "cd . && node --test"}}"#,
            ),
        ]);
        assert_eq!(added, ["auto-test-apps-here"]);
    }

    #[test]
    fn a_skipped_member_keeps_its_id_from_a_member_with_the_same_slug() {
        let files = [
            ("package.json", r#"{"workspaces": ["apps/*"]}"#),
            (
                "apps/web-app/package.json",
                r#"{"scripts": {"test": "node --test"}}"#,
            ),
            (
                "apps/web.app/package.json",
                r#"{"scripts": {"test": "node --test"}}"#,
            ),
        ];
        let (added, _) = discovered(&files);
        assert_eq!(
            added,
            ["auto-test-apps-web-app", "auto-test-apps-web-app-2"]
        );

        let mut disabled = task("npm", &["run", "test"], Some("apps/web-app"));
        disabled.enabled = false;
        let (added, config) = discovered_with(&files, vec![("auto-test-apps-web-app", disabled)]);
        assert_eq!(added, ["auto-test-apps-web-app-2"]);
        assert_eq!(
            config.tasks["auto-test-apps-web-app-2"]
                .working_directory
                .as_deref(),
            Some(Path::new("apps/web.app"))
        );

        let covering = task("npm", &["run", "test"], Some("apps/web-app"));
        let (added, config) = discovered_with(&files, vec![("web-test", covering)]);
        assert_eq!(added, ["auto-test-apps-web-app-2"]);
        assert_eq!(
            config.tasks["auto-test-apps-web-app-2"]
                .working_directory
                .as_deref(),
            Some(Path::new("apps/web.app"))
        );
    }

    #[test]
    fn a_workspace_command_reaching_quality_in_a_member_is_skipped() {
        let (added, _) = discovered(&[
            ("package.json", r#"{"scripts": {"test": "pnpm -r test"}}"#),
            ("pnpm-workspace.yaml", "packages:\n  - apps/*\n"),
            ("pnpm-lock.yaml", ""),
            (
                "apps/site/package.json",
                r#"{"scripts": {"test": "pnpm quality", "quality": "quality check"}}"#,
            ),
        ]);
        assert!(added.is_empty(), "{added:?}");
    }

    #[test]
    fn workspace_guard_follows_the_scripts_each_command_targets() {
        let (added, _) = discovered(&[
            (
                "package.json",
                r#"{"scripts": {"verify": "pnpm -r run test", "test:e2e": "pnpm --filter site run e2e"}}"#,
            ),
            ("pnpm-workspace.yaml", "packages:\n  - apps/*\n"),
            ("pnpm-lock.yaml", ""),
            (
                "apps/site/package.json",
                r#"{"scripts": {"test": "pnpm run unit", "unit": "node --watch tests.js", "e2e": "astro dev"}}"#,
            ),
        ]);
        assert!(added.is_empty(), "{added:?}");
    }

    #[test]
    fn a_lint_script_with_its_own_checks_is_kept() {
        let (added, _) = discovered(&[(
            "package.json",
            r#"{"scripts": {"lint": "eslint . && node scripts/check-contracts.mjs"}}"#,
        )]);
        assert_eq!(added, ["auto-lint"]);

        let (added, _) = discovered(&[(
            "package.json",
            r#"{"scripts": {"lint": "run-s lint:*", "lint:js": "eslint .", "lint:css": "prettier --check ."}}"#,
        )]);
        assert!(added.is_empty(), "{added:?}");
    }

    #[test]
    fn honors_nested_workspace_globs_and_rejects_writing_scripts() {
        let (added, _) = discovered(&[
            (
                "package.json",
                r#"{"workspaces":["apps/**"],"scripts":{"test":"exit 1","build":"npm publish","lint":"lint-custom --fix"}}"#,
            ),
            (
                "apps/mobile/client/package.json",
                r#"{"scripts":{"build":"node bundle.js"}}"#,
            ),
            ("pytest.ini", "[pytest]"),
        ]);
        assert_eq!(
            added,
            ["auto-test", "auto-build-apps-mobile-client", "auto-pytest"]
        );
    }

    #[test]
    fn browser_tests_depend_on_the_task_that_runs_the_build() {
        let (added, config) = discovered(&[(
            "package.json",
            r#"{"scripts": {"verify": "npm test && npm run build", "test": "jest", "build": "tsc", "test:browser": "playwright test"}}"#,
        )]);
        assert_eq!(added, ["auto-check", "auto-browser"]);
        assert_eq!(config.tasks["auto-browser"].depends_on, ["auto-check"]);

        let (added, config) = discovered(&[
            (
                "package.json",
                r#"{"workspaces": ["apps/*"], "scripts": {"test:e2e": "playwright test"}}"#,
            ),
            (
                "apps/site/package.json",
                r#"{"scripts": {"build": "astro build"}}"#,
            ),
        ]);
        assert_eq!(added, ["auto-build-apps-site", "auto-browser"]);
        assert_eq!(
            config.tasks["auto-browser"].depends_on,
            ["auto-build-apps-site"]
        );
    }

    fn task(command: &str, args: &[&str], directory: Option<&str>) -> TaskConfig {
        TaskConfig {
            command: PathBuf::from(command),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            working_directory: directory.map(PathBuf::from),
            ..TaskConfig::default()
        }
    }

    fn discovered_with(
        files: &[(&str, &str)],
        tasks: Vec<(&str, TaskConfig)>,
    ) -> (Vec<String>, Config) {
        let directory = repository(files);
        let mut config = Config::default();
        for (id, task) in tasks {
            config.tasks.insert(id.to_owned(), task);
        }
        let added = discover(&Project::discover(directory.path()).unwrap(), &mut config);
        (added, config)
    }

    #[test]
    fn browser_tests_depend_on_the_configured_task_that_runs_a_member_build() {
        let files = [
            (
                "package.json",
                r#"{"workspaces": ["apps/*"], "scripts": {"test:e2e": "playwright test"}}"#,
            ),
            (
                "apps/site/package.json",
                r#"{"scripts": {"build": "astro build"}}"#,
            ),
        ];
        let site_build = || task("npm", &["run", "build"], Some("apps/site"));
        let (added, config) = discovered_with(
            &files,
            vec![
                ("site-build", site_build()),
                // Not a build that discovery found, so it is not a dependency.
                ("auto-build-legacy", task("node", &["legacy.js"], None)),
            ],
        );
        assert_eq!(added, ["auto-browser"]);
        assert_eq!(config.tasks["auto-browser"].depends_on, ["site-build"]);

        // A disabled override never counts, but another enabled task still does.
        let mut disabled = site_build();
        disabled.enabled = false;
        let (added, config) = discovered_with(
            &files,
            vec![
                ("auto-build-apps-site", disabled.clone()),
                ("site-build", site_build()),
            ],
        );
        assert_eq!(added, ["auto-browser"]);
        assert_eq!(config.tasks["auto-browser"].depends_on, ["site-build"]);

        let (added, config) = discovered_with(
            &files,
            vec![
                ("auto-build-apps-site", disabled.clone()),
                ("site-build", disabled),
            ],
        );
        assert_eq!(added, ["auto-browser"]);
        assert!(config.tasks["auto-browser"].depends_on.is_empty());

        // A task in another directory does not run this member's build.
        let (added, config) = discovered_with(
            &files,
            vec![(
                "other-build",
                task("npm", &["run", "build"], Some("apps/other")),
            )],
        );
        assert_eq!(added, ["auto-build-apps-site", "auto-browser"]);
        assert_eq!(
            config.tasks["auto-browser"].depends_on,
            ["auto-build-apps-site"]
        );
    }

    #[test]
    fn workspace_root_flags_are_not_watch_flags() {
        let (added, _) = discovered(&[
            (
                "package.json",
                r#"{"scripts": {"test": "pnpm -w run unit", "unit": "vitest run"}}"#,
            ),
            ("pnpm-lock.yaml", ""),
        ]);
        assert_eq!(added, ["auto-test"]);

        let (added, _) = discovered(&[(
            "package.json",
            r#"{"scripts": {"test": "pnpm -w run unit", "unit": "vitest -w"}}"#,
        )]);
        assert!(added.is_empty(), "{added:?}");

        for command in [
            "CI=1 pnpm -w run unit",
            "npm -w app run test",
            "yarn -W run unit",
        ] {
            assert!(!unsuitable(command), "{command}");
        }
        for command in [
            "vitest -w",
            "jest --watch",
            "pnpm run unit -w",
            "pnpm -w exec vitest -w",
            "pnpm -w run dev",
            "tsc -w && pnpm -w run unit",
        ] {
            assert!(unsuitable(command), "{command}");
        }
    }

    #[test]
    fn commands_that_select_other_packages_do_not_run_root_scripts() {
        let scripts = scripts_of(&serde_json::json!({"scripts": {
            "test": "vitest run",
            "verify": "pnpm --filter frontend run test",
            "nested": "pnpm run verify",
            "root": "pnpm -w run test",
            "moved": "cd apps/site && pnpm run test",
            "here": "cd . && pnpm run test",
        }}));
        let test = task("pnpm", &["run", "test"], None);
        for args in [
            &["--filter", "frontend", "run", "test"][..],
            &["--filter=frontend", "run", "test"],
            &["-F", "frontend", "run", "test"],
            &["-r", "run", "test"],
            &["-C", "apps/site", "run", "test"],
            &["--dir=apps/site", "run", "test"],
            &["run", "verify"],
            &["run", "nested"],
            &["run", "moved"],
        ] {
            assert!(
                !covers(&scripts, &task("pnpm", args, None), &test),
                "{args:?}"
            );
        }
        for (command, args) in [
            ("npm", &["-w", "frontend", "run", "test"][..]),
            ("npm", &["run", "test", "--workspace=frontend"][..]),
            ("npm", &["--prefix", "apps/site", "run", "test"][..]),
            ("yarn", &["workspace", "frontend", "run", "test"][..]),
            ("yarn", &["--cwd", "apps/site", "run", "test"][..]),
        ] {
            assert!(
                !covers(&scripts, &task(command, args, None), &test),
                "{args:?}"
            );
        }
        for args in [
            &["run", "root"][..],
            &["-w", "run", "test"],
            &["run", "here"],
        ] {
            assert!(
                covers(&scripts, &task("pnpm", args, None), &test),
                "{args:?}"
            );
        }

        let (added, _) = discovered(&[
            (
                "package.json",
                r#"{"scripts": {"verify": "pnpm --filter frontend run test", "test": "vitest run"}}"#,
            ),
            ("pnpm-workspace.yaml", "packages:\n  - apps/*\n"),
            ("pnpm-lock.yaml", ""),
            (
                "apps/frontend/package.json",
                r#"{"scripts": {"test": "vitest run"}}"#,
            ),
        ]);
        assert_eq!(added, ["auto-check", "auto-test"]);
    }

    #[test]
    fn scoped_native_commands_do_not_cover_whole_repository_tasks() {
        let (added, _) = discovered(&[
            (
                "package.json",
                r#"{"scripts": {"test": "cargo test -p frontend && go test ./internal/foo"}}"#,
            ),
            ("Cargo.toml", "[workspace]\n"),
            ("go.mod", "module demo\n"),
        ]);
        assert_eq!(
            added,
            [
                "auto-test",
                "auto-cargo-test",
                "auto-cargo-build",
                "auto-go-vet",
                "auto-go-test",
                "auto-go-build"
            ]
        );

        let (added, _) = discovered(&[
            (
                "package.json",
                r#"{"scripts": {"test": "cargo test --workspace --all-features && go test -race ./... && swift build && swift test --filter Unit"}}"#,
            ),
            ("Cargo.toml", "[workspace]\n"),
            ("go.mod", "module demo\n"),
            ("Package.swift", ""),
            ("Tests/a.swift", ""),
        ]);
        assert_eq!(
            added,
            [
                "auto-test",
                "auto-cargo-build",
                "auto-go-vet",
                "auto-go-build",
                "auto-swift-test"
            ]
        );
    }

    #[test]
    fn native_coverage_rejects_narrowing_flags_and_prefixes() {
        let cargo = words("cargo test --workspace");
        let go = words("go test ./...");
        let swift = words("swift build");
        assert!(!runs_whole("cargo test", &cargo));
        assert!(!runs_whole("cargo test --workspace --lib", &cargo));
        assert!(!runs_whole("cargo test --workspace -- filter", &cargo));
        assert!(runs_whole("cargo test --workspace --locked", &cargo));
        assert!(!runs_whole("cargo test --package=frontend", &cargo));
        assert!(!runs_whole("cargo test -p=frontend", &cargo));
        assert!(!runs_whole("cargo test --workspace --exclude app", &cargo));
        assert!(!runs_whole("cargo testing", &cargo));
        assert!(runs_whole("go test -count=1 ./...", &go));
        assert!(!runs_whole("go test", &go));
        assert!(!runs_whole("go test ./internal/...", &go));
        assert!(runs_whole("swift build -c release", &swift));
        assert!(!runs_whole("swift build --product App", &swift));
        assert!(!runs_whole("swift build-tool", &swift));
    }

    #[test]
    fn narrowed_pytest_does_not_cover_the_full_run() {
        let python = if cfg!(windows) { "python" } else { "python3" };
        let target = task(python, &["-m", "pytest"], None);
        let scripts = Scripts::default();
        assert!(!covers(
            &scripts,
            &task(python, &["-m", "pytest", "-k", "smoke"], None),
            &target
        ));
        assert!(covers(
            &scripts,
            &task(python, &["-m", "pytest"], None),
            &target
        ));
    }

    #[test]
    fn forwarded_arguments_do_not_cover_the_whole_script() {
        let scripts = scripts_of(&serde_json::json!({"scripts": {
            "test": "node --test",
            "smoke": "npm run test -- --test-name-pattern=smoke",
            "nested": "npm run smoke",
            "whole": "CI=1 npm test --silent && npm run lint",
            "lint": "eslint .",
        }}));
        let target = task("npm", &["run", "test"], None);
        for (command, args) in [
            (
                "npm",
                &["run", "test", "--", "--test-name-pattern=smoke"][..],
            ),
            ("npm", &["test", "--", "-t", "smoke"]),
            ("npm", &["run", "test", "smoke"]),
            ("pnpm", &["test", "--grep", "smoke"]),
            ("pnpm", &["run", "test", "--grep=smoke"]),
            ("yarn", &["test", "smoke"]),
            ("npm", &["run", "smoke"]),
            ("npm", &["run", "nested"]),
        ] {
            assert!(
                !covers(&scripts, &task(command, args, None), &target),
                "{command} {args:?}"
            );
        }
        for (command, args) in [
            ("npm", &["run", "test"][..]),
            ("npm", &["test"]),
            ("npm", &["run", "test", "--"]),
            ("pnpm", &["run", "test"]),
            ("npm", &["run", "whole"]),
        ] {
            assert!(
                covers(&scripts, &task(command, args, None), &target),
                "{command} {args:?}"
            );
        }
        // Safety traversal still follows forwarded invocations.
        let reached = reached_commands(&scripts, &run("nested"));
        assert!(reached.iter().any(|command| command == "node --test"));
    }

    #[test]
    fn implicit_lifecycle_hooks_do_not_cover_but_stay_reachable_for_safety() {
        // Yarn 4 and `ignore-scripts` skip `preverify`, so `verify` may not run the tests.
        let scripts = scripts_of(&serde_json::json!({"scripts": {
            "test": "node --test",
            "preverify": "npm run test",
            "verify": "eslint .",
            "postinstall": "node --test",
            "install": "tsc",
            "explicit": "npm run preverify",
        }}));
        let target = task("npm", &["run", "test"], None);
        assert!(!covers(&scripts, &task("yarn", &["verify"], None), &target));
        assert!(!covers(
            &scripts,
            &task("npm", &["run", "install"], None),
            &task("node", &["--test"], None)
        ));
        // An explicit invocation of the hook script still counts.
        assert!(covers(
            &scripts,
            &task("npm", &["run", "explicit"], None),
            &target
        ));
        let reached = reached_commands(&scripts, &run("verify"));
        assert!(reached.iter().any(|command| command == "node --test"));
    }

    #[test]
    fn conditional_or_masked_steps_do_not_cover_but_stay_reachable_for_safety() {
        let scripts = scripts_of(&serde_json::json!({"scripts": {
            "test": "node --test",
            "build": "tsc",
            "fallback": "node verify.cjs || npm run test",
            "piped": "npm run test | tee test.log",
            "masked": "npm run test; true",
            "early": "exit 0 && npm run test",
            "newline": "npm run test\ntrue",
            "background": "npm run test & wait",
            "negated": "! npm run test",
            "branch": "if [ -n \"$CI\" ]; then npm run test; fi",
            "loop": "for i in 1; do npm run test; done",
            "nested": "npm run fallback",
            "sequence": "npm test && npm run build",
        }}));
        let target = task("npm", &["run", "test"], None);
        for name in [
            "fallback",
            "piped",
            "masked",
            "early",
            "newline",
            "background",
            "negated",
            "branch",
            "loop",
            "nested",
        ] {
            assert!(
                !covers(&scripts, &task("npm", &["run", name], None), &target),
                "{name}"
            );
        }
        let native = task("node", &["--test"], None);
        assert!(!covers(
            &scripts,
            &task("npm", &["run", "piped"], None),
            &native
        ));
        assert!(covers(
            &scripts,
            &task("npm", &["run", "sequence"], None),
            &target
        ));
        assert!(covers(
            &scripts,
            &task("npm", &["run", "sequence"], None),
            &task("npm", &["run", "build"], None)
        ));
        assert!(covers(&scripts, &target, &target));
        // Safety traversal still follows every alternative.
        let reached = reached_commands(&scripts, &run("nested"));
        assert!(reached.iter().any(|command| command == "node --test"));

        let (added, _) = discovered_with(
            &[(
                "package.json",
                r#"{"scripts": {"verify": "node verify.cjs || npm run test", "test": "node --test"}}"#,
            )],
            vec![("repository-check", task("npm", &["run", "verify"], None))],
        );
        assert!(added.iter().any(|id| id == "auto-test"), "{added:?}");
    }

    #[test]
    fn only_unquoted_commands_in_command_position_cover() {
        let scripts = scripts_of(&serde_json::json!({"scripts": {
            "test": "node --test",
            "build": "tsc",
            "echoed": "node verify.cjs && echo 'npm run test'",
            "argument": "node verify.cjs && echo npm run test",
            "printed": "echo 'start && npm run test && end'",
            "inline": "node -e \"require('child_process').execSync('npm run test')\"",
            "quoted": "node verify.cjs && 'npm run test'",
            "native": "node verify.cjs && \"tsc --noEmit\"",
            "direct": "node verify.cjs && CI=1 npm run test",
        }}));
        let target = task("npm", &["run", "test"], None);
        for name in ["echoed", "argument", "inline", "quoted", "printed"] {
            assert!(
                !covers(&scripts, &task("npm", &["run", name], None), &target),
                "{name}"
            );
        }
        assert!(!covers(
            &scripts,
            &task("npm", &["run", "native"], None),
            &task("tsc", &["--noEmit"], None)
        ));
        assert!(covers(
            &scripts,
            &task("npm", &["run", "direct"], None),
            &target
        ));
        // A task's arguments are not shell text.
        for (command, args) in [
            ("sh", &["-c", "npm run test"][..]),
            ("node", &["verify.cjs", "&&", "npm", "run", "test"]),
            ("echo", &["npm", "run", "test"]),
        ] {
            assert!(
                !covers(&scripts, &task(command, args, None), &target),
                "{command} {args:?}"
            );
        }
        assert!(!covers(
            &scripts,
            &task("sh", &["-c", "tsc"], None),
            &task("tsc", &[], None)
        ));
        // Safety traversal still follows invocations anywhere in a step.
        let reached = reached_commands(&scripts, &run("echoed"));
        assert!(reached.iter().any(|command| command == "node --test"));
    }

    #[test]
    fn cargo_package_name_is_not_a_quality_invocation() {
        assert!(!runs_quality("cargo test --package quality"));
        assert!(runs_quality("pnpm exec quality check"));
    }

    #[test]
    fn finds_go_and_swift_packages() {
        let (added, _) = discovered(&[
            ("go.mod", "module demo\n"),
            ("Package.swift", ""),
            ("Tests/a.swift", ""),
        ]);
        assert_eq!(
            added,
            [
                "auto-go-vet",
                "auto-go-test",
                "auto-go-build",
                "auto-swift-build",
                "auto-swift-test"
            ]
        );
    }
}
