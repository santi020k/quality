//! Turn analyzer output into normalized diagnostics for checks and local CI.
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::config::DiagnosticParser;

mod pawl;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Diagnostic {
    pub tool: String,
    pub path: Option<String>,
    pub line: Option<u64>,
    pub column: Option<u64>,
    pub severity: String,
    pub message: String,
    pub rule: Option<String>,
}

/// Joins captured streams, ending an unterminated standard output line so it
/// cannot merge with the first standard error line, such as a file path. The
/// separator is not captured output and does not count toward the limit.
pub(crate) fn join_streams(stdout: &[u8], stderr: &[u8]) -> String {
    let mut bytes = Vec::with_capacity(stdout.len() + stderr.len() + 1);
    bytes.extend_from_slice(stdout);
    if !stdout.is_empty() && !stderr.is_empty() && !stdout.ends_with(b"\n") {
        bytes.push(b'\n');
    }
    bytes.extend_from_slice(stderr);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Whether a captured stream contains everything the command wrote to it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StreamCapture {
    Complete,
    /// Output beyond this many bytes was discarded.
    Truncated(usize),
    /// Reading failed or had not finished when collection stopped.
    Unfinished,
}

/// One command's captured output. Structured parsers read standard output
/// alone, so warnings on standard error cannot corrupt a machine-readable
/// document; the generic parser and failure messages use both streams.
pub(crate) struct ToolOutput<'a> {
    pub stdout: &'a str,
    pub stdout_capture: StreamCapture,
    pub stderr: &'a str,
    /// Both bounded streams joined by [`join_streams`], without display notices.
    pub combined: &'a str,
}

pub(crate) struct ParsedOutput {
    pub diagnostics: Vec<Diagnostic>,
    /// Every finding in the output is represented by a diagnostic.
    pub fully_parsed: bool,
    /// Standard output resembles the declared structured format or its capture
    /// is incomplete, and the findings could not be read completely. A successful
    /// exit cannot vouch for findings that were never read.
    pub unreadable: bool,
}

const UNREADABLE_OUTPUT_RULE: &str = "tool-output-unreadable";
/// Longest message, in characters, synthesized from unparsed failure output.
const UNPARSED_MESSAGE_LIMIT: usize = 1000;

pub(crate) fn parse_output(
    parser: DiagnosticParser,
    tool: &str,
    root: &Path,
    working_directory: &Path,
    output: &ToolOutput<'_>,
    exit_code: Option<i32>,
) -> ParsedOutput {
    if parser == DiagnosticParser::PawlJson {
        return pawl::parse(tool, root, working_directory, output, exit_code);
    }
    let synthesize_failure = exit_code != Some(0);
    // A finding the parser skipped cannot be vouched for by the ones it read.
    let (structured, skipped_findings) =
        parse_structured(parser, tool, root, working_directory, output.stdout);
    let resembles_structured = resembles_structured_output(parser, output.stdout);
    let parsed_structured = structured.is_some();
    // A bounded prefix can stop before the first JSON token (for example, in
    // leading whitespace). Only a parsed, closed document proves completeness
    // when a declared structured stream was not captured in full.
    let unreadable = resembles_structured && !parsed_structured
        || parser != DiagnosticParser::Generic
            && output.stdout_capture != StreamCapture::Complete
            && !(parsed_structured && self_delimiting(parser, output.stdout));
    if let Some(mut diagnostics) = structured {
        // A failed run without structured findings usually explains itself on
        // standard error, which the generic fallback below reports instead.
        // Annotation streams interleave free-form summaries, so a failed run
        // without annotations may explain itself on either stream.
        let explanation = if parser == DiagnosticParser::GithubAnnotations {
            output.combined
        } else {
            output.stderr
        };
        if !(synthesize_failure && diagnostics.is_empty() && has_meaningful_line(explanation)) {
            // A tool can emit warnings before failing for an unrelated reason.
            // A baseline covering those warnings must not clear the failure.
            let unexplained_failure = synthesize_failure
                && parser == DiagnosticParser::GithubAnnotations
                && !diagnostics.is_empty()
                && !diagnostics
                    .iter()
                    .any(|finding| finding.severity == "error")
                && has_meaningful_line(output.stderr);
            if unexplained_failure {
                diagnostics.push(unparsed_failure(tool, output.stderr));
            }
            if unreadable {
                diagnostics.push(unreadable_output_diagnostic(
                    tool,
                    parser,
                    output.stdout_capture,
                ));
            }
            return ParsedOutput {
                diagnostics,
                fully_parsed: !skipped_findings && !unexplained_failure,
                unreadable,
            };
        }
    }
    if parser == DiagnosticParser::Generic && !synthesize_failure {
        return ParsedOutput {
            diagnostics: Vec::new(),
            fully_parsed: false,
            unreadable: false,
        };
    }

    // Fragments of an unreadable structured document are not diagnostics.
    let text = if unreadable {
        output.stderr
    } else {
        output.combined
    };
    let pattern = diagnostic_pattern();
    let mut diagnostics = Vec::new();
    let meaningful_lines: Vec<_> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    // Rust prints a finding over several lines: `warning: message` or `error[E0308]: message`,
    // then `--> path:line:column`. The pointer takes the heading's severity and message.
    let mut heading: Option<(String, String, Option<String>)> = None;
    // Clippy names its lint in a help link after the pointer: `...index.html#needless_return`.
    let mut last_rust: Option<usize> = None;
    for line in &meaningful_lines {
        if let Some(captures) = clippy_link_pattern().captures(line.trim()) {
            if let Some(diagnostic) = last_rust
                .take()
                .and_then(|index| diagnostics.get_mut(index))
            {
                let diagnostic: &mut Diagnostic = diagnostic;
                if diagnostic.rule.is_none() {
                    diagnostic.rule = Some(format!("clippy::{}", &captures["lint"]));
                }
            }
            continue;
        }
        if let Some(captures) = rust_heading_pattern().captures(line.trim_end()) {
            heading = Some((
                captures["severity"].to_owned(),
                captures["message"].to_owned(),
                captures.name("code").map(|value| value.as_str().to_owned()),
            ));
            continue;
        }
        if let Some(captures) = rust_pointer_pattern().captures(line.trim()) {
            if let Some((severity, message, code)) = heading.take() {
                let position = |name: &str| {
                    captures
                        .name(name)
                        .and_then(|value| value.as_str().parse::<u64>().ok())
                        .filter(|position| *position > 0)
                };
                last_rust = Some(diagnostics.len());
                diagnostics.push(Diagnostic {
                    tool: tool.to_owned(),
                    path: Some(normalize_path(root, working_directory, &captures["path"])),
                    line: position("line"),
                    column: position("column"),
                    severity,
                    message,
                    rule: code,
                });
            }
            continue;
        }
        if let Some(diagnostic) = typescript_diagnostic(tool, root, working_directory, line.trim())
        {
            diagnostics.push(diagnostic);
            continue;
        }
        let Some(captures) = pattern.captures(line.trim()) else {
            continue;
        };
        if captures
            .name("path")
            .is_some_and(|path| ends_with_clock_hour(path.as_str()))
        {
            continue;
        }
        // Positions are one-based; tools print 0 for findings without a location.
        let position = |name: &str| {
            captures
                .name(name)
                .and_then(|value| value.as_str().parse::<u64>().ok())
                .filter(|position| *position > 0)
        };
        let source_line = position("line");
        // `(rule)` as most tools print it, or `[rule]` after a severity, as compilers, pawl
        // and Quality's own editor format print it. Without a severity a bracket is text,
        // such as CSpell's `fix: [hello]`.
        let mut message = captures
            .name("message")
            .map(|value| value.as_str().to_owned())
            .unwrap_or_else(|| (*line).to_owned());
        let mut rule = captures.name("rule").map(|value| value.as_str().to_owned());
        if let Some(tag) = captures.name("tag") {
            if captures.name("severity").is_some() {
                rule = Some(tag.as_str().to_owned());
            } else {
                message = format!("{message} [{}]", tag.as_str());
            }
        }
        // CSpell ends with its suggestion, `fix: (amount)`, which is not a rule.
        if message.ends_with(" fix:")
            && let Some(suggestion) = rule.take()
        {
            message = format!("{message} {suggestion}");
        }
        diagnostics.push(Diagnostic {
            tool: tool.to_owned(),
            path: captures
                .name("path")
                .map(|value| normalize_path(root, working_directory, value.as_str())),
            line: source_line,
            column: source_line.and(position("column")),
            severity: match captures.name("severity").map(|value| value.as_str()) {
                // The report contract has no style level; style findings are informational.
                Some("style") => "info".to_owned(),
                Some(severity) => severity.to_owned(),
                None => "warning".to_owned(),
            },
            message,
            rule,
        });
    }
    let fully_parsed = !unreadable
        && !skipped_findings
        && !diagnostics.is_empty()
        && diagnostics.len() == meaningful_lines.len();
    if unreadable {
        diagnostics.push(unreadable_output_diagnostic(
            tool,
            parser,
            output.stdout_capture,
        ));
    } else if diagnostics.is_empty() && synthesize_failure {
        // Valid structured output without findings leaves standard error as the
        // explanation; annotation streams also carry free-form errors on stdout.
        let explanation = if parsed_structured && parser != DiagnosticParser::GithubAnnotations {
            output.stderr
        } else {
            output.combined
        };
        diagnostics.push(unparsed_failure(tool, explanation));
    }
    ParsedOutput {
        diagnostics,
        fully_parsed,
        unreadable,
    }
}

