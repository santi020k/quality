//! Commitlint's rules, with the same names, options and messages.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::case::Case;
use super::parser::Commit;
use super::policy::PolicyError;
use super::text::{ANY, SPACE, is_space, length, lines};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Debug)]
pub struct Rule {
    pub name: String,
    pub severity: Severity,
    /// `never` instead of `always`.
    never: bool,
    check: Check,
}

#[derive(Clone, Copy, Debug)]
enum Part {
    Header,
    Type,
    Scope,
    Subject,
    Body,
    Footer,
}

#[derive(Debug)]
enum Check {
    Case(Part, Vec<CaseOption>),
    ScopeCase(Vec<CaseOption>, Vec<String>),
    Empty(Part),
    FullStop(Part, String),
    MaxLength(Part, u64),
    MinLength(Part, u64),
    MaxLineLength(Part, u64),
    BodyLeadingBlank,
    FooterLeadingBlank,
    BreakingChangeMarks,
    ExclamationMark,
    HeaderBreakingChange,
    HeaderTrim,
    ScopeDelimiterStyle(Vec<String>),
    ScopeEnum {
        scopes: Vec<String>,
        by_type: BTreeMap<String, Vec<String>>,
        delimiters: Vec<String>,
    },
    SignedOffBy(String),
    TypeEnum(Vec<String>),
}

#[derive(Debug)]
struct CaseOption {
    name: String,
    case: Case,
    never: bool,
}

static MARKED_HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^[\p{{L}}\p{{M}}\p{{N}}_]*(?:\({ANY}*\))?!: {ANY}*$"
    ))
    .expect("valid pattern")
});
static BREAKING_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\n\r\x{2028}\x{2029}])BREAKING[ -]CHANGE:").expect("valid pattern")
});
static BREAKING_HEADER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^BREAKING[ -]CHANGE:").expect("valid pattern"));
static CASED_LETTER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[\p{Ll}\p{Lu}\p{Lt}]").expect("valid pattern"));
static CHERRY_PICK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i-u)^\(cherry picked from commit [0-9a-f]{7,64}\)$").expect("valid pattern")
});
static DELIMITERS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\p{L}\p{M}\p{N}_-][^\p{L}\p{N}_-]*").expect("valid pattern"));
static URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!("(?:^|[^A-Za-z0-9_])https?://[^{SPACE}]")).expect("valid pattern")
});
static EMAIL_TRAILER: LazyLock<Regex> = LazyLock::new(|| {
    let address = format!("[^<>@{SPACE}]+");
    Regex::new(&format!(
        "^[A-Za-z0-9_-]+:{SPACE}{ANY}*<{address}@{address}>{SPACE}*$"
    ))
    .expect("valid pattern")
});

impl Rule {
    /// Read one `[level, "always" | "never", value]` entry. Disabled rules are dropped.
    pub fn read(name: &str, value: &Value) -> Result<Option<Self>, PolicyError> {
        let invalid = |reason: &str| PolicyError::Invalid(format!("rule `{name}` {reason}"));
        let entry = value
            .as_array()
            .ok_or_else(|| invalid("must be a list such as [2, \"always\"]"))?;
        let severity = match entry.first().and_then(Value::as_f64) {
            Some(0.0) => None,
            Some(1.0) => Some(Severity::Warning),
            Some(2.0) => Some(Severity::Error),
            _ => return Err(invalid("must start with level 0, 1 or 2")),
        };
        let never = match (entry.get(1).map(Value::as_str), severity) {
            (Some(Some("always")), _) | (None, None) => false,
            (Some(Some("never")), _) => true,
            _ => return Err(invalid("needs \"always\" or \"never\" after its level")),
        };
        if entry.len() > 3 {
            return Err(invalid("accepts at most three entries"));
        }
        let check = read_check(name, entry.get(2));
        let Some(severity) = severity else {
            // A disabled rule still has to exist, so that a typo is noticed.
            return match check {
                Err(CheckError::Unknown) => Err(invalid("does not exist")),
                _ => Ok(None),
            };
        };
        let check = check.map_err(|error| match error {
            CheckError::Unknown => invalid("does not exist"),
            CheckError::Value(expected) => invalid(&format!("needs {expected}")),
            CheckError::Unsupported => {
                PolicyError::Unsupported(format!("rule `{name}` needs Commitlint"))
            }
        })?;
        Ok(Some(Self {
            name: name.to_owned(),
            severity,
            never,
            check,
        }))
    }

