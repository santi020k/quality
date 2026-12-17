use std::sync::LazyLock;

use regex::Regex;

use super::text::{ANY, SPACE, is_space};

/// The messages that Git and hosting services write themselves.
static GENERATED: LazyLock<Regex> = LazyLock::new(|| {
    let patterns = [
        "Merge pull request".to_owned(),
        format!(r"(?:Merge {ANY}*? into {ANY}*?|Merge branch {ANY}*?)(?:\r?\n|$)"),
        format!(r"Merge tag {ANY}*?(?:\r?\n|$)"),
        "[Rr]evert ".to_owned(),
        "[Rr]eapply ".to_owned(),
        "(?:amend|fixup|squash)!".to_owned(),
        format!("Merged {ANY}*?(?:in|into) "),
        format!("Merged PR {ANY}*: "),
        "Merge remote-tracking branch".to_owned(),
        "Automatic merge".to_owned(),
        format!("Auto-merged {ANY}*? into "),
    ];
    Regex::new(&format!("^(?:{})", patterns.join("|"))).expect("valid pattern")
});
static CHORE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^chore(?:\([^)]+\))?:").expect("valid pattern"));
static SKIP_BRACKETS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?i)\[(?:skip|ci)(?:-|{SPACE})(?:ci|skip)\]")).expect("valid pattern")
});
static SKIP_PARENTHESES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?i)\((?:skip|ci)(?:-|{SPACE})(?:ci|skip)\)")).expect("valid pattern")
});
static VERSION: LazyLock<Regex> = LazyLock::new(|| {
    let number = "(0|[1-9][0-9]*)";
    let identifier = "(?:0|[1-9][0-9]*|[0-9]*[a-zA-Z-][a-zA-Z0-9-]*)";
    Regex::new(&format!(
        r"^v?{number}\.{number}\.{number}(?:-{identifier}(?:\.{identifier})*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$"
    ))
    .expect("valid pattern")
});

const LARGEST_VERSION_NUMBER: u64 = 9_007_199_254_740_991;

pub fn is_ignored(message: &str) -> bool {
    let message = message.trim_end_matches(is_space);
    GENERATED.is_match(message) || is_release(message)
}

/// A bare version, such as `1.2.3` or `chore(release): v1.2.3 [skip ci]`.
fn is_release(message: &str) -> bool {
    let header = message.split('\n').next().unwrap_or_default();
    let header = CHORE.replace(header, "");
    let header = SKIP_BRACKETS.replace(&header, "");
    let header = SKIP_PARENTHESES.replace(&header, "");
    let version = header.trim_matches(is_space);
    version.len() <= 256
        && VERSION.captures(version).is_some_and(|parts| {
            (1..=3).all(|index| {
                parts[index]
                    .parse::<u64>()
                    .is_ok_and(|number| number <= LARGEST_VERSION_NUMBER)
            })
        })
}
