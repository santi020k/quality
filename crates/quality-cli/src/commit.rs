//! `quality commit check`: commit message rules that need no Node.js.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;

use crate::cli::{CiOutputFormat, CommitCommand};
use crate::commit_rules::{Comments, Policy, PolicyError, Report, strip_git_comments};
use crate::config::CommitConfig;
use crate::term;

/// Configuration that is plain data, in the order in which Commitlint looks for it.
const DATA_FILES: [&str; 4] = [
    ".commitlintrc",
    ".commitlintrc.json",
    ".commitlintrc.yaml",
    ".commitlintrc.yml",
];
const SCRIPT_FILES: [&str; 12] = [
    ".commitlintrc.js",
    ".commitlintrc.cjs",
    ".commitlintrc.mjs",
    "commitlint.config.js",
    "commitlint.config.cjs",
    "commitlint.config.mjs",
    ".commitlintrc.ts",
    ".commitlintrc.cts",
    ".commitlintrc.mts",
    "commitlint.config.ts",
    "commitlint.config.cts",
    "commitlint.config.mts",
];
const COMMITPROMPT_HELP: &str =
    "use Commitprompt for this repository: https://commitprompt.santi020k.com";

struct Message {
    commit: Option<String>,
    text: String,
}

/// The version of the `quality commit check` report. Version 2 requires `ok`.
const REPORT_SCHEMA_VERSION: u8 = 2;

#[derive(Serialize)]
struct Output {
    schema_version: u8,
    /// Whether the command succeeded; the same value as `passed`, which stays for existing readers.
    ok: bool,
    passed: bool,
    messages: Vec<CheckedMessage>,
}

#[derive(Serialize)]
struct CheckedMessage {
    #[serde(skip_serializing_if = "Option::is_none")]
    commit: Option<String>,
    header: String,
    valid: bool,
    errors: Vec<Finding>,
    warnings: Vec<Finding>,
}

#[derive(Serialize)]
struct Finding {
    rule: String,
    message: String,
}

pub fn run(root: &Path, config: Option<&CommitConfig>, command: CommitCommand) -> Result<bool> {
    let CommitCommand::Check {
        file,
        message,
        since,
        format,
    } = command;
    let policy = load_policy(root, config)?;
    let messages = read_messages(root, file, message, since)?;
    let checked: Vec<_> = messages
        .into_iter()
        .map(|message| check(&policy, message))
        .collect();
    let passed = checked.iter().all(|message| message.valid);
    match format {
        CiOutputFormat::Json => {
            let output = Output {
                schema_version: REPORT_SCHEMA_VERSION,
                ok: passed,
                passed,
                messages: checked,
            };
            println!("{}", serde_json::to_string_pretty(&output)?);
        }
        CiOutputFormat::Pretty => print_pretty(&checked),
    }
    Ok(passed)
}

/// Whether the repository has Commitlint rules that Quality can run by itself.
pub fn reads_commitlint_file(root: &Path) -> bool {
    matches!(find_commitlint(root), Ok(Some((_, configuration))) if Policy::from_commitlint(&configuration).is_ok())
}

fn load_policy(root: &Path, config: Option<&CommitConfig>) -> Result<Policy> {
    let commitlint = find_commitlint(root)?;
    if let Some(config) = config {
        if let Some((name, _)) = commitlint {
            anyhow::bail!("both quality.yml and {name} set commit message rules; keep one of them");
        }
        return Policy::conventional(&config.rules)
            .map_err(|error| describe("quality.yml", &error));
    }
    match commitlint {
        Some((name, configuration)) => {
            Policy::from_commitlint(&configuration).map_err(|error| describe(&name, &error))
        }
        None => Ok(Policy::default()),
    }
}

fn describe(name: &str, error: &PolicyError) -> anyhow::Error {
    match error {
        PolicyError::Invalid(reason) => anyhow::anyhow!("{name}: {reason}"),
        PolicyError::Unsupported(reason) => {
            anyhow::anyhow!("{name}: {reason}, which Quality cannot run; {COMMITPROMPT_HELP}")
        }
    }
}

