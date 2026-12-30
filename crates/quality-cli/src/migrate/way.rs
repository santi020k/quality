//! Replaces a deprecated alias of the bundled Way v1 policy in `extends` with its canonical name.
//!
//! `santi020k`, `santi020k@1` and `npm:@santi020k/way` load the same bundled snapshot as
//! `@santi020k/way@1`. Quality 5 warns about them and Quality 6 rejects them, so
//! `quality migrate --write` rewrites the one `extends` line. Only the value changes: its
//! quoting style and any comment stay, and the edited text must parse to the same YAML apart
//! from that value before anything is written.

use anyhow::Result;
use yaml_serde::Value;

use crate::extends::{CANONICAL_WAY, is_legacy_alias, reference};

/// What the conversion would do.
#[derive(Debug, PartialEq)]
pub(super) enum Outcome {
    /// `extends` does not name a deprecated alias.
    Absent,
    /// The converted text, and the alias it replaced.
    Converted { text: String, from: String },
    /// The alias, and why the line is left for a person.
    Manual { from: String, reason: String },
}

/// Guidance for replacing the alias by hand.
pub(super) fn manual_steps(from: &str) -> String {
    format!(
        "Replace `extends: {from}` with `extends: \"{CANONICAL_WAY}\"`, which loads the same bundled Way v1 policy. Quote the value: YAML does not allow a plain value that starts with `@`."
    )
}

/// Plans the conversion of quality.yml text. An error means the text is not YAML.
pub(super) fn convert(text: &str) -> Result<Outcome> {
    let original: Value = yaml_serde::from_str(text)?;
    // An `extends` that is not one name is reported by the configuration check.
    let Ok(Some(from)) = reference(&original) else {
        return Ok(Outcome::Absent);
    };
    if !is_legacy_alias(&from) {
        return Ok(Outcome::Absent);
    }
    let Some(edited) = edit(text) else {
        return Ok(Outcome::Manual {
            from,
            reason: "`extends` uses a layout that cannot be edited safely (flow style, tabs, a value on another line, anchors or tags)".to_owned(),
        });
    };
    if !equivalent(&original, &edited) {
        return Ok(Outcome::Manual {
            from,
            reason: "replacing the name would change more than `extends`".to_owned(),
        });
    }
    Ok(Outcome::Converted { text: edited, from })
}

/// Whether `edited` is `original` with only `extends` set to the canonical name.
fn equivalent(original: &Value, edited: &str) -> bool {
    let Ok(mut parsed) = yaml_serde::from_str::<Value>(edited) else {
        return false;
    };
    let mut expected = original.clone();
    let (Some(expected_map), Some(parsed_map)) =
        (expected.as_mapping_mut(), parsed.as_mapping_mut())
    else {
        return false;
    };
    let canonical = parsed_map.remove("extends");
    expected_map.remove("extends");
    canonical.as_ref().and_then(Value::as_str) == Some(CANONICAL_WAY) && expected == parsed
}

/// The text with the value of the one top-level block-style `extends:` line replaced.
fn edit(text: &str) -> Option<String> {
    if text.contains(['\t', '\r']) {
        return None;
    }
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    let mut found = (0..lines.len()).filter(|&index| {
        let line = &lines[index];
        // Only a top-level key; flow mappings and nested keys are left alone.
        line.strip_prefix("extends")
            .is_some_and(|rest| rest.starts_with(':'))
    });
    let index = found.next()?;
    if found.next().is_some() {
        return None;
    }
    let rest = &lines[index]["extends:".len()..];
    if !rest.starts_with(' ') {
        return None;
    }
    let value = rest.trim_start();
    let (quote, end) = match value.chars().next()? {
        quote @ ('\'' | '"') => (Some(quote), value[1..].find(quote)? + 2),
        // Anchors, tags, aliases, block scalars and flow collections are left for a person.
        '&' | '!' | '*' | '|' | '>' | '[' | '{' | '#' => return None,
        _ => (None, value.find(" #").unwrap_or(value.len())),
    };
    let token = &value[..end];
    let tail = &value[end..];
    // Nothing but whitespace and an optional comment may follow the value.
    let tail_trimmed = tail.trim_start();
    if !(tail_trimmed.is_empty() || (tail_trimmed.starts_with('#') && tail.starts_with(' '))) {
        return None;
    }
    // Escapes in double quotes would need YAML's own rules; the aliases never need them.
    if token.contains('\\') || token.trim_end().contains(' ') {
        return None;
    }
    let replacement = match quote {
        Some('\'') => format!("'{CANONICAL_WAY}'"),
        _ => format!("\"{CANONICAL_WAY}\""),
    };
    let prefix_len = lines[index].len() - value.len();
    let prefix = lines[index][..prefix_len].to_owned();
    let tail = if quote.is_none() {
        // A plain value may carry trailing spaces before its comment.
        value[token.trim_end().len()..].to_owned()
    } else {
        tail.to_owned()
    };
    lines[index] = format!("{prefix}{replacement}{tail}");
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn converted(text: &str) -> String {
        match convert(text).unwrap() {
            Outcome::Converted { text, .. } => text,
            other => panic!("expected a conversion of {text:?}, got {other:?}"),
        }
    }

    #[test]
    fn replaces_each_alias_and_keeps_quotes_and_comments() {
        assert_eq!(
            converted("version: 1\n# Shared policy\nextends: santi020k # the Way\ntools: {}\n"),
            "version: 1\n# Shared policy\nextends: \"@santi020k/way@1\" # the Way\ntools: {}\n"
        );
        assert_eq!(
            converted("version: 1\nextends: 'santi020k@1'\n"),
            "version: 1\nextends: '@santi020k/way@1'\n"
        );
        assert_eq!(
            converted("extends: \"npm:@santi020k/way\"   # pinned\nversion: 1"),
            "extends: \"@santi020k/way@1\"   # pinned\nversion: 1"
        );
        let text = converted("version: 1\nextends: santi020k\n");
        // A converted file has nothing left to convert.
        assert_eq!(convert(&text).unwrap(), Outcome::Absent);
    }

    #[test]
    fn leaves_canonical_names_and_other_presets_alone() {
        for text in [
            "version: 1\n",
            "version: 1\nextends: '@santi020k/way'\n",
            "version: 1\nextends: \"@santi020k/way@1\"\n",
            "version: 1\nextends: team\n",
            "version: 1\nextends: npm:@team/quality\n",
            "version: 1\nextends: 7\n",
        ] {
            assert_eq!(convert(text).unwrap(), Outcome::Absent, "{text}");
        }
        assert!(convert("version: [\n").is_err());
    }

    #[test]
    fn leaves_unsafe_layouts_for_a_person() {
        for text in [
            "{version: 1, extends: santi020k}\n",
            "version: 1\nextends:\n  santi020k\n",
            "version: 1\nextends: &way santi020k\n",
            "version: 1\nextends: !!str santi020k\n",
            "version: 1\nextends: \"santi\\u0030\\u0032\\u0030k\"\n",
        ] {
            assert!(
                matches!(convert(text).unwrap(), Outcome::Manual { .. }),
                "{text}"
            );
        }
        assert!(manual_steps("santi020k").contains("\"@santi020k/way@1\""));
    }
}