/// Structured findings, if the output could be read, and whether the parser
/// recognized a finding it could not read.
fn parse_structured(
    parser: DiagnosticParser,
    tool: &str,
    root: &Path,
    working_directory: &Path,
    stdout: &str,
) -> (Option<Vec<Diagnostic>>, bool) {
    let findings = match parser {
        DiagnosticParser::Codespell => parse_codespell(tool, root, working_directory, stdout),
        DiagnosticParser::EslintJson => parse_eslint_json(tool, root, working_directory, stdout),
        DiagnosticParser::SwiftlintJson => {
            parse_swiftlint_json(tool, root, working_directory, stdout)
        }
        DiagnosticParser::KtlintJson => parse_ktlint_json(tool, root, working_directory, stdout),
        DiagnosticParser::SantiOgJson => parse_santi_og_json(tool, root, working_directory, stdout),
        DiagnosticParser::TyposJson => parse_typos_json(tool, root, working_directory, stdout),
        DiagnosticParser::TildeJson => parse_tilde_json(tool, root, working_directory, stdout),
        DiagnosticParser::GithubAnnotations => {
            let (diagnostics, skipped) =
                parse_github_annotations(tool, root, working_directory, stdout);
            return (Some(diagnostics), skipped);
        }
        DiagnosticParser::Generic | DiagnosticParser::PawlJson => None,
    };
    (findings, false)
}

/// Whether standard output contains a line that starts like the parser's JSON
/// format, including JSON preceded by a script banner. Output in any other
/// format, such as a formatter selected by custom arguments, keeps the generic
/// fallback instead of being treated as a damaged document.
fn resembles_structured_output(parser: DiagnosticParser, stdout: &str) -> bool {
    match parser {
        DiagnosticParser::EslintJson
        | DiagnosticParser::SwiftlintJson
        | DiagnosticParser::KtlintJson
        | DiagnosticParser::SantiOgJson
        | DiagnosticParser::TyposJson
        | DiagnosticParser::TildeJson => stdout
            .lines()
            .any(|line| line.trim_start().starts_with(['[', '{'])),
        DiagnosticParser::Codespell
        | DiagnosticParser::GithubAnnotations
        | DiagnosticParser::Generic
        | DiagnosticParser::PawlJson => false,
    }
}

/// Whether a successful structured parse proves standard output ended even
/// though its capture did not: a JSON document closes explicitly, while
/// line-oriented output may have stopped at any line boundary.
fn self_delimiting(parser: DiagnosticParser, stdout: &str) -> bool {
    match parser {
        DiagnosticParser::EslintJson
        | DiagnosticParser::SwiftlintJson
        | DiagnosticParser::SantiOgJson
        // Its closing summary counts the findings before it.
        | DiagnosticParser::TildeJson => true,
        DiagnosticParser::KtlintJson => stdout.trim_start().starts_with('['),
        DiagnosticParser::TyposJson
        | DiagnosticParser::Codespell
        | DiagnosticParser::GithubAnnotations
        | DiagnosticParser::Generic
        | DiagnosticParser::PawlJson => false,
    }
}

fn unparsed_failure(tool: &str, explanation: &str) -> Diagnostic {
    Diagnostic {
        tool: tool.to_owned(),
        path: None,
        line: None,
        column: None,
        severity: "error".to_owned(),
        message: unparsed_failure_message(explanation),
        rule: None,
    }
}

fn has_meaningful_line(text: &str) -> bool {
    text.lines().any(|line| !line.trim().is_empty())
}

pub(crate) fn unparsed_failure_message(output: &str) -> String {
    let line = output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("tool exited unsuccessfully");
    match line.char_indices().nth(UNPARSED_MESSAGE_LIMIT) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    }
}

fn unreadable_output_diagnostic(
    tool: &str,
    parser: DiagnosticParser,
    capture: StreamCapture,
) -> Diagnostic {
    let format = parser_name(parser);
    let message = match capture {
        StreamCapture::Truncated(limit) => format!(
            "{format} output exceeded the {limit}-byte capture limit, so its findings could not be read; set a larger `max_output_bytes` on the task in quality.yml, or rerun with a larger --max-output-bytes"
        ),
        StreamCapture::Unfinished => format!(
            "{format} output capture did not finish, so its findings could not be read; make sure no background process keeps standard output open"
        ),
        StreamCapture::Complete => format!(
            "standard output is not valid {format} output, so its findings could not be read; make sure the command writes only {format} to standard output"
        ),
    };
    Diagnostic {
        tool: tool.to_owned(),
        path: None,
        line: None,
        column: None,
        severity: "error".to_owned(),
        message,
        rule: Some(UNREADABLE_OUTPUT_RULE.to_owned()),
    }
}

/// The `parser` value accepted in `quality.yml`.
fn parser_name(parser: DiagnosticParser) -> &'static str {
    match parser {
        DiagnosticParser::Generic => "generic",
        DiagnosticParser::Codespell => "codespell",
        DiagnosticParser::EslintJson => "eslint-json",
        DiagnosticParser::PawlJson => "pawl-json",
        DiagnosticParser::SwiftlintJson => "swiftlint-json",
        DiagnosticParser::KtlintJson => "ktlint-json",
        DiagnosticParser::SantiOgJson => "santi-og-json",
        DiagnosticParser::TyposJson => "typos-json",
        DiagnosticParser::TildeJson => "tilde-json",
        DiagnosticParser::GithubAnnotations => "github-annotations",
    }
}

/// The first line of a Rust diagnostic: `warning: unneeded `return` statement` or `error[E0308]: ...`.
fn rust_heading_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"^(?P<severity>warning|error)(?:\[(?P<code>[^\]]+)\])?: (?P<message>.+)$")
            .expect("valid Rust heading regular expression")
    })
}

/// Clippy's link to the lint it reports, which names the lint.
fn clippy_link_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"^= help: for further information visit https://rust-lang\.github\.io/rust-clippy/\S*#(?P<lint>[a-z0-9_]+)$")
            .expect("valid Clippy link regular expression")
    })
}

/// Where a Rust diagnostic points: `--> src/lib.rs:3:5`.
fn rust_pointer_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"^-->\s+(?P<path>.+?):(?P<line>\d+):(?P<column>\d+)$")
            .expect("valid Rust pointer regular expression")
    })
}

/// A TypeScript compiler finding: `src/a.ts(3,5): error TS2322: message` as `tsc`
/// prints it without `--pretty`, `src/a.ts:3:5 - error TS2322: message` as it prints
/// it with `--pretty`, or `error TS18003: message` for a finding without a file.
fn typescript_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r"^(?:(?P<path>.+?)(?:\((?P<paren_line>\d+),(?P<paren_column>\d+)\):|:(?P<line>\d+):(?P<column>\d+) -)\s+)?(?P<severity>error|warning|message)\s+(?P<code>TS\d+):\s*(?P<message>.+)$",
        )
        .expect("valid TypeScript diagnostic regular expression")
    })
}

fn typescript_diagnostic(
    tool: &str,
    root: &Path,
    working_directory: &Path,
    line: &str,
) -> Option<Diagnostic> {
    // Every finding names its `TS` code, so other lines skip the regular expression.
    if !line.contains("TS") {
        return None;
    }
    // `--pretty` colors each part of the finding; only the match reads it without color.
    let plain;
    let line = if line.contains('\u{1b}') {
        plain = crate::term::strip_ansi(line);
        plain.trim()
    } else {
        line
    };
    let captures = typescript_pattern().captures(line)?;
    // Positions are one-based; a 0 marks a finding without a location.
    let position = |names: [&str; 2]| {
        names
            .iter()
            .find_map(|name| captures.name(name))
            .and_then(|value| value.as_str().parse::<u64>().ok())
            .filter(|position| *position > 0)
    };
    let source_line = position(["paren_line", "line"]);
    Some(Diagnostic {
        tool: tool.to_owned(),
        path: captures
            .name("path")
            .map(|value| normalize_path(root, working_directory, value.as_str())),
        line: source_line,
        column: source_line.and(position(["paren_column", "column"])),
        severity: match &captures["severity"] {
            // TypeScript's `message` category is informational.
            "message" => "info",
            severity => severity,
        }
        .to_owned(),
        message: captures["message"].trim_end().to_owned(),
        rule: Some(captures["code"].to_owned()),
    })
}

/// Whether `path` is the hour of a time such as `13:42:02` or `2026-12-17 20:16:27`,
/// which the generic pattern would otherwise read as `path:line:column`. Build and
/// test logs print such times, and a file named only with one or two digits is rare.
fn ends_with_clock_hour(path: &str) -> bool {
    let digits = |text: &str| {
        (1..=2).contains(&text.len()) && text.chars().all(|character| character.is_ascii_digit())
    };
    let word = path.rsplit(char::is_whitespace).next().unwrap_or(path);
    // An ISO 8601 date and time: `2026-12-17T20`.
    let hour = word
        .rsplit_once('T')
        .filter(|(date, _)| {
            date.len() == 10
                && date
                    .chars()
                    .all(|character| character.is_ascii_digit() || character == '-')
        })
        .map_or(word, |(_, hour)| hour);
    digits(hour)
}

fn diagnostic_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r"^(?P<path>.*?):(?P<line>\d+)(?::(?P<column>\d+))?(?::\s*|\s+-\s+)(?:(?P<severity>warning|error|info|style):\s*)?(?P<message>.*?)(?:\s+\((?P<rule>[^()]+)\)|\s+\[(?P<tag>[^\[\]]+)\])?$",
        )
        .expect("valid diagnostic regular expression")
    })
}

