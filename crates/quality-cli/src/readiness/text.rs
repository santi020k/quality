//! Display helpers. Evidence is untrusted, so terminal output never carries its control characters.

const MAX_CHARS: usize = 400;

/// Replaces control and bidirectional-override characters and caps the length.
pub(super) fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(MAX_CHARS));
    for (index, character) in text.chars().enumerate() {
        if index == MAX_CHARS {
            out.push('…');
            break;
        }
        let unsafe_character = character.is_control()
            || ('\u{202a}'..='\u{202e}').contains(&character)
            || ('\u{2066}'..='\u{2069}').contains(&character);
        out.push(if unsafe_character { ' ' } else { character });
    }
    out
}

/// Shows argv the way a POSIX shell would read it. Only for display: nothing here runs it.
pub(super) fn display_command(argv: &[String]) -> String {
    argv.iter()
        .map(|argument| quote(&clean(argument)))
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote(argument: &str) -> String {
    let plain = !argument.is_empty()
        && argument
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_./:=@%+,".contains(character));
    if plain {
        argument.to_owned()
    } else {
        format!("'{}'", argument.replace('\'', r"'\''"))
    }
}

pub(super) fn short_sha(revision: &str) -> &str {
    revision.get(..12).unwrap_or(revision)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_removes_control_and_bidirectional_characters() {
        assert_eq!(clean("a\u{1b}[0mb\nc\u{202e}d"), "a [0mb c d");
        assert_eq!(clean(&"x".repeat(500)).chars().count(), MAX_CHARS + 1);
    }

    #[test]
    fn commands_are_quoted_for_display() {
        let argv = ["cargo", "test", "--locked", "a b", "it's", ""].map(str::to_owned);
        assert_eq!(
            display_command(&argv),
            r"cargo test --locked 'a b' 'it'\''s' ''"
        );
        assert_eq!(display_command(&["$(rm)".to_owned()]), "'$(rm)'");
    }

    #[test]
    fn short_sha_keeps_twelve_characters() {
        assert_eq!(short_sha("0123456789abcdef"), "0123456789ab");
        assert_eq!(short_sha("abc"), "abc");
    }
}
