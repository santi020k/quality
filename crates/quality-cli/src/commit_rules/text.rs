//! Text helpers that follow JavaScript semantics, where Commitlint defines them.

/// JavaScript's `\s` as a pattern.
pub const SPACE: &str = r"[\t\n\x0B\x0C\r\x20\x{a0}\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}\x{feff}]";

/// JavaScript's `.` as a pattern.
pub const ANY: &str = r"[^\n\r\x{2028}\x{2029}]";

/// A character that JavaScript's `\s` and `trim` treat as whitespace.
pub fn is_space(character: char) -> bool {
    matches!(
        character,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// The length that JavaScript reports, in UTF-16 units.
pub fn length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Split on `\n` or `\r\n`. A lone `\r` stays part of its line.
pub fn lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<_> = text.split('\n').collect();
    let last = lines.len() - 1;
    for line in &mut lines[..last] {
        *line = line.strip_suffix('\r').unwrap_or(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_split_like_the_commitlint_pattern() {
        assert_eq!(lines("a\r\nb\n\nc\r"), ["a", "b", "", "c\r"]);
        assert_eq!(lines(""), [""]);
    }

    #[test]
    fn length_counts_utf16_units() {
        assert_eq!(length("añ🚀"), 4);
    }
}