/// The first configuration that Commitlint would use from the project root.
fn find_commitlint(root: &Path) -> Result<Option<(String, Value)>> {
    for name in ["package.json", "package.yaml"] {
        let Some(mut manifest) = read_data(root, name)? else {
            continue;
        };
        if let Some(configuration) = manifest.get_mut("commitlint") {
            return Ok(Some((name.to_owned(), configuration.take())));
        }
    }
    for name in DATA_FILES {
        if let Some(configuration) = read_data(root, name)? {
            return Ok(Some((name.to_owned(), configuration)));
        }
    }
    if let Some(name) = SCRIPT_FILES.iter().find(|name| root.join(name).exists()) {
        anyhow::bail!(
            "{name} runs JavaScript, which Quality does not; move plain rules to .commitlintrc.json, or {COMMITPROMPT_HELP}"
        );
    }
    Ok(None)
}

fn read_data(root: &Path, name: &str) -> Result<Option<Value>> {
    let path = root.join(name);
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path).with_context(|| format!("could not read {name}"))?;
    // JSON is read as YAML too, because `.commitlintrc` may hold either.
    let value = if name.ends_with(".json") {
        serde_json::from_str(&text).with_context(|| format!("{name} is not valid JSON"))?
    } else {
        yaml_serde::from_str(&text).with_context(|| format!("{name} is not valid YAML"))?
    };
    Ok(Some(value))
}

fn read_messages(
    root: &Path,
    file: Option<PathBuf>,
    message: Option<String>,
    since: Option<String>,
) -> Result<Vec<Message>> {
    if let Some(since) = since {
        return read_commits(root, &since);
    }
    let text = match (message, file) {
        (Some(text), _) => text,
        (None, Some(path)) if path.as_os_str() == "-" => {
            let mut text = String::new();
            io::stdin()
                .read_to_string(&mut text)
                .context("could not read the message from standard input")?;
            text
        }
        (None, Some(path)) => {
            let bytes =
                fs::read(&path).with_context(|| format!("could not read {}", path.display()))?;
            let text = String::from_utf8_lossy(&bytes);
            let prefix = comment_prefix(root)?;
            strip_git_comments(&text, &prefix, comment_cleanup(root, &text, &prefix)?)
        }
        (None, None) => anyhow::bail!("pass a message file, --message, or --since"),
    };
    Ok(vec![Message { commit: None, text }])
}

fn read_commits(root: &Path, since: &str) -> Result<Vec<Message>> {
    let revision =
        crate::git::resolve_revision(crate::git::command(root), since).with_context(|| {
            let shallow = crate::git::output(root, &["rev-parse", "--is-shallow-repository"])
                .is_ok_and(|output| output.stdout.starts_with(b"true"));
            if shallow {
                format!(
                    "could not find the revision `{since}` in this shallow clone; fetch more history, or set `fetch-depth: 0` on actions/checkout"
                )
            } else {
                format!("could not find the revision `{since}` in this repository")
            }
        })?;
    let range = format!("{}..HEAD", revision);
    let log = git(
        root,
        &[
            "log",
            "--no-show-signature",
            "--reverse",
            "-z",
            "--format=%h%x09%B",
            &range,
        ],
    )?;
    Ok(log
        .split('\0')
        .filter_map(|entry| entry.split_once('\t'))
        .map(|(commit, text)| Message {
            commit: Some(commit.to_owned()),
            text: text.to_owned(),
        })
        .collect())
}