    /// The message to show when the commit breaks this rule.
    pub fn problem(&self, commit: &Commit) -> Option<String> {
        let (holds, message) = self.evaluate(commit)?;
        (!holds).then_some(message)
    }

    /// Whether the rule holds, or nothing when it does not apply to this commit.
    fn evaluate(&self, commit: &Commit) -> Option<(bool, String)> {
        let never = self.never;
        let must = if never { "must not" } else { "must" };
        let may = if never { "may not" } else { "must" };
        Some(match &self.check {
            Check::Case(part, options) => {
                let text = part.of(commit)?;
                let has_case = match part {
                    Part::Header => text.starts_with(|first: char| first.is_ascii_alphabetic()),
                    Part::Subject => CASED_LETTER.is_match(text.trim_start_matches(is_space)),
                    _ => true,
                };
                if !has_case {
                    return None;
                }
                let matches = |option: &CaseOption| option.case.matches(text);
                check_case(part.name(), never, options, matches)
            }
            Check::ScopeCase(options, delimiters) => {
                let scopes = split_scope(Part::Scope.of(commit)?, delimiters);
                check_case("scope", never, options, |option| {
                    scopes.iter().all(|scope| option.case.matches(scope))
                })
            }
            Check::Empty(part) => {
                let is_empty = part.of(commit).is_none();
                if matches!(part, Part::Scope) && !never && has_empty_scope(commit) {
                    return Some((false, "scope must be empty, remove the empty \"()\"".into()));
                }
                (is_empty != never, format!("{} {may} be empty", part.name()))
            }
            Check::FullStop(part, stop) => {
                let text = part.of(commit);
                let ends = |text: &str| {
                    text.chars()
                        .next_back()
                        .is_some_and(|last| last.len_utf16() == 1 && stop.chars().eq([last]))
                };
                let has_stop = match part {
                    Part::Body => ends(text?),
                    Part::Subject => {
                        // The whole header is read, so `type:` alone is left to other rules.
                        let header = commit.header.as_deref().unwrap_or_default();
                        if header
                            .find(':')
                            .is_some_and(|colon| colon > 0 && colon + 1 == header.len())
                        {
                            return None;
                        }
                        !header.ends_with("...") && ends(header)
                    }
                    _ => text.is_some_and(ends),
                };
                (
                    has_stop != never,
                    format!("{} {may} end with full stop", part.name()),
                )
            }
            Check::MaxLength(Part::Header, limit) => {
                check_header_length(commit, "longer", *limit, |length| length <= *limit)
            }
            Check::MinLength(Part::Header, limit) => {
                check_header_length(commit, "shorter", *limit, |length| length >= *limit)
            }
            Check::MaxLength(part, limit) => (
                length(part.of(commit)?) as u64 <= *limit,
                format!("{} must not be longer than {limit} characters", part.name()),
            ),
            Check::MinLength(part, limit) => (
                length(part.of(commit)?) as u64 >= *limit,
                format!(
                    "{} must not be shorter than {limit} characters",
                    part.name()
                ),
            ),
            Check::MaxLineLength(part, limit) => (
                // Links and trailers with an address cannot be wrapped.
                lines(part.of(commit)?).into_iter().all(|line| {
                    length(line) as u64 <= *limit
                        || URL.is_match(line)
                        || EMAIL_TRAILER.is_match(line)
                }),
                format!(
                    "{}'s lines must not be longer than {limit} characters",
                    part.name()
                ),
            ),
            Check::BodyLeadingBlank => {
                Part::Body.of(commit)?;
                let is_blank = lines(&commit.raw)
                    .get(1)
                    .is_some_and(|line| line.is_empty());
                (
                    is_blank != never,
                    format!("body {may} have leading blank line"),
                )
            }
            Check::FooterLeadingBlank => {
                let footer = lines(Part::Footer.of(commit)?)[0];
                let raw = lines(&commit.raw);
                // A missing first line counts from the end, as in JavaScript's `slice`.
                let previous = match raw.iter().position(|line| *line == footer) {
                    Some(index) if index > 0 => index - 1,
                    Some(_) => raw.len() - 1,
                    None => raw.len().saturating_sub(2),
                };
                (
                    raw[previous].is_empty() != never,
                    format!("footer {may} have leading blank line"),
                )
            }
            Check::BreakingChangeMarks => {
                let header = Part::Header.of(commit);
                let footer = Part::Footer.of(commit);
                header.or(footer)?;
                let marked = header.is_some_and(|header| MARKED_HEADER.is_match(header));
                let explained = footer.is_some_and(|footer| BREAKING_LINE.is_match(footer));
                (
                    (marked == explained) != never,
                    format!(
                        "breaking changes {must} have both an exclamation mark in the header and BREAKING CHANGE in the footer to identify a breaking change"
                    ),
                )
            }
            Check::ExclamationMark => (
                MARKED_HEADER.is_match(Part::Header.of(commit)?) != never,
                format!(
                    "subject {must} have an exclamation mark in the subject to identify a breaking change"
                ),
            ),
            Check::HeaderBreakingChange => {
                let hint = if never {
                    "; mark breaking changes with ! after the type or a BREAKING CHANGE footer"
                } else {
                    ""
                };
                (
                    BREAKING_HEADER.is_match(Part::Header.of(commit)?) != never,
                    format!("header {must} start with BREAKING CHANGE{hint}"),
                )
            }
            Check::HeaderTrim => {
                let header = Part::Header.of(commit)?;
                let problem = match (header.starts_with(is_space), header.ends_with(is_space)) {
                    (true, true) => "be surrounded by",
                    (true, false) => "start with",
                    (false, true) => "end with",
                    (false, false) => return None,
                };
                (false, format!("header must not {problem} whitespace"))
            }
            Check::ScopeDelimiterStyle(allowed) => {
                let scope = Part::Scope.of(commit)?;
                let all_allowed = DELIMITERS.find_iter(scope).all(|delimiter| {
                    let delimiter = delimiter.as_str();
                    let is_comma = delimiter.trim_matches(is_space) == ",";
                    let delimiter = if is_comma { "," } else { delimiter };
                    allowed.iter().any(|allowed| allowed == delimiter)
                });
                (
                    all_allowed != never,
                    format!("scope delimiters {must} be one of [{}]", allowed.join(", ")),
                )
            }
            Check::ScopeEnum {
                scopes,
                by_type,
                delimiters,
            } => {
                let scope = Part::Scope.of(commit)?;
                let for_type = commit
                    .kind
                    .as_ref()
                    .and_then(|kind| Some((kind, by_type.get(kind)?)));
                let allowed = for_type.map_or(scopes, |(_, scopes)| scopes);
                if allowed.is_empty() {
                    return None;
                }
                let is_listed = |scope: &str| allowed.iter().any(|allowed| allowed == scope);
                let parts = split_scope(scope, delimiters);
                let holds = if never {
                    !is_listed(scope) && !parts.into_iter().any(is_listed)
                } else {
                    is_listed(scope) || parts.into_iter().all(is_listed)
                };
                let suffix =
                    for_type.map_or(String::new(), |(kind, _)| format!(" for type {kind}"));
                (
                    holds,
                    format!("scope {must} be one of [{}]{suffix}", allowed.join(", ")),
                )
            }
            Check::SignedOffBy(prefix) => (
                last_paragraph(&commit.raw)
                    .iter()
                    .any(|line| line.starts_with(prefix.as_str()))
                    != never,
                format!("message {must} be signed off"),
            ),
            Check::TypeEnum(types) => {
                let kind = Part::Type.of(commit)?;
                (
                    types.iter().any(|allowed| allowed == kind) != never,
                    format!("type {must} be one of [{}]", types.join(", ")),
                )
            }
        })
    }
}

