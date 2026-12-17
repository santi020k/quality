//! The parts of `conventional-commits-parser` that decide what each rule sees.

use std::sync::LazyLock;

use regex::Regex;

use crate::text::{ANY, SPACE, lines};

/// Which header and note syntax a configuration reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Syntax {
    /// `@commitlint/config-conventional`, which accepts `type(scope)!: subject`.
    Conventional,
    /// Commitlint's own default, used when a configuration extends nothing.
    Angular,
}

#[derive(Debug, Default)]
pub struct Commit {
    pub raw: String,
    pub header: Option<String>,
    pub body: Option<String>,
    pub footer: Option<String>,
    pub kind: Option<String>,
    pub scope: Option<String>,
    pub subject: Option<String>,
}

const ASCII_TYPE: &str = "[A-Za-z0-9_]*";
const UNICODE_TYPE: &str = r"[\p{L}\p{M}\p{N}_]*";

struct HeaderPatterns {
    breaking: Regex,
    conventional: Regex,
    angular: Regex,
}

impl HeaderPatterns {
    fn new(kind: &str) -> Self {
        let pattern = |mark: &str| {
            Regex::new(&format!(r"^({kind})(?:\(({ANY}*)\))?{mark}: ({ANY}*)$"))
                .expect("valid pattern")
        };
        Self {
            breaking: pattern("!"),
            conventional: pattern("!?"),
            angular: pattern(""),
        }
    }

    fn apply(&self, syntax: Syntax, header: &str, commit: &mut Commit) {
        let captures = match syntax {
            Syntax::Conventional => self
                .breaking
                .captures(header)
                .or_else(|| self.conventional.captures(header)),
            Syntax::Angular => self.angular.captures(header),
        };
        let Some(captures) = captures else { return };
        let part = |index| {
            captures
                .get(index)
                .map(|part| part.as_str().to_owned())
                .filter(|part| !part.is_empty())
        };
        commit.kind = part(1);
        commit.scope = part(2);
        commit.subject = part(3);
    }
}

static HEADER: LazyLock<HeaderPatterns> = LazyLock::new(|| HeaderPatterns::new(ASCII_TYPE));
static UNICODE_HEADER: LazyLock<HeaderPatterns> =
    LazyLock::new(|| HeaderPatterns::new(UNICODE_TYPE));
static CONVENTIONAL_NOTE: LazyLock<Regex> = LazyLock::new(|| note_pattern("BREAKING[ -]CHANGE"));
static ANGULAR_NOTE: LazyLock<Regex> = LazyLock::new(|| note_pattern("BREAKING CHANGE"));
static FOOTER_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        "^(?:(?i-u:BREAKING CHANGE)|[A-Za-z0-9_-]+)(?::{SPACE}+|{SPACE}+#){ANY}"
    ))
    .expect("valid pattern")
});
static SIGNATURE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^{SPACE}*gpg:")).expect("valid pattern"));

fn note_pattern(keyword: &str) -> Regex {
    Regex::new(&format!(r"^(?:\*{SPACE}+)?(?i-u:{keyword}):")).expect("valid pattern")
}

fn trim_newlines(text: &str) -> &str {
    text.trim_matches(['\r', '\n'])
}

/// An empty section is replaced rather than extended, as in the original parser.
fn append(section: &mut Option<String>, line: &str) {
    match section {
        Some(text) if !text.is_empty() => {
            text.push('\n');
            text.push_str(line);
        }
        _ => *section = Some(line.to_owned()),
    }
}

pub fn parse(message: &str, syntax: Syntax) -> Commit {
    let mut commit = Commit {
        raw: message.to_owned(),
        ..Commit::default()
    };
    let mut remaining = lines(trim_newlines(message))
        .into_iter()
        .filter(|line| !SIGNATURE.is_match(line));

    if let Some(header) = remaining.next().filter(|header| !header.is_empty()) {
        HEADER.apply(syntax, header, &mut commit);
        if commit.kind.is_none() && !header.is_ascii() {
            UNICODE_HEADER.apply(syntax, header, &mut commit);
        }
        commit.header = Some(header.to_owned());
    }

    let note = match syntax {
        Syntax::Conventional => &*CONVENTIONAL_NOTE,
        Syntax::Angular => &*ANGULAR_NOTE,
    };
    // Everything after the first note or trailer belongs to the footer.
    let mut in_body = true;
    for line in remaining {
        in_body = in_body && !note.is_match(line) && !FOOTER_TOKEN.is_match(line);
        append(
            if in_body {
                &mut commit.body
            } else {
                &mut commit.footer
            },
            line,
        );
    }
    for text in [&mut commit.body, &mut commit.footer].into_iter().flatten() {
        *text = trim_newlines(text).to_owned();
    }
    commit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_header_body_and_footer() {
        let commit = parse(
            "feat(cli)!: add a check\n\nWhy it matters.\n\nCloses: #12\nmore",
            Syntax::Conventional,
        );
        assert_eq!(commit.kind.as_deref(), Some("feat"));
        assert_eq!(commit.scope.as_deref(), Some("cli"));
        assert_eq!(commit.subject.as_deref(), Some("add a check"));
        assert_eq!(commit.body.as_deref(), Some("Why it matters."));
        assert_eq!(commit.footer.as_deref(), Some("Closes: #12\nmore"));
    }

    #[test]
    fn the_default_syntax_has_no_breaking_mark() {
        assert!(parse("feat!: x", Syntax::Angular).kind.is_none());
    }
}