fn parse_codespell(
    tool: &str,
    root: &Path,
    working_directory: &Path,
    output: &str,
) -> Option<Vec<Diagnostic>> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        Regex::new(r"^(?P<path>.*?):(?P<line>\d+):\s*(?P<typo>\S+)\s+==>\s+(?P<corrections>.+)$")
            .expect("valid Codespell diagnostic regular expression")
    });
    let lines = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    if lines.is_empty() {
        return Some(Vec::new());
    }
    let mut diagnostics = Vec::with_capacity(lines.len());
    for line in lines {
        let captures = pattern.captures(line)?;
        let typo = captures.name("typo")?.as_str();
        let corrections = captures.name("corrections")?.as_str();
        diagnostics.push(Diagnostic {
            tool: tool.to_owned(),
            path: captures
                .name("path")
                .map(|value| normalize_path(root, working_directory, value.as_str())),
            line: captures
                .name("line")
                .and_then(|value| value.as_str().parse().ok()),
            column: None,
            severity: "warning".to_owned(),
            message: format!("Possible misspelling `{typo}`; suggested: {corrections}"),
            rule: Some("spelling".to_owned()),
        });
    }
    Some(diagnostics)
}

fn parse_typos_json(
    tool: &str,
    root: &Path,
    working_directory: &Path,
    output: &str,
) -> Option<Vec<Diagnostic>> {
    let lines = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    let mut diagnostics = Vec::with_capacity(lines.len());
    for line in lines {
        let finding = serde_json::from_str::<serde_json::Value>(line).ok()?;
        match finding.get("type").and_then(serde_json::Value::as_str) {
            Some("typo") => {}
            // Typos reports each skipped binary file; it is not a finding.
            Some("binary_file") => continue,
            _ => return None,
        }
        let path = finding.get("path")?.as_str()?;
        let typo = finding.get("typo")?.as_str()?;
        let corrections = finding
            .get("corrections")
            .and_then(serde_json::Value::as_array)?
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>();
        let suggestion = if corrections.is_empty() {
            "no unambiguous correction".to_owned()
        } else {
            format!("suggested: {}", corrections.join(", "))
        };
        diagnostics.push(Diagnostic {
            tool: tool.to_owned(),
            path: Some(normalize_path(root, working_directory, path)),
            line: finding.get("line_num").and_then(serde_json::Value::as_u64),
            column: finding
                .get("byte_offset")
                .and_then(serde_json::Value::as_u64)
                .map(|offset| offset.saturating_add(1)),
            severity: "warning".to_owned(),
            message: format!("Possible misspelling `{typo}`; {suggestion}"),
            rule: Some("spelling".to_owned()),
        });
    }
    Some(diagnostics)
}

#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum TildeRecord {
    Finding {
        path: String,
        line: u64,
        column: u64,
        rule: String,
        word: String,
        /// Names the rule and the word without the suggestions. Tilde writes it from 0.5.0.
        #[serde(default)]
        message: Option<String>,
        suggestions: Vec<String>,
    },
    Summary {
        version: u32,
        findings: usize,
    },
}

/// The message of a Tilde finding. It is part of the baseline fingerprint, so it leaves out
/// dictionary suggestions, which change with Tilde's dictionaries and installed languages. The
/// replacements of a forbidden word stay: they come from `flag-words` in the project's own
/// `tilde.toml`.
fn tilde_message(
    rule: &str,
    word: &str,
    message: Option<String>,
    suggestions: &[String],
) -> String {
    let message = message.unwrap_or_else(|| match rule {
        "forbidden-word" => format!("Forbidden word `{word}`"),
        _ => format!("Unknown word `{word}`"),
    });
    match rule {
        "unknown-word" => format!("{message}; fix it, or add it to `words` in tilde.toml"),
        "forbidden-word" if !suggestions.is_empty() => {
            let replacements: Vec<String> =
                suggestions.iter().map(|word| format!("`{word}`")).collect();
            format!("{message}; use {} instead", replacements.join(" or "))
        }
        _ => message,
    }
}

/// Reads Tilde's JSON lines. The closing summary must count the findings before it, so a report
/// that was cut short is unreadable instead of clean.
fn parse_tilde_json(
    tool: &str,
    root: &Path,
    working_directory: &Path,
    output: &str,
) -> Option<Vec<Diagnostic>> {
    let mut diagnostics = Vec::new();
    let mut complete = false;
    for line in output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        if complete {
            return None;
        }
        match serde_json::from_str(line).ok()? {
            TildeRecord::Finding {
                path,
                line,
                column,
                rule,
                word,
                message,
                suggestions,
            } => {
                diagnostics.push(Diagnostic {
                    tool: tool.to_owned(),
                    path: Some(normalize_path(root, working_directory, &path)),
                    line: Some(line),
                    column: Some(column),
                    severity: "warning".to_owned(),
                    message: tilde_message(&rule, &word, message, &suggestions),
                    rule: Some(rule),
                });
            }
            TildeRecord::Summary { version, findings } => {
                if version != 1 || findings != diagnostics.len() {
                    return None;
                }
                complete = true;
            }
        }
    }
    complete.then_some(diagnostics)
}

/// Reads GitHub workflow-command annotations (`::error file=…,line=…::message`),
/// which Biome and Oxlint emit with their `github` reporters. Other lines are
/// summaries and progress output, not findings. Also reports whether a finding
/// annotation lacked the `::` that opens its message and so was skipped.
fn parse_github_annotations(
    tool: &str,
    root: &Path,
    working_directory: &Path,
    output: &str,
) -> (Vec<Diagnostic>, bool) {
    let mut diagnostics = Vec::new();
    let mut skipped = false;
    for line in output.lines().map(str::trim) {
        let Some(command) = line.strip_prefix("::") else {
            continue;
        };
        let (header, message) = match command.split_once("::") {
            Some((header, message)) => (header, Some(message)),
            None => (command, None),
        };
        let (level, properties) = header.split_once(' ').unwrap_or((header, ""));
        let severity = match level {
            "error" => "error",
            "warning" => "warning",
            "notice" => "info",
            // Other workflow commands, such as `::group::`, are not findings.
            _ => continue,
        };
        let Some(message) = message else {
            skipped = true;
            continue;
        };
        let mut path = None;
        let mut source_line = None;
        let mut column = None;
        let mut rule = None;
        for property in properties.split(',') {
            let Some((key, value)) = property.split_once('=') else {
                continue;
            };
            let value = unescape_annotation(value);
            match key.trim() {
                "file" if !value.is_empty() => path = Some(value),
                "line" => source_line = value.parse::<u64>().ok().filter(|line| *line > 0),
                "col" => column = value.parse::<u64>().ok().filter(|column| *column > 0),
                "title" if !value.is_empty() => rule = Some(value),
                _ => {}
            }
        }
        // Knip titles its annotations `✂️ Knip / Unused dependencies`.
        let rule = rule.map(|rule| knip_rule(&rule).unwrap_or(rule));
        let message = unescape_annotation(message);
        let message = message
            .split(['\r', '\n'])
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default();
        // Oxlint repeats the location as a `path:line:column: ` message prefix.
        let message = path
            .as_deref()
            .and_then(|path| message.strip_prefix(path))
            .and_then(|rest| rest.strip_prefix(':'))
            .and_then(|rest| rest.split_once(": "))
            .filter(|(location, _)| {
                location.split(':').all(|part| {
                    !part.is_empty() && part.chars().all(|character| character.is_ascii_digit())
                })
            })
            .map_or(message, |(_, rest)| rest);
        let message = match rule.as_deref() {
            Some("format") => "File is not formatted; run `quality format` to apply it".to_owned(),
            _ if message.is_empty() => format!("{tool} finding"),
            _ => message.to_owned(),
        };
        diagnostics.push(Diagnostic {
            tool: tool.to_owned(),
            path: path.map(|path| normalize_path(root, working_directory, &path)),
            line: source_line,
            column: source_line.and(column),
            severity: severity.to_owned(),
            message,
            rule,
        });
    }
    (diagnostics, skipped)
}

/// `knip/unused-dependencies` for Knip's `✂️ Knip / Unused dependencies` title.
fn knip_rule(title: &str) -> Option<String> {
    let rest = title
        .trim_start_matches(|character: char| !character.is_ascii_alphanumeric())
        .strip_prefix("Knip")?
        .trim_start();
    let kind = rest.strip_prefix('/').map(str::trim).unwrap_or_default();
    if kind.is_empty() {
        return Some("knip".to_owned());
    }
    let slug = kind
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("-");
    Some(format!("knip/{slug}"))
}

/// Reverses the percent-encoding GitHub requires for annotation properties and messages.
fn unescape_annotation(value: &str) -> String {
    value
        .replace("%0D", "\r")
        .replace("%0A", "\n")
        .replace("%3A", ":")
        .replace("%2C", ",")
        .replace("%25", "%")
}

fn parse_eslint_json(
    tool: &str,
    root: &Path,
    working_directory: &Path,
    output: &str,
) -> Option<Vec<Diagnostic>> {
    let Ok(files) = serde_json::from_str::<serde_json::Value>(output) else {
        return None;
    };
    let files = files.as_array()?;
    Some(
        files
            .iter()
            .flat_map(|file| {
                let path = file.get("filePath").and_then(|value| value.as_str());
                file.get("messages")
                    .and_then(|value| value.as_array())
                    .into_iter()
                    .flatten()
                    .map(move |message| Diagnostic {
                        tool: tool.to_owned(),
                        path: path.map(|path| normalize_path(root, working_directory, path)),
                        line: message.get("line").and_then(|value| value.as_u64()),
                        column: message.get("column").and_then(|value| value.as_u64()),
                        severity: match message.get("severity").and_then(|value| value.as_u64()) {
                            Some(2) => "error",
                            Some(1) => "warning",
                            _ => "info",
                        }
                        .to_owned(),
                        message: message
                            .get("message")
                            .and_then(|value| value.as_str())
                            .unwrap_or("ESLint finding")
                            .to_owned(),
                        rule: message
                            .get("ruleId")
                            .and_then(|value| value.as_str())
                            .map(str::to_owned),
                    })
            })
            .collect(),
    )
}