impl Part {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "header" => Self::Header,
            "type" => Self::Type,
            "scope" => Self::Scope,
            "subject" => Self::Subject,
            "body" => Self::Body,
            "footer" => Self::Footer,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Header => "header",
            Self::Type => "type",
            Self::Scope => "scope",
            Self::Subject => "subject",
            Self::Body => "body",
            Self::Footer => "footer",
        }
    }

    /// The text of this part, when the commit has any.
    fn of(self, commit: &Commit) -> Option<&str> {
        match self {
            Self::Header => &commit.header,
            Self::Type => &commit.kind,
            Self::Scope => &commit.scope,
            Self::Subject => &commit.subject,
            Self::Body => &commit.body,
            Self::Footer => &commit.footer,
        }
        .as_deref()
        .filter(|text| !text.is_empty())
    }
}

fn check_case(
    part: &str,
    never: bool,
    options: &[CaseOption],
    matches: impl Fn(&CaseOption) -> bool,
) -> (bool, String) {
    let matching: Vec<_> = options
        .iter()
        .filter(|option| matches(option) != option.never)
        .collect();
    let holds = matching.is_empty() == never;
    // A forbidden case names what matched; a required one lists every choice.
    let reported = if never && !holds {
        matching
    } else {
        options.iter().collect()
    };
    let names: Vec<_> = reported.iter().map(|option| option.name.as_str()).collect();
    let must = if never { "must not" } else { "must" };
    (holds, format!("{part} {must} be {}", names.join(", ")))
}