fn git(root: &Path, arguments: &[&str]) -> Result<String> {
    let output = crate::git::output(root, arguments)?;
    if !output.status.success() {
        anyhow::bail!(
            "git {} failed: {}",
            arguments[0],
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The prefix of the comment lines that Git adds to a message file.
fn comment_prefix(root: &Path) -> Result<String> {
    let output = crate::git::output(
        root,
        &["config", "--get-regexp", "^core\\.comment(char|string)$"],
    )?;
    let settings = String::from_utf8_lossy(&output.stdout);
    // The two settings are aliases, so the last one wins.
    let prefix = settings
        .lines()
        .next_back()
        .and_then(|line| line.split_once(' '))
        .map(|(_, value)| value)
        .filter(|value| !value.is_empty() && *value != "auto");
    Ok(prefix.unwrap_or("#").to_owned())
}

/// Whether Git will drop the comment lines of the message file that a hook receives.
fn comment_cleanup(root: &Path, message: &str, prefix: &str) -> Result<Comments> {
    let output = crate::git::output(root, &["config", "--get", "commit.cleanup"])?;
    match String::from_utf8_lossy(&output.stdout).trim() {
        "strip" => return Ok(Comments::Drop),
        "scissors" | "verbatim" | "whitespace" => return Ok(Comments::Keep),
        _ => {}
    }
    // Git sets this editor for hooks when none opens, and then keeps comments. A caller
    // can set it as well, and then the message contains Git's own notes.
    let no_editor = std::env::var_os("GIT_EDITOR").is_some_and(|editor| editor == ":");
    if no_editor && !has_git_notes(root, message, prefix) {
        return Ok(Comments::Keep);
    }
    Ok(Comments::Drop)
}

/// Find the notes that Git writes for an editor. They repeat the heading of `git status`,
/// such as "On branch main", in the language that Git uses.
fn has_git_notes(root: &Path, message: &str, prefix: &str) -> bool {
    // Every version of the notes has a bare prefix line, so most messages skip the status.
    if !message.lines().any(|line| line == prefix) {
        return false;
    }
    let status = git(
        root,
        &[
            "--no-optional-locks",
            "-c",
            "status.displayCommentPrefix=false",
            "status",
            "--long",
            "--untracked-files=no",
            "--ignore-submodules=all",
        ],
    );
    let Ok(status) = status else {
        return false;
    };
    let heading = status.lines().next().unwrap_or_default();
    let note = format!("{prefix} {heading}");
    !heading.is_empty() && message.lines().any(|line| line == note)
}

fn check(policy: &Policy, message: Message) -> CheckedMessage {
    let report = policy.check(&message.text);
    let valid = report.valid();
    let Report { errors, warnings } = report;
    let findings = |problems: Vec<crate::commit_rules::Problem>| {
        problems
            .into_iter()
            .map(|problem| Finding {
                rule: problem.rule,
                message: problem.message,
            })
            .collect()
    };
    CheckedMessage {
        commit: message.commit,
        header: message
            .text
            .trim_start()
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned(),
        valid,
        errors: findings(errors),
        warnings: findings(warnings),
    }
}

fn print_pretty(messages: &[CheckedMessage]) {
    let term = term::terminal();
    for message in messages {
        if message.errors.is_empty() && message.warnings.is_empty() {
            continue;
        }
        let commit = message
            .commit
            .as_ref()
            .map_or(String::new(), |commit| format!("{commit} "));
        println!("{commit}{}", message.header);
        for finding in &message.errors {
            println!(
                "  {} {} {}",
                term.style.red(term.symbols.cross),
                finding.message,
                term.style.dim(&format!("({})", finding.rule))
            );
        }
        for finding in &message.warnings {
            println!(
                "  {} {} {}",
                term.style.yellow(term.symbols.warning),
                finding.message,
                term.style.dim(&format!("({})", finding.rule))
            );
        }
    }
    let failed = messages.iter().filter(|message| !message.valid).count();
    match (failed, messages.len()) {
        (0, 0) => println!("No commits to check."),
        (0, 1) => println!("Commit message is valid."),
        (0, count) => println!("{count} commit messages are valid."),
        (1, 1) => println!(
            "\nThe message does not follow the commit rules. Example: feat(cli): add a check"
        ),
        (failed, count) => {
            let verb = if failed == 1 { "does" } else { "do" };
            println!("\n{failed} of {count} commit messages {verb} not follow the commit rules.")
        }
    }
}