fn parse_swiftlint_json(
    tool: &str,
    root: &Path,
    working_directory: &Path,
    output: &str,
) -> Option<Vec<Diagnostic>> {
    let Ok(findings) = serde_json::from_str::<serde_json::Value>(output) else {
        return None;
    };
    let findings = findings.as_array()?;
    Some(
        findings
            .iter()
            .map(|finding| Diagnostic {
                tool: tool.to_owned(),
                path: finding
                    .get("file")
                    .and_then(|value| value.as_str())
                    .map(|path| normalize_path(root, working_directory, path)),
                line: finding.get("line").and_then(|value| value.as_u64()),
                column: finding.get("character").and_then(|value| value.as_u64()),
                severity: finding
                    .get("severity")
                    .and_then(|value| value.as_str())
                    .unwrap_or("warning")
                    .to_ascii_lowercase(),
                message: finding
                    .get("reason")
                    .and_then(|value| value.as_str())
                    .unwrap_or("SwiftLint finding")
                    .to_owned(),
                rule: finding
                    .get("rule_id")
                    .and_then(|value| value.as_str())
                    .map(str::to_owned),
            })
            .collect(),
    )
}

fn parse_ktlint_json(
    tool: &str,
    root: &Path,
    working_directory: &Path,
    output: &str,
) -> Option<Vec<Diagnostic>> {
    let documents = if let Ok(value) = serde_json::from_str::<serde_json::Value>(output) {
        match value {
            serde_json::Value::Array(values) => values,
            value => vec![value],
        }
    } else {
        let lines: Vec<_> = output
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        let parsed: Vec<_> = lines
            .iter()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        if parsed.len() != lines.len() {
            return None;
        }
        parsed
    };
    Some(
        documents
            .iter()
            .flat_map(|file| {
                let path = file.get("file").and_then(|value| value.as_str());
                file.get("errors")
                    .and_then(|value| value.as_array())
                    .into_iter()
                    .flatten()
                    .map(move |error| Diagnostic {
                        tool: tool.to_owned(),
                        path: path.map(|path| normalize_path(root, working_directory, path)),
                        line: error.get("line").and_then(|value| value.as_u64()),
                        column: error.get("column").and_then(|value| value.as_u64()),
                        severity: "warning".to_owned(),
                        message: error
                            .get("message")
                            .and_then(|value| value.as_str())
                            .unwrap_or("ktlint finding")
                            .to_owned(),
                        rule: error
                            .get("rule")
                            .or_else(|| error.get("ruleId"))
                            .and_then(|value| value.as_str())
                            .map(str::to_owned),
                    })
            })
            .collect(),
    )
}

fn parse_santi_og_json(
    tool: &str,
    root: &Path,
    working_directory: &Path,
    output: &str,
) -> Option<Vec<Diagnostic>> {
    let result = serde_json::from_str::<serde_json::Value>(output).ok()?;
    match result.get("command").and_then(serde_json::Value::as_str) {
        Some("check") => parse_santi_og_check(tool, root, working_directory, &result),
        Some("audit") => parse_santi_og_audit(tool, root, working_directory, &result),
        Some("inspect") => parse_santi_og_inspection(tool, &result),
        Some(_) => None,
        // Releases before 2.0 name no command in audits and inspections.
        None if result.get("issues").is_some() => {
            parse_santi_og_audit(tool, root, working_directory, &result)
        }
        None if result.get("checks").is_some() => parse_santi_og_inspection(tool, &result),
        None => None,
    }
}

/// Missing or stale images reported by `santi-og check --json`.
fn parse_santi_og_check(
    tool: &str,
    root: &Path,
    working_directory: &Path,
    result: &serde_json::Value,
) -> Option<Vec<Diagnostic>> {
    let config = result.get("config").and_then(serde_json::Value::as_str);
    let stale = result.get("stale")?.as_array()?;
    Some(
        stale
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(|output| Diagnostic {
                tool: tool.to_owned(),
                path: config.map(|path| normalize_path(root, working_directory, path)),
                line: None,
                column: None,
                severity: "error".to_owned(),
                message: format!(
                    "Open Graph output `{output}` is missing or stale; run `santi-og generate`."
                ),
                rule: Some("og-output-stale".to_owned()),
            })
            .collect(),
    )
}

/// Findings of `santi-og audit --json`, which checks the built site. An issue that
/// cannot be read makes the whole report unreadable instead of disappearing from it.
fn parse_santi_og_audit(
    tool: &str,
    root: &Path,
    working_directory: &Path,
    result: &serde_json::Value,
) -> Option<Vec<Diagnostic>> {
    result
        .get("issues")?
        .as_array()?
        .iter()
        .map(|issue| {
            let text = |name: &str| issue.get(name).and_then(serde_json::Value::as_str);
            let message = text("message")?;
            Some(Diagnostic {
                tool: tool.to_owned(),
                path: text("file").map(|path| normalize_path(root, working_directory, path)),
                line: None,
                column: None,
                severity: match text("severity")? {
                    "warning" => "warning",
                    _ => "error",
                }
                .to_owned(),
                message: match text("route") {
                    Some(route) => format!("{route}: {message}"),
                    None => message.to_owned(),
                },
                rule: Some(text("code")?.to_owned()),
            })
        })
        .collect()
}

/// Findings of `santi-og inspect --json`, which fetches deployed pages. A page is not
/// a repository file, so each finding names its URL instead of a path. With
/// `--sitemap` the report also holds checks that compare pages and pages that could
/// not be fetched. As in audits, an unreadable check makes the whole report unreadable.
fn parse_santi_og_inspection(tool: &str, result: &serde_json::Value) -> Option<Vec<Diagnostic>> {
    let mut diagnostics = Vec::new();
    let Some(pages) = result.get("pages") else {
        let url = inspected_url(result)?;
        push_inspection_checks(tool, Some(url), result.get("checks")?, &mut diagnostics)?;
        return Some(diagnostics);
    };
    for page in pages.as_array()? {
        let url = inspected_url(page)?;
        push_inspection_checks(tool, Some(url), page.get("checks")?, &mut diagnostics)?;
    }
    push_inspection_checks(tool, None, result.get("checks")?, &mut diagnostics)?;
    for failure in result.get("failures")?.as_array()? {
        let text = |name: &str| failure.get(name).and_then(serde_json::Value::as_str);
        diagnostics.push(Diagnostic {
            tool: tool.to_owned(),
            path: None,
            line: None,
            column: None,
            severity: "error".to_owned(),
            message: format!("{}: {}", text("url")?, text("error")?),
            rule: Some("inspection-failed".to_owned()),
        });
    }
    Some(diagnostics)
}

/// The page an inspection describes, after any redirects.
fn inspected_url(page: &serde_json::Value) -> Option<&str> {
    page.get("finalUrl")
        .or_else(|| page.get("requestedUrl"))
        .and_then(serde_json::Value::as_str)
}