fn check_header_length(
    commit: &Commit,
    comparison: &str,
    limit: u64,
    accepts: impl Fn(u64) -> bool,
) -> (bool, String) {
    let current = commit.header.as_deref().map(|header| length(header) as u64);
    let shown = current.map_or("undefined".to_owned(), |length| length.to_string());
    (
        current.is_some_and(accepts),
        format!(
            "header must not be {comparison} than {limit} characters, current length is {shown}"
        ),
    )
}

/// `type(): subject`, whose empty parentheses do not count as a scope.
fn has_empty_scope(commit: &Commit) -> bool {
    let (Some(header), Some(kind), Some(subject)) = (&commit.header, &commit.kind, &commit.subject)
    else {
        return false;
    };
    commit.scope.is_none()
        && header.strip_suffix(subject.as_str()).is_some_and(|start| {
            let start = start.trim_end_matches(is_space);
            start.ends_with(&format!("{kind}():")) || start.ends_with(&format!("{kind}()!:"))
        })
}

/// Split on any delimiter. A comma may be followed by one space.
fn split_scope<'a>(scope: &'a str, delimiters: &[String]) -> Vec<&'a str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut position = 0;
    while position < scope.len() {
        let rest = &scope[position..];
        let matched = delimiters
            .iter()
            .find(|delimiter| rest.starts_with(delimiter.as_str()));
        if let Some(delimiter) = matched {
            parts.push(&scope[start..position]);
            position += delimiter.len();
            if delimiter == "," && scope[position..].starts_with(' ') {
                position += 1;
            }
            start = position;
        } else {
            position += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    parts.push(&scope[start..]);
    parts
}

/// The lines that can hold trailers, without comments and cherry-pick notes.
fn last_paragraph(message: &str) -> Vec<&str> {
    let mut paragraph: Vec<&str> = lines(message)
        .into_iter()
        .filter(|line| !line.starts_with('#') && !CHERRY_PICK.is_match(line.trim_matches(is_space)))
        .rev()
        .skip_while(|line| line.trim_matches(is_space).is_empty())
        .take_while(|line| !line.trim_matches(is_space).is_empty())
        .collect();
    paragraph.reverse();
    paragraph
}

enum CheckError {
    Unknown,
    Unsupported,
    Value(&'static str),
}

const DEFAULT_DELIMITERS: [&str; 3] = ["/", "\\", ","];

fn read_check(name: &str, value: Option<&Value>) -> Result<Check, CheckError> {
    let value = value.filter(|value| !value.is_null());
    let empty = Value::Array(Vec::new());
    let list = value.unwrap_or(&empty);
    Ok(match name {
        "body-leading-blank" => Check::BodyLeadingBlank,
        "breaking-change-exclamation-mark" => Check::BreakingChangeMarks,
        "footer-leading-blank" => Check::FooterLeadingBlank,
        "header-breaking-change" => Check::HeaderBreakingChange,
        "header-trim" => Check::HeaderTrim,
        "references-empty" | "trailer-exists" => return Err(CheckError::Unsupported),
        "scope-case" => {
            let cases = list.get("cases").unwrap_or(list);
            Check::ScopeCase(read_cases(cases)?, read_delimiters(list)?)
        }
        "scope-delimiter-style" => {
            let delimiters = read_names(list)?;
            Check::ScopeDelimiterStyle(or_default_delimiters(delimiters))
        }
        "scope-enum" => Check::ScopeEnum {
            scopes: match list {
                Value::Object(options) => options
                    .get("scopes")
                    .map(read_names)
                    .transpose()?
                    .unwrap_or_default(),
                _ => read_names(list)?,
            },
            by_type: match list.get("scopesByType") {
                None => BTreeMap::new(),
                Some(Value::Object(types)) => types
                    .iter()
                    .map(|(kind, scopes)| Ok((kind.clone(), read_names(scopes)?)))
                    .collect::<Result<_, CheckError>>()?,
                Some(_) => return Err(CheckError::Value("`scopesByType` to be an object")),
            },
            delimiters: read_delimiters(list)?,
        },
        "signed-off-by" => Check::SignedOffBy(read_text(value, "")?),
        "subject-exclamation-mark" => Check::ExclamationMark,
        "type-enum" => Check::TypeEnum(read_names(list)?),
        _ => return read_part_check(name, value, list),
    })
}

/// The rules that exist for several parts, such as `body-max-length`.
fn read_part_check(name: &str, value: Option<&Value>, list: &Value) -> Result<Check, CheckError> {
    let (part, kind) = name.split_once('-').ok_or(CheckError::Unknown)?;
    let part = Part::named(part).ok_or(CheckError::Unknown)?;
    let limit = || match value {
        None => Ok(0),
        Some(value) => value
            .as_u64()
            .ok_or(CheckError::Value("a whole number of characters")),
    };
    Ok(match (kind, part) {
        ("case", Part::Header | Part::Type | Part::Subject | Part::Body) => {
            Check::Case(part, read_cases(list)?)
        }
        ("empty", Part::Type | Part::Scope | Part::Subject | Part::Body | Part::Footer) => {
            Check::Empty(part)
        }
        ("full-stop", Part::Header | Part::Subject | Part::Body) => {
            Check::FullStop(part, read_text(value, ".")?)
        }
        ("max-length", _) => Check::MaxLength(part, limit()?),
        ("min-length", _) => Check::MinLength(part, limit()?),
        ("max-line-length", Part::Body | Part::Footer) => Check::MaxLineLength(part, limit()?),
        _ => return Err(CheckError::Unknown),
    })
}

fn read_text(value: Option<&Value>, default: &str) -> Result<String, CheckError> {
    match value {
        None => Ok(default.to_owned()),
        Some(Value::String(text)) => Ok(text.clone()),
        Some(_) => Err(CheckError::Value("text as its value")),
    }
}

fn read_names(value: &Value) -> Result<Vec<String>, CheckError> {
    value
        .as_array()
        .and_then(|names| {
            names
                .iter()
                .map(|name| name.as_str().map(str::to_owned))
                .collect()
        })
        .ok_or(CheckError::Value("a list of names"))
}

fn read_delimiters(options: &Value) -> Result<Vec<String>, CheckError> {
    let delimiters = match options.get("delimiters") {
        Some(delimiters) => read_names(delimiters)?,
        None => Vec::new(),
    };
    if delimiters.iter().any(String::is_empty) {
        return Err(CheckError::Value("delimiters that are not empty"));
    }
    Ok(or_default_delimiters(delimiters))
}

fn or_default_delimiters(delimiters: Vec<String>) -> Vec<String> {
    if delimiters.is_empty() {
        return DEFAULT_DELIMITERS.map(str::to_owned).to_vec();
    }
    delimiters
}

fn read_cases(value: &Value) -> Result<Vec<CaseOption>, CheckError> {
    const EXPECTED: CheckError =
        CheckError::Value("a case name, such as \"lower-case\", or a list");
    let options = match value {
        Value::Array(options) => options.iter().collect(),
        option => vec![option],
    };
    options
        .into_iter()
        .map(|option| {
            let name = option
                .as_str()
                .or_else(|| option.get("case")?.as_str())
                .ok_or(EXPECTED)?;
            Ok(CaseOption {
                name: name.to_owned(),
                case: Case::named(name).ok_or(EXPECTED)?,
                never: option.get("when").and_then(Value::as_str) == Some("never"),
            })
        })
        .collect()
}
