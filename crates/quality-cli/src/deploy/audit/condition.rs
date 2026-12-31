//! Prove that two steps of one job can never both run. Only a flat `&&` chain of
//! `==` or `!=` between a stable GitHub context and a plain single-quoted literal,
//! and literal `false`, is understood. Parentheses or `||` outside quotes make the
//! whole condition unknown, and any other operand adds no constraint, so an
//! unfamiliar condition can never hide a step from the audit.
use serde_json::Value;

/// Contexts that hold one string, or nothing, for the whole job.
const CONTEXTS: &[&str] = &[
    "github.event_name",
    "github.event.action",
    "github.ref",
    "github.ref_name",
    "github.ref_type",
    "github.base_ref",
    "github.head_ref",
    "github.repository",
    "runner.os",
];

pub(super) enum Guard<'a> {
    Never,
    /// A flat `&&` chain, or an empty string when nothing is known.
    When(&'a str),
}

struct Atom<'a> {
    context: &'static str,
    equal: bool,
    literal: &'a str,
}

pub(super) fn guard(step: &Value) -> Guard<'_> {
    let expr = match &step["if"] {
        Value::Bool(false) => return Guard::Never,
        Value::String(text) => expression(text.trim()).filter(|expr| flat(expr)),
        _ => None,
    }
    .unwrap_or("");
    if parts(expr).any(|part| part == "false") {
        Guard::Never
    } else {
        Guard::When(expr)
    }
}

/// Whether no run can satisfy both guards.
pub(super) fn exclusive(a: &Guard<'_>, b: &Guard<'_>) -> bool {
    let (Guard::When(a), Guard::When(b)) = (a, b) else {
        return true;
    };
    parts(a).filter_map(atom).any(|x| {
        parts(b).filter_map(atom).any(|y| {
            // GitHub compares strings without regard to case.
            let same = x.literal.eq_ignore_ascii_case(y.literal);
            x.context == y.context
                && match (x.equal, y.equal) {
                    (true, true) => !same,
                    (true, false) | (false, true) => same,
                    (false, false) => false,
                }
        })
    })
}

/// The expression inside an optional `${{ }}` wrapper.
fn expression(text: &str) -> Option<&str> {
    let inner = text
        .strip_prefix("${{")
        .and_then(|t| t.strip_suffix("}}"))
        .unwrap_or(text);
    (!inner.contains("${{") && !inner.contains("}}")).then_some(inner)
}

/// Quotes are balanced and no grouping or `||` appears outside them.
fn flat(expr: &str) -> bool {
    let mut quoted = false;
    for byte in expr.bytes() {
        match byte {
            b'\'' => quoted = !quoted,
            b'(' | b')' | b'|' if !quoted => return false,
            _ => {}
        }
    }
    !quoted
}

/// The trimmed operands between `&&` operators outside quotes. Every split point
/// is an ASCII byte, so slicing stays on UTF-8 boundaries.
fn parts(expr: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(expr);
    std::iter::from_fn(move || {
        let text = rest?;
        let bytes = text.as_bytes();
        let mut quoted = false;
        for (index, &byte) in bytes.iter().enumerate() {
            match byte {
                b'\'' => quoted = !quoted,
                b'&' if !quoted && bytes.get(index + 1) == Some(&b'&') => {
                    rest = Some(&text[index + 2..]);
                    return Some(text[..index].trim());
                }
                _ => {}
            }
        }
        rest = None;
        Some(text.trim())
    })
}

// Both operands must match in full. Neither permits embedded operators.
fn atom(part: &str) -> Option<Atom<'_>> {
    let (left, right, equal) = if let Some((left, right)) = part.split_once("==") {
        (left.trim(), right.trim(), true)
    } else {
        let (left, right) = part.split_once("!=")?;
        (left.trim(), right.trim(), false)
    };
    let (context, literal) = match (context(left), literal(right)) {
        (Some(context), Some(literal)) => (context, literal),
        _ => (context(right)?, literal(left)?),
    };
    Some(Atom {
        context,
        equal,
        literal,
    })
}

fn context(text: &str) -> Option<&'static str> {
    CONTEXTS
        .iter()
        .copied()
        .find(|name| name.eq_ignore_ascii_case(text))
}