/// Adds every check that did not pass; passing checks are not findings.
fn push_inspection_checks(
    tool: &str,
    url: Option<&str>,
    checks: &serde_json::Value,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<()> {
    for check in checks.as_array()? {
        let text = |name: &str| check.get(name).and_then(serde_json::Value::as_str);
        let (code, message) = (text("code")?, text("message")?);
        let severity = match text("status")? {
            "pass" => continue,
            "warning" => "warning",
            _ => "error",
        };
        diagnostics.push(Diagnostic {
            tool: tool.to_owned(),
            path: None,
            line: None,
            column: None,
            severity: severity.to_owned(),
            message: match url {
                Some(url) => format!("{url}: {message}"),
                None => message.to_owned(),
            },
            rule: Some(code.to_owned()),
        });
    }
    Some(())
}

fn normalize_path(root: &Path, working_directory: &Path, value: &str) -> String {
    let path = Path::new(value);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        working_directory.join(path)
    };
    path.strip_prefix(root)
        .unwrap_or(&path)
        .to_string_lossy()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROJECT: &str = "/project";
    const ESLINT_ERROR: &str = r#"[{"filePath":"/project/a.ts","messages":[{"ruleId":"semi","severity":2,"message":"Missing semicolon.","line":1,"column":1}]}]"#;

    fn parse_diagnostics(
        parser: DiagnosticParser,
        tool: &str,
        working_directory: &Path,
        output: &str,
        synthesize_failure: bool,
    ) -> (Vec<Diagnostic>, bool) {
        let parsed = parse_captured(
            parser,
            tool,
            working_directory,
            output,
            StreamCapture::Complete,
            "",
            synthesize_failure,
        );
        (parsed.diagnostics, parsed.fully_parsed)
    }

    fn parse_streams(
        parser: DiagnosticParser,
        stdout: &str,
        stderr: &str,
        synthesize_failure: bool,
    ) -> ParsedOutput {
        parse_captured(
            parser,
            "tool",
            Path::new(PROJECT),
            stdout,
            StreamCapture::Complete,
            stderr,
            synthesize_failure,
        )
    }

    fn parse_captured(
        parser: DiagnosticParser,
        tool: &str,
        working_directory: &Path,
        stdout: &str,
        stdout_capture: StreamCapture,
        stderr: &str,
        synthesize_failure: bool,
    ) -> ParsedOutput {
        let combined = join_streams(stdout.as_bytes(), stderr.as_bytes());
        parse_output(
            parser,
            tool,
            Path::new(PROJECT),
            working_directory,
            &ToolOutput {
                stdout,
                stdout_capture,
                stderr,
                combined: &combined,
            },
            Some(i32::from(synthesize_failure)),
        )
    }

    #[test]
    fn structured_parsers_read_stdout_without_stderr_warnings() {
        let parsed = parse_streams(
            DiagnosticParser::EslintJson,
            ESLINT_ERROR,
            "(node:7) ExperimentalWarning: noise\n",
            true,
        );
        assert_eq!(parsed.diagnostics.len(), 1);
        assert_eq!(parsed.diagnostics[0].path.as_deref(), Some("a.ts"));
        assert!(parsed.fully_parsed);
        assert!(!parsed.unreadable);
    }

    #[test]
    fn failures_without_structured_findings_still_explain_themselves_from_stderr() {
        let parsed = parse_streams(
            DiagnosticParser::EslintJson,
            "[]\n",
            "Error: could not find a configuration file\n",
            true,
        );
        assert_eq!(parsed.diagnostics.len(), 1);
        assert_eq!(
            parsed.diagnostics[0].message,
            "Error: could not find a configuration file"
        );
        assert!(!parsed.fully_parsed);

        let silent = parse_streams(DiagnosticParser::Codespell, "", "", true);
        assert!(silent.diagnostics.is_empty());
        assert!(silent.fully_parsed);
    }

    #[test]
    fn malformed_structured_output_is_unreadable_and_not_parsed_as_text() {
        let truncated = &ESLINT_ERROR[..60];
        for synthesize_failure in [false, true] {
            let parsed = parse_streams(
                DiagnosticParser::EslintJson,
                truncated,
                "src/real.ts:3:4: error: from stderr (stderr-rule)\n",
                synthesize_failure,
            );
            assert!(parsed.unreadable);
            assert!(!parsed.fully_parsed);
            let rules = parsed
                .diagnostics
                .iter()
                .map(|diagnostic| diagnostic.rule.as_deref())
                .collect::<Vec<_>>();
            assert_eq!(
                rules,
                [Some("stderr-rule"), Some(UNREADABLE_OUTPUT_RULE)],
                "stdout fragments must not become diagnostics"
            );
            assert!(parsed.diagnostics[1].message.contains("eslint-json"));
        }
    }

    #[test]
    fn line_oriented_output_from_an_incomplete_capture_is_unreadable() {
        let line = r#"{"type":"typo","path":"src/lib.rs","line_num":1,"byte_offset":0,"typo":"teh","corrections":["the"]}"#;
        let parsed = parse_captured(
            DiagnosticParser::TyposJson,
            "typos",
            Path::new(PROJECT),
            line,
            StreamCapture::Truncated(line.len()),
            "",
            false,
        );
        assert!(parsed.unreadable);
        assert_eq!(parsed.diagnostics.len(), 2);
        assert!(parsed.diagnostics[1].message.contains("--max-output-bytes"));

        // A closed JSON document proves completeness despite an unfinished pipe.
        let document = parse_captured(
            DiagnosticParser::EslintJson,
            "eslint",
            Path::new(PROJECT),
            ESLINT_ERROR,
            StreamCapture::Unfinished,
            "",
            false,
        );
        assert!(!document.unreadable);
        assert_eq!(document.diagnostics.len(), 1);
    }

    #[test]
    fn incomplete_blank_structured_streams_never_prove_there_are_no_findings() {
        for parser in [
            DiagnosticParser::Codespell,
            DiagnosticParser::EslintJson,
            DiagnosticParser::SwiftlintJson,
            DiagnosticParser::KtlintJson,
            DiagnosticParser::SantiOgJson,
            DiagnosticParser::TyposJson,
        ] {
            for capture in [StreamCapture::Truncated(3), StreamCapture::Unfinished] {
                let parsed = parse_captured(
                    parser,
                    "tool",
                    Path::new(PROJECT),
                    " \n ",
                    capture,
                    "",
                    false,
                );
                assert!(parsed.unreadable, "{parser:?} with {capture:?}");
                assert_eq!(
                    parsed.diagnostics.last().unwrap().rule.as_deref(),
                    Some(UNREADABLE_OUTPUT_RULE)
                );
            }
        }
        let generic = parse_captured(
            DiagnosticParser::Generic,
            "tool",
            Path::new(PROJECT),
            " \n ",
            StreamCapture::Truncated(3),
            "",
            false,
        );
        assert!(!generic.unreadable);
        assert!(generic.diagnostics.is_empty());
    }

    #[test]
    fn json_after_a_script_banner_is_unreadable() {
        let banner = format!("\n> app@1.0.0 lint\n> eslint . --format json\n\n{ESLINT_ERROR}\n");
        for synthesize_failure in [false, true] {
            let parsed = parse_streams(
                DiagnosticParser::EslintJson,
                &banner,
                "",
                synthesize_failure,
            );
            assert!(parsed.unreadable);
            assert_eq!(parsed.diagnostics.len(), 1);
            assert_eq!(
                parsed.diagnostics[0].rule.as_deref(),
                Some(UNREADABLE_OUTPUT_RULE)
            );
        }
    }

    #[test]
    fn typos_binary_file_notices_are_not_findings() {
        let binary = r#"{"type":"binary_file","path":"./assets/logo.png"}"#;
        let typo = r#"{"type":"typo","path":"./src/lib.rs","line_num":3,"byte_offset":4,"typo":"retrive","corrections":["retrieve"]}"#;

        let clean = parse_streams(DiagnosticParser::TyposJson, binary, "", false);
        assert!(clean.diagnostics.is_empty());
        assert!(!clean.unreadable);

        let (found, baseline_safe) = parse_diagnostics(
            DiagnosticParser::TyposJson,
            "typos",
            Path::new(PROJECT),
            &format!("{binary}\n{typo}\n"),
            true,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path.as_deref(), Some("src/lib.rs"));
        assert!(baseline_safe);
    }

    #[test]
    fn output_in_another_format_keeps_the_generic_fallback() {
        let parsed = parse_streams(
            DiagnosticParser::SwiftlintJson,
            "Sources/App.swift:10:5: warning: Line should be shorter (line_length)\n",
            "",
            false,
        );
        assert!(!parsed.unreadable);
        assert_eq!(
            parsed.diagnostics[0].path.as_deref(),
            Some("Sources/App.swift")
        );
    }

    #[test]
    fn joined_streams_keep_line_boundaries() {
        assert_eq!(
            join_streams(b"checking", b"src/a.ts:1:2: x"),
            "checking\nsrc/a.ts:1:2: x"
        );
        assert_eq!(join_streams(b"done\n", b"warning"), "done\nwarning");
        assert_eq!(join_streams(b"", b"warning"), "warning");
        assert_eq!(join_streams(b"only stdout", b""), "only stdout");
    }

    #[test]
    fn unparsed_failure_messages_are_bounded_on_character_boundaries() {
        let message = unparsed_failure_message(&format!("\n  {}  \nsecond", "é".repeat(1500)));
        assert_eq!(message.chars().count(), UNPARSED_MESSAGE_LIMIT + 1);
        assert!(message.ends_with('…'));
        assert_eq!(unparsed_failure_message("  short line  "), "short line");
        assert_eq!(
            unparsed_failure_message("\n\n"),
            "tool exited unsuccessfully"
        );
    }

    #[test]
    fn parses_swiftlint_style_diagnostics() {
        let (found, baseline_safe) = parse_diagnostics(
            DiagnosticParser::Generic,
            "swiftlint",
            Path::new("/project"),
            "Sources/App.swift:10:5: warning: Line should be shorter (line_length)",
            true,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path.as_deref(), Some("Sources/App.swift"));
        assert_eq!(found[0].line, Some(10));
        assert_eq!(found[0].rule.as_deref(), Some("line_length"));
        assert!(baseline_safe);
    }

    #[test]
    fn parses_eslint_json_and_makes_paths_relative() {
        let (found, baseline_safe) = parse_diagnostics(
            DiagnosticParser::EslintJson,
            "eslint",
            Path::new("/project"),
            r#"[{"filePath":"/project/src/app.ts","messages":[{"ruleId":"semi","severity":2,"message":"Missing semicolon.","line":3,"column":8}]}]"#,
            true,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path.as_deref(), Some("src/app.ts"));
        assert_eq!(found[0].severity, "error");
        assert_eq!(found[0].rule.as_deref(), Some("semi"));
        assert!(baseline_safe);
    }

    #[test]
    fn parses_biome_github_annotations_with_absolute_paths() {
        let stdout = "::warning title=lint/style/useConst,file=/project/src/app.ts,line=3,endLine=3,col=1,endColumn=4::This let declares a variable that is only assigned once.\n::error title=format,file=/project/src/app.ts,line=1,endLine=1,col=2,endColumn=2::Formatter would have printed the following content:%0A%0A  const a = 1;\n";
        let parsed = parse_streams(
            DiagnosticParser::GithubAnnotations,
            stdout,
            "check ━━━\n\n  × Some errors were emitted while running checks.\n",
            true,
        );
        assert!(parsed.fully_parsed);
        assert_eq!(parsed.diagnostics.len(), 2);
        let lint = &parsed.diagnostics[0];
        assert_eq!(lint.path.as_deref(), Some("src/app.ts"));
        assert_eq!((lint.line, lint.column), (Some(3), Some(1)));
        assert_eq!(lint.severity, "warning");
        assert_eq!(lint.rule.as_deref(), Some("lint/style/useConst"));
        let format = &parsed.diagnostics[1];
        assert_eq!(format.severity, "error");
        assert_eq!(format.rule.as_deref(), Some("format"));
        assert_eq!(
            format.message,
            "File is not formatted; run `quality format` to apply it"
        );
    }

    #[test]
    fn parses_oxlint_annotations_and_drops_the_repeated_location() {
        let stdout = "::warning file=src/a%2Cb.ts,line=1,endLine=1,col=1,endColumn=10,title=eslint(no-debugger)::src/a,b.ts:1:1: `debugger` statement is not allowed\n::notice file=src/c.ts,line=0,col=0,title=oxc(x)::Note%3A 100%25 sure\n::group::noise\n\nFound 1 warning and 0 errors.\nFinished in 8ms on 2 files with 96 rules using 15 threads.\n";
        let parsed = parse_streams(DiagnosticParser::GithubAnnotations, stdout, "", false);
        assert!(parsed.fully_parsed);
        assert_eq!(parsed.diagnostics.len(), 2);
        let first = &parsed.diagnostics[0];
        assert_eq!(first.path.as_deref(), Some("src/a,b.ts"));
        assert_eq!(first.message, "`debugger` statement is not allowed");
        assert_eq!(first.rule.as_deref(), Some("eslint(no-debugger)"));
        let notice = &parsed.diagnostics[1];
        assert_eq!(notice.severity, "info");
        assert_eq!((notice.line, notice.column), (None, None));
        assert_eq!(notice.message, "Note: 100% sure");

        let unlocated = parse_streams(
            DiagnosticParser::GithubAnnotations,
            "::error file=src/a.ts,line=2,title=x::src/a.ts:: kept as written\n",
            "",
            false,
        );
        assert_eq!(
            unlocated.diagnostics[0].message,
            "src/a.ts:: kept as written"
        );
    }

    #[test]
    fn annotation_escapes_are_decoded_once_before_selecting_the_first_line() {
        let stdout = concat!(
            "::error file=src/a%252Cb.ts,line=4,col=2,title=lint%3Apath%2Cname::",
            "Literal %250A and %2525%0D%0Asecond line\n",
        );
        let parsed = parse_streams(DiagnosticParser::GithubAnnotations, stdout, "", true);
        assert!(parsed.fully_parsed);
        assert_eq!(parsed.diagnostics.len(), 1);
        let finding = &parsed.diagnostics[0];
        assert_eq!(finding.path.as_deref(), Some("src/a%2Cb.ts"));
        assert_eq!(finding.rule.as_deref(), Some("lint:path,name"));
        assert_eq!(finding.message, "Literal %0A and %25");
    }

    #[test]
    fn annotation_messages_use_the_first_nonempty_line() {
        let stdout = concat!(
            "::error file=src/a.ts,line=1::%0A %0D%0A  first%0Asecond\n",
            "::error file=src/b.ts,line=2::only%0Dafter\n",
            "::error file=src/c.ts,line=3:: %0D%0A %0A \n",
        );
        let parsed = parse_streams(DiagnosticParser::GithubAnnotations, stdout, "", true);
        let messages: Vec<_> = parsed
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.message.as_str())
            .collect();
        assert_eq!(messages, ["first", "only", "tool finding"]);
    }

    #[test]
    fn incomplete_annotations_keep_valid_findings_but_block_full_parsing() {
        for failed in [true, false] {
            let parsed = parse_streams(
                DiagnosticParser::GithubAnnotations,
                "::error file=a::known\n::error file=b,line=2\n",
                "",
                failed,
            );
            assert!(!parsed.fully_parsed);
            assert!(!parsed.unreadable);
            assert_eq!(parsed.diagnostics.len(), 1);
            assert_eq!(parsed.diagnostics[0].path.as_deref(), Some("a"));
            assert_eq!(parsed.diagnostics[0].message, "known");
        }

        for (stdout, severity) in [
            (
                "::warning file=a,line=1::kept\n::warning file=b,line=2\n",
                "warning",
            ),
            ("::notice file=a::kept\n::notice file=b\n", "info"),
            (
                "::notice file=b\n::warning file=a,line=1::kept\n",
                "warning",
            ),
        ] {
            let mixed = parse_streams(DiagnosticParser::GithubAnnotations, stdout, "", false);
            assert!(!mixed.fully_parsed);
            assert!(!mixed.unreadable);
            assert_eq!(mixed.diagnostics.len(), 1);
            assert_eq!(mixed.diagnostics[0].path.as_deref(), Some("a"));
            assert_eq!(mixed.diagnostics[0].severity, severity);
            assert_eq!(mixed.diagnostics[0].message, "kept");
        }

        for stdout in ["::warning file=b,line=2\n", "::notice\n"] {
            let alone = parse_streams(DiagnosticParser::GithubAnnotations, stdout, "", true);
            assert!(!alone.fully_parsed);
            assert_eq!(alone.diagnostics.len(), 1);
            assert_eq!(alone.diagnostics[0].severity, "error");
        }
    }

    #[test]
    fn other_workflow_commands_and_summaries_do_not_block_full_parsing() {
        let stdout = concat!(
            "::group::Lint\n",
            "::error file=a,line=1::known\n",
            "::endgroup\n",
            "::debug::detail\n",
            "::add-mask value\n",
            "Found 0 warnings and 1 error.\n",
        );
        let parsed = parse_streams(DiagnosticParser::GithubAnnotations, stdout, "", true);
        assert!(parsed.fully_parsed);
        assert_eq!(parsed.diagnostics.len(), 1);
        assert_eq!(parsed.diagnostics[0].message, "known");
    }

    #[test]
    fn failed_annotation_runs_keep_stderr_alongside_warnings() {
        for level in ["warning", "notice"] {
            let stdout = format!("::{level} file=a::known\n");
            let parsed = parse_streams(
                DiagnosticParser::GithubAnnotations,
                &stdout,
                "Failed to read configuration\n",
                true,
            );
            assert!(!parsed.fully_parsed);
            assert_eq!(parsed.diagnostics.len(), 2);
            assert_eq!(parsed.diagnostics[0].message, "known");
            assert_eq!(parsed.diagnostics[1].severity, "error");
            assert_eq!(
                parsed.diagnostics[1].message,
                "Failed to read configuration"
            );
            let only = parse_streams(DiagnosticParser::GithubAnnotations, &stdout, "", true);
            assert!(only.fully_parsed);
        }
    }

    #[test]
    fn annotation_failures_without_findings_explain_themselves_from_stdout() {
        let parsed = parse_streams(
            DiagnosticParser::GithubAnnotations,
            "Failed to parse oxlint configuration file.\n\n  x key must be a string\n",
            "",
            true,
        );
        assert_eq!(parsed.diagnostics.len(), 1);
        assert_eq!(
            parsed.diagnostics[0].message,
            "Failed to parse oxlint configuration file."
        );
        assert_eq!(parsed.diagnostics[0].severity, "error");

        let clean = parse_streams(
            DiagnosticParser::GithubAnnotations,
            "Found 0 warnings and 0 errors.\n",
            "",
            false,
        );
        assert!(clean.diagnostics.is_empty());
        assert!(clean.fully_parsed);
    }

    #[test]
    fn parses_swiftlint_json() {
        let (found, baseline_safe) = parse_diagnostics(
            DiagnosticParser::SwiftlintJson,
            "swiftlint",
            Path::new("/project"),
            r#"[{"character":2,"file":"/project/App.swift","line":7,"reason":"Too long","rule_id":"line_length","severity":"Warning"}]"#,
            true,
        );
        assert_eq!(found[0].path.as_deref(), Some("App.swift"));
        assert_eq!(found[0].severity, "warning");
        assert!(baseline_safe);
    }

    #[test]
    fn parses_codespell_findings() {
        let (found, baseline_safe) = parse_diagnostics(
            DiagnosticParser::Codespell,
            "codespell",
            Path::new("/project"),
            "docs/guide.md:7: teh ==> the",
            true,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path.as_deref(), Some("docs/guide.md"));
        assert_eq!(found[0].line, Some(7));
        assert_eq!(found[0].rule.as_deref(), Some("spelling"));
        assert!(found[0].message.contains("suggested: the"));
        assert!(baseline_safe);
    }

    #[test]
    fn parses_tilde_json_and_refuses_an_incomplete_report() {
        // tilde: ignore recieve
        let finding = r#"{"type":"finding","path":"docs/a.md","line":3,"column":5,"rule":"unknown-word","word":"recieve","suggestions":["receive"]}"#;
        let parse = |output: &str| {
            parse_diagnostics(
                DiagnosticParser::TildeJson,
                "tilde",
                Path::new("/project"),
                output,
                false,
            )
        };
        let (found, baseline_safe) = parse(&format!(
            "{finding}\n{}\n",
            r#"{"type":"summary","version":1,"files":2,"findings":1}"#
        ));
        assert!(baseline_safe);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path.as_deref(), Some("docs/a.md"));
        assert_eq!(found[0].line, Some(3));
        assert_eq!(found[0].column, Some(5));
        assert_eq!(found[0].rule.as_deref(), Some("unknown-word"));
        assert_eq!(
            found[0].message,
            "Unknown word `recieve`; fix it, or add it to `words` in tilde.toml"
        );

        let (_, baseline_safe) = parse(finding);
        assert!(!baseline_safe);
    }

    #[test]
    fn tilde_messages_survive_dictionary_changes_and_name_forbidden_words() {
        // tilde: ignore recieve
        let parse = |output: &str| {
            parse_diagnostics(
                DiagnosticParser::TildeJson,
                "tilde",
                Path::new("/project"),
                output,
                false,
            )
            .0
        };
        let report = |suggestions: &str| {
            format!(
                "{}\n{}\n{}\n",
                format_args!(
                    r#"{{"type":"finding","path":"a.md","line":1,"column":1,"rule":"unknown-word","word":"recieve","message":"Unknown word `recieve`","suggestions":[{suggestions}],"future":true}}"#
                ),
                r#"{"type":"finding","path":"a.md","line":2,"column":1,"rule":"forbidden-word","word":"leverage","message":"Forbidden word `leverage`","suggestions":["apply","employ"]}"#,
                r#"{"type":"summary","version":1,"files":1,"findings":2}"#
            )
        };

        let found = parse(&report(r#""receive""#));
        assert_eq!(found.len(), 2);
        assert_eq!(
            found[0].message,
            "Unknown word `recieve`; fix it, or add it to `words` in tilde.toml"
        );
        assert_eq!(found[1].rule.as_deref(), Some("forbidden-word"));
        assert_eq!(
            found[1].message,
            "Forbidden word `leverage`; use `apply` or `employ` instead"
        );

        // A dictionary update that changes the suggestions keeps the baseline fingerprint.
        let updated = parse(&report(r#""receive","relieve""#));
        assert_eq!(updated[0].message, found[0].message);
    }

    #[test]
    fn generic_output_does_not_read_times_as_locations() {
        let output = "@app/desktop:test: Test Suite 'All tests' passed at 2026-12-17 20:16:27.955.\n13:42:02 [build] output: \"static\"\n Start at 13:41:57\nsrc/app.ts:3:5: error: Broken (rule)\n2026-12-17T20:16:27Z done\n";
        let (found, _) = parse_diagnostics(
            DiagnosticParser::Generic,
            "workspace",
            Path::new("/project"),
            output,
            true,
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].path.as_deref(), Some("src/app.ts"));
        assert!(!ends_with_clock_hour("src/a.ts"));
        assert!(!ends_with_clock_hour("1.ts"));
        assert!(!ends_with_clock_hour("PART2"));
    }

    #[test]
    fn parses_knip_annotations_with_the_issue_type_as_rule() {
        let stdout = "Unused files (1)\n::error file=src/unused.ts,line=1,endLine=1,col=1,endColumn=1,title=✂️ Knip / Unused files::src/unused.ts\nUnused devDependencies (1)\n::warning file=package.json,line=37,endLine=37,col=6,endColumn=6,title=✂️ Knip / Unused devDependencies::wrangler in package.json\n";
        let (found, baseline_safe) = parse_diagnostics(
            DiagnosticParser::GithubAnnotations,
            "knip",
            Path::new("/project"),
            stdout,
            false,
        );
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].path.as_deref(), Some("package.json"));
        assert_eq!(found[1].line, Some(37));
        assert_eq!(found[1].column, Some(6));
        assert_eq!(found[1].severity, "warning");
        assert_eq!(found[1].message, "wrangler in package.json");
        assert_eq!(
            found[1].rule.as_deref(),
            Some("knip/unused-devdependencies")
        );
        assert_eq!(found[0].rule.as_deref(), Some("knip/unused-files"));
        assert!(baseline_safe);
        assert_eq!(knip_rule("✂️ Knip").as_deref(), Some("knip"));
        assert_eq!(knip_rule("lint/style"), None);
    }

    #[test]
    fn parses_typos_json_lines() {
        let (found, baseline_safe) = parse_diagnostics(
            DiagnosticParser::TyposJson,
            "typos",
            Path::new("/project"),
            r#"{"type":"typo","path":"./src/lib.rs","line_num":3,"byte_offset":4,"typo":"retrive","corrections":["retrieve"]}"#,
            true,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path.as_deref(), Some("src/lib.rs"));
        assert_eq!(found[0].line, Some(3));
        assert_eq!(found[0].column, Some(5));
        assert_eq!(found[0].rule.as_deref(), Some("spelling"));
        assert!(baseline_safe);
    }

    #[test]
    fn parses_santi_og_stale_outputs_against_the_workspace_config() {
        let (found, baseline_safe) = parse_diagnostics(
            DiagnosticParser::SantiOgJson,
            "santi-og@apps/site",
            Path::new("/project/apps/site"),
            r#"{"command":"check","config":"/project/apps/site/og.config.mjs","stale":["index.webp","docs.webp"]}"#,
            true,
        );

        assert_eq!(found.len(), 2);
        assert_eq!(found[0].path.as_deref(), Some("apps/site/og.config.mjs"));
        assert_eq!(found[0].severity, "error");
        assert_eq!(found[0].rule.as_deref(), Some("og-output-stale"));
        assert!(found[0].message.contains("index.webp"));
        assert!(baseline_safe);
    }

    #[test]
    fn parses_santi_og_audit_issues_with_their_route_and_code() {
        // 2.0 names the command; earlier releases print the same report without it.
        for command in [r#""command":"audit","#, ""] {
            let (found, baseline_safe) = parse_diagnostics(
                DiagnosticParser::SantiOgJson,
                "og-audit",
                Path::new("/project/apps/site"),
                &format!(
                    r#"{{{command}"directory":"/project/apps/site/dist","errors":1,"issues":[{{"code":"missing-image","file":"/project/apps/site/dist/docs/index.html","message":"Missing og:image.","route":"/docs/","severity":"error"}},{{"code":"long-title","file":"/project/apps/site/dist/index.html","message":"Title is long.","route":"/","severity":"warning"}}],"pages":[],"passed":false,"warnings":1}}"#
                ),
                true,
            );

            assert!(baseline_safe, "{command}");
            assert_eq!(found.len(), 2, "{command}");
            assert_eq!(
                found[0].path.as_deref(),
                Some("apps/site/dist/docs/index.html")
            );
            assert_eq!(found[0].severity, "error");
            assert_eq!(found[0].rule.as_deref(), Some("missing-image"));
            assert_eq!(found[0].message, "/docs/: Missing og:image.");
            assert_eq!(found[1].severity, "warning");
        }
    }

    #[test]
    fn an_unreadable_santi_og_audit_issue_is_never_dropped() {
        for issues in [r#"[{"code":"missing-image"}]"#, "null"] {
            for command in [r#""command":"audit","#, ""] {
                let parsed = parse_captured(
                    DiagnosticParser::SantiOgJson,
                    "og-audit",
                    Path::new(PROJECT),
                    &format!(r#"{{{command}"issues":{issues},"pages":[]}}"#),
                    StreamCapture::Complete,
                    "",
                    false,
                );
                assert!(parsed.unreadable, "{command}{issues}");
            }
        }
    }

    const SANTI_OG_PAGE: &str = r#"{"checks":[{"code":"title","label":"Title","message":"Title is present.","status":"pass"},{"code":"theme-color","label":"Theme color","message":"\"glowing\" is not a CSS color.","status":"warning"},{"code":"og-image","label":"Open Graph image","message":"Missing og:image.","status":"error"}],"finalUrl":"https://example.com/docs/","requestedUrl":"https://example.com/docs","score":72,"summary":{"error":1,"pass":1,"warning":1}}"#;

    #[test]
    fn parses_santi_og_inspection_checks_with_their_url() {
        // 2.0 names the command; 1.x printed the same page without it.
        for output in [
            format!(
                r#"{{"command":"inspect",{}"#,
                SANTI_OG_PAGE.trim_start_matches('{')
            ),
            SANTI_OG_PAGE.to_owned(),
        ] {
            let (found, baseline_safe) = parse_diagnostics(
                DiagnosticParser::SantiOgJson,
                "og-inspect",
                Path::new(PROJECT),
                &output,
                true,
            );

            assert!(baseline_safe);
            // Passing checks are not findings.
            assert_eq!(found.len(), 2);
            assert_eq!(found[0].severity, "warning");
            assert_eq!(found[0].rule.as_deref(), Some("theme-color"));
            assert_eq!(
                found[0].message,
                r#"https://example.com/docs/: "glowing" is not a CSS color."#
            );
            assert_eq!(found[1].severity, "error");
            assert_eq!(found[1].rule.as_deref(), Some("og-image"));
            // A deployed page is not a repository file.
            assert_eq!(found[1].path, None);
        }
    }

    #[test]
    fn parses_santi_og_site_inspection_pages_shared_checks_and_failures() {
        let output = format!(
            r#"{{"command":"inspect","checks":[{{"code":"duplicate-title","label":"Unique titles","message":"2 pages share the title Home.","status":"error"}}],"failures":[{{"error":"Request timed out.","url":"https://example.com/slow/"}}],"pages":[{SANTI_OG_PAGE}],"score":0,"sitemaps":["https://example.com/sitemap.xml"],"summary":{{"error":3,"pass":1,"warning":1}}}}"#
        );
        let (found, baseline_safe) = parse_diagnostics(
            DiagnosticParser::SantiOgJson,
            "og-inspect",
            Path::new(PROJECT),
            &output,
            true,
        );

        assert!(baseline_safe);
        let rules: Vec<_> = found
            .iter()
            .filter_map(|item| item.rule.as_deref())
            .collect();
        assert_eq!(
            rules,
            [
                "theme-color",
                "og-image",
                "duplicate-title",
                "inspection-failed"
            ]
        );
        assert_eq!(found[2].message, "2 pages share the title Home.");
        assert_eq!(found[3].severity, "error");
        assert_eq!(
            found[3].message,
            "https://example.com/slow/: Request timed out."
        );
    }

    #[test]
    fn an_unreadable_santi_og_inspection_is_never_dropped() {
        for output in [
            // A check without a status.
            r#"{"command":"inspect","checks":[{"code":"title","message":"Missing title."}],"finalUrl":"https://example.com/"}"#,
            // A page without its URL.
            r#"{"command":"inspect","checks":[]}"#,
            // A sitemap report that lost its failures.
            r#"{"command":"inspect","checks":[],"pages":[]}"#,
            r#"{"command":"inspect","checks":null,"failures":[],"pages":[]}"#,
            // Another command's report.
            r#"{"command":"generate","generated":[]}"#,
        ] {
            let parsed = parse_captured(
                DiagnosticParser::SantiOgJson,
                "og-inspect",
                Path::new(PROJECT),
                output,
                StreamCapture::Complete,
                "",
                false,
            );
            assert!(parsed.unreadable, "{output}");
        }
    }

    #[test]
    fn generic_findings_use_report_severities_and_one_based_positions() {
        let (found, baseline_safe) = parse_diagnostics(
            DiagnosticParser::Generic,
            "cppcheck",
            Path::new(PROJECT),
            "src/a.cpp:0:0: style: formatting finding\nsrc/b.cpp:0:4: info: no line\nsrc/c.cpp:3:0: error: no column",
            true,
        );
        assert!(baseline_safe);
        assert_eq!(found[0].severity, "info");
        assert_eq!((found[0].line, found[0].column), (None, None));
        assert_eq!((found[1].line, found[1].column), (None, None));
        assert_eq!((found[2].line, found[2].column), (Some(3), None));
    }

    #[test]
    fn generic_findings_read_rules_in_brackets_as_pawl_prints_them() {
        let (found, _) = parse_diagnostics(
            DiagnosticParser::Generic,
            "pawl",
            Path::new(PROJECT),
            "src/a.ts:3:7: error: Unexpected debugger. [biome:suspicious/noDebugger]\n\
             pawl: error: No biome.json found. [pawl/setup:biome-config-missing]\n\
             src/b.ts:1:1: warning: Unexpected any. (no-explicit-any)",
            true,
        );
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].path.as_deref(), Some("src/a.ts"));
        assert_eq!((found[0].line, found[0].column), (Some(3), Some(7)));
        assert_eq!(found[0].severity, "error");
        assert_eq!(found[0].message, "Unexpected debugger.");
        assert_eq!(
            found[0].rule.as_deref(),
            Some("biome:suspicious/noDebugger")
        );
        assert_eq!(found[1].rule.as_deref(), Some("no-explicit-any"));
    }

    // cspell:ignore Qualty
    #[test]
    fn generic_findings_read_a_column_before_a_dash_as_cspell_prints_it() {
        let (found, _) = parse_diagnostics(
            DiagnosticParser::Generic,
            "cspell",
            Path::new(PROJECT),
            "src/a.rs:12:86 - Unknown word (Qualty)\nsrc/b.rs:3:1 - Unknown word (Qualty) fix: [Quality]\nsrc/c.rs:1:1 - Unknown word (Qualty) fix: (Quality)",
            true,
        );
        assert_eq!((found[0].line, found[0].column), (Some(12), Some(86)));
        assert_eq!(found[0].message, "Unknown word");
        assert_eq!(found[0].rule.as_deref(), Some("Qualty"));
        assert_eq!(found[1].message, "Unknown word (Qualty) fix: [Quality]");
        assert_eq!(found[1].rule, None);
        assert_eq!(found[2].message, "Unknown word (Qualty) fix: Quality");
        assert_eq!(found[2].rule, None);
    }

    #[test]
    fn generic_findings_pair_a_rust_heading_with_its_pointer_and_clippy_lint() {
        let (found, baseline_safe) = parse_diagnostics(
            DiagnosticParser::Generic,
            "cargo-clippy",
            Path::new(PROJECT),
            "    Checking ledger v0.1.0\n\
             error: unneeded `return` statement\n \
             --> src/lib.rs:3:5\n  \
             |\n\
             3 |     return sum;\n  \
             |     ^^^^^^^^^^^\n  \
             = help: for further information visit https://rust-lang.github.io/rust-clippy/master/index.html#needless_return\n\
             error[E0308]: mismatched types\n \
             --> src/main.rs:9:13\n\
             error: could not compile `ledger` (lib) due to 2 previous errors",
            true,
        );
        assert!(!baseline_safe);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].path.as_deref(), Some("src/lib.rs"));
        assert_eq!((found[0].line, found[0].column), (Some(3), Some(5)));
        assert_eq!(found[0].message, "unneeded `return` statement");
        assert_eq!(found[0].rule.as_deref(), Some("clippy::needless_return"));
        assert_eq!(found[1].rule.as_deref(), Some("E0308"));
        assert_eq!(found[1].severity, "error");
    }

    #[test]
    fn generic_findings_read_typescript_compiler_output() {
        let (found, baseline_safe) = parse_diagnostics(
            DiagnosticParser::Generic,
            "tsc",
            Path::new("/project/packages/app"),
            "src/a.ts(3,5): error TS2322: Type 'string' is not assignable to type 'number'.\n\
             /project/packages/app/src/(group)/b.tsx(12,1): warning TS6133: 'x' is declared but its value is never read.\n\
             src/c.ts:7:9 - error TS2304: Cannot find name 'foo'.\n\
             src/d.ts(0,0): message TS6194: Found 0 errors.\n\
             error TS18003: No inputs were found in config file 'tsconfig.json'.",
            true,
        );
        assert!(baseline_safe);
        assert_eq!(found.len(), 5);
        assert_eq!(found[0].path.as_deref(), Some("packages/app/src/a.ts"));
        assert_eq!((found[0].line, found[0].column), (Some(3), Some(5)));
        assert_eq!(found[0].severity, "error");
        assert_eq!(found[0].rule.as_deref(), Some("TS2322"));
        assert_eq!(
            found[0].message,
            "Type 'string' is not assignable to type 'number'."
        );
        assert_eq!(
            found[1].path.as_deref(),
            Some("packages/app/src/(group)/b.tsx")
        );
        assert_eq!((found[1].line, found[1].column), (Some(12), Some(1)));
        assert_eq!(found[1].severity, "warning");
        assert_eq!(found[1].rule.as_deref(), Some("TS6133"));
        assert_eq!(found[2].path.as_deref(), Some("packages/app/src/c.ts"));
        assert_eq!((found[2].line, found[2].column), (Some(7), Some(9)));
        assert_eq!(found[2].severity, "error");
        assert_eq!(found[2].rule.as_deref(), Some("TS2304"));
        assert_eq!(found[2].message, "Cannot find name 'foo'.");
        assert_eq!((found[3].line, found[3].column), (None, None));
        assert_eq!(found[3].severity, "info");
        assert_eq!(found[4].path, None);
        assert_eq!((found[4].line, found[4].column), (None, None));
        assert_eq!(found[4].rule.as_deref(), Some("TS18003"));
        assert_eq!(found[4].severity, "error");
    }

    #[test]
    fn typescript_pretty_output_with_a_summary_is_not_safe_to_baseline() {
        let (found, baseline_safe) = parse_diagnostics(
            DiagnosticParser::Generic,
            "tsc",
            Path::new(PROJECT),
            "src/a.ts:3:5 - error TS2322: Type 'string' is not assignable to type 'number'.\n\
             \n\
             3 const a: number = 'x';\n  \
             ~\n\
             \n\
             Found 1 error in src/a.ts:3",
            true,
        );
        assert!(!baseline_safe);
        assert_eq!(found[0].path.as_deref(), Some("src/a.ts"));
        assert_eq!(found[0].rule.as_deref(), Some("TS2322"));
        assert_eq!(found[0].severity, "error");

        // `tsc --pretty true` colors the location, severity and code.
        let (found, _) = parse_diagnostics(
            DiagnosticParser::Generic,
            "tsc",
            Path::new(PROJECT),
            concat!(
                "\u{1b}[96m",
                "src/a.ts\u{1b}[0m:\u{1b}[93m3\u{1b}[0m:\u{1b}[93m5\u{1b}[0m - \u{1b}[91m",
                "error\u{1b}[0m\u{1b}[90m TS2322: \u{1b}[0m",
                "Type 'string' is not assignable to type 'number'.\n\n",
                "\u{1b}[7m3\u{1b}[0m const a: number = 'x';\n\n",
                "Found 1 error in src/a.ts\u{1b}[90m:3\u{1b}[0m",
            ),
            true,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path.as_deref(), Some("src/a.ts"));
        assert_eq!(found[0].line, Some(3));
        assert_eq!(found[0].column, Some(5));
        assert_eq!(found[0].rule.as_deref(), Some("TS2322"));
        assert_eq!(
            found[0].message,
            "Type 'string' is not assignable to type 'number'."
        );
    }

    #[test]
    fn mixed_unstructured_output_is_not_safe_to_baseline() {
        let (found, baseline_safe) = parse_diagnostics(
            DiagnosticParser::Generic,
            "detekt",
            Path::new("/project"),
            "src/App.kt:3:1: warning: Example (example)\nAnalyzer crashed unexpectedly",
            true,
        );
        assert_eq!(found.len(), 1);
        assert!(!baseline_safe);
    }

    #[test]
    fn ignores_generic_diagnostic_looking_output_from_successful_tasks() {
        let (found, baseline_safe) = parse_diagnostics(
            DiagnosticParser::Generic,
            "repository-check",
            Path::new("/project"),
            "src/app.ts:4:2: warning: informational output",
            false,
        );
        assert!(found.is_empty());
        assert!(!baseline_safe);
    }
}