/// A literal that starts with a letter, so GitHub never coerces it to a number.
fn literal(text: &str) -> Option<&str> {
    let inner = text.strip_prefix('\'')?.strip_suffix('\'')?;
    let mut chars = inner.chars();
    let plain = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-'));
    plain.then_some(inner)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{exclusive, guard};

    fn apart(a: &Value, b: &Value) -> bool {
        exclusive(&guard(&json!({ "if": a })), &guard(&json!({ "if": b })))
    }

    #[test]
    fn proves_simple_contradictions() {
        for (a, b) in [
            (
                json!("github.event_name == 'pull_request'"),
                json!("github.event_name == 'push'"),
            ),
            (
                json!("${{ github.event_name == 'push' }}"),
                json!("github.event_name != 'push'"),
            ),
            (
                json!("'push' == github.EVENT_NAME"),
                json!("github.event_name != 'Push'"),
            ),
            (
                json!("github.ref == 'refs/heads/main' && runner.os == 'Linux'"),
                json!("github.ref == 'refs/tags/v1'"),
            ),
            (
                json!("github.event_name == 'a || b' && github.ref == 'refs/heads/main'"),
                json!("github.ref == 'refs/heads/next'"),
            ),
            (
                json!("github.head_ref == 'ñ&&é' && github.event_name == 'push'"),
                json!("github.event_name == 'pull_request'"),
            ),
            (json!(false), Value::Null),
            (json!("${{ false }}"), Value::Null),
            (json!("false && github.event_name == 'push'"), Value::Null),
        ] {
            assert!(apart(&a, &b), "{a} / {b}");
        }
    }

    #[test]
    fn keeps_anything_unproven() {
        let deep = format!(
            "{}github.ref == 'a'{}",
            "(".repeat(100_000),
            ")".repeat(100_000)
        );
        for (a, b) in [
            (json!("github.event_name == 'push'"), Value::Null),
            (
                json!("github.event_name == 'push'"),
                json!("github.event_name == 'PUSH'"),
            ),
            (
                json!("github.event_name != 'push'"),
                json!("github.event_name != 'pull_request'"),
            ),
            (
                json!("github.event_name == 'push' || github.event_name == 'release'"),
                json!("github.event_name == 'push'"),
            ),
            (
                json!("github.event_name == 'pull_request'"),
                json!("github.event_name == 'push' || always()"),
            ),
            (
                json!("github.event_name == 'a && b' || github.ref == 'refs/heads/main'"),
                json!("github.ref == 'refs/heads/next'"),
            ),
            (
                json!("github.ref == 'refs/heads/main' && (false || always())"),
                json!("github.ref == 'refs/heads/next'"),
            ),
            (
                json!("success() && github.ref == 'refs/heads/main'"),
                json!("github.ref == 'refs/heads/next'"),
            ),
            (json!(deep), json!("github.ref == 'b'")),
            (json!("github.ref == 'é"), json!("github.ref == 'b'")),
            (
                json!("startsWith(github.ref, 'refs/tags/')"),
                json!("github.ref == 'refs/heads/main'"),
            ),
            (
                json!("env.EVENT == 'pull_request'"),
                json!("env.EVENT == 'push'"),
            ),
            (
                json!("steps.a.outputs.kind == 'a'"),
                json!("steps.a.outputs.kind == 'b'"),
            ),
            (
                json!("github.event_name == env.KIND"),
                json!("github.event_name == 'push'"),
            ),
            (
                json!("github.event_name === 'a'"),
                json!("github.event_name == 'push'"),
            ),
            (
                json!("github.ref_name == '1.0'"),
                json!("github.ref_name == '1.00'"),
            ),
            (
                json!("github.event_name == 'a && b'"),
                json!("github.event_name == 'push'"),
            ),
            (
                json!("github.event_name == \"pull_request\""),
                json!("github.event_name == 'push'"),
            ),
            (
                json!("${{ github.event_name }} == 'pull_request'"),
                json!("github.event_name == 'push'"),
            ),
            (
                json!("!(github.event_name == 'pull_request')"),
                json!("github.event_name == 'pull_request'"),
            ),
            (json!("False"), Value::Null),
            (json!(true), json!("github.event_name == 'push'")),
        ] {
            assert!(!apart(&a, &b), "{a} / {b}");
        }
    }
}
