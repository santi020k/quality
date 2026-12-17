//! Letter cases as Commitlint defines them, through lodash-compatible word splitting.

use std::sync::LazyLock;

use regex::Regex;

use super::text::is_space;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Case {
    Camel,
    Kebab,
    Lower,
    Pascal,
    Sentence,
    Snake,
    Start,
    Upper,
}

impl Case {
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "camel-case" => Self::Camel,
            "kebab-case" => Self::Kebab,
            "lower-case" | "lowercase" | "lowerCase" => Self::Lower,
            "pascal-case" => Self::Pascal,
            "sentence-case" | "sentencecase" => Self::Sentence,
            "snake-case" => Self::Snake,
            "start-case" => Self::Start,
            "upper-case" | "uppercase" => Self::Upper,
            _ => return None,
        })
    }

    /// Whether the text is already in this case. Quoted names are not considered,
    /// and text that starts with a number has no case.
    pub fn matches(self, text: &str) -> bool {
        let unquoted = remove_quoted(text);
        let input = unquoted.trim_matches(is_space);
        let expected = self.convert(input);
        expected.is_empty()
            || expected.starts_with(|first: char| first.is_ascii_digit())
            || expected == input
    }

    fn convert(self, text: &str) -> String {
        match self {
            Self::Camel => camel(text),
            Self::Kebab => lowercase_words(text).join("-"),
            Self::Lower => text.to_lowercase(),
            Self::Pascal => upper_first(&camel(text)),
            Self::Sentence => upper_first(text),
            Self::Snake => lowercase_words(text).join("_"),
            Self::Start => words(&plain(text))
                .iter()
                .map(|word| {
                    let (first, rest) = split_first(word);
                    first.to_uppercase() + rest
                })
                .collect::<Vec<_>>()
                .join(" "),
            Self::Upper => text.to_uppercase(),
        }
    }
}

static WORD_CHARACTER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}\p{M}\p{N}]").expect("valid pattern"));

/// Drop `code`, "text" and 'text'. An apostrophe inside a word quotes nothing.
fn remove_quoted(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut previous = None;
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        if let Some(end) = quoted_length(rest, first, previous) {
            previous = rest[..end].chars().next_back();
            rest = &rest[end..];
            continue;
        }
        kept.push(first);
        previous = Some(first);
        rest = &rest[first.len_utf8()..];
    }
    kept
}

fn quoted_length(text: &str, quote: char, previous: Option<char>) -> Option<usize> {
    let is_word = |character: char| WORD_CHARACTER.is_match(character.encode_utf8(&mut [0; 4]));
    let is_apostrophe = quote == '\'';
    if !matches!(quote, '`' | '"' | '\'') || (is_apostrophe && previous.is_some_and(is_word)) {
        return None;
    }
    for (index, character) in text.char_indices().skip(1) {
        if matches!(character, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
            return None;
        }
        let end = index + character.len_utf8();
        if character == quote && !(is_apostrophe && text[end..].chars().next().is_some_and(is_word))
        {
            return Some(end);
        }
    }
    None
}

fn split_first(text: &str) -> (&str, &str) {
    text.split_at(text.chars().next().map_or(0, char::len_utf8))
}

/// JavaScript changes the first UTF-16 unit, which leaves astral letters alone.
fn upper_first(text: &str) -> String {
    let (first, rest) = split_first(text);
    if first.len() == 4 {
        return text.to_owned();
    }
    first.to_uppercase() + rest
}

fn camel(text: &str) -> String {
    let words = words(&plain(text));
    let Some((first, rest)) = words.split_first() else {
        return String::new();
    };
    rest.iter().fold(first.to_lowercase(), |mut text, word| {
        let (initial, tail) = split_first(word);
        text.push_str(&upper_first(initial));
        text.push_str(&tail.to_lowercase());
        text
    })
}

fn lowercase_words(text: &str) -> Vec<String> {
    words(&plain(text))
        .iter()
        .map(|word| word.to_lowercase())
        .collect()
}

/// The unaccented form of each letter from U+00C0 to U+017F.
#[rustfmt::skip]
const UNACCENTED: [&str; 192] = [
    "A", "A", "A", "A", "A", "A", "Ae", "C",
    "E", "E", "E", "E", "I", "I", "I", "I",
    "D", "N", "O", "O", "O", "O", "O", "×",
    "O", "U", "U", "U", "U", "Y", "Th", "ss",
    "a", "a", "a", "a", "a", "a", "ae", "c",
    "e", "e", "e", "e", "i", "i", "i", "i",
    "d", "n", "o", "o", "o", "o", "o", "÷",
    "o", "u", "u", "u", "u", "y", "th", "y",
    "A", "a", "A", "a", "A", "a", "C", "c",
    "C", "c", "C", "c", "C", "c", "D", "d",
    "D", "d", "E", "e", "E", "e", "E", "e",
    "E", "e", "E", "e", "G", "g", "G", "g",
    "G", "g", "G", "g", "H", "h", "H", "h",
    "I", "i", "I", "i", "I", "i", "I", "i",
    "I", "i", "IJ", "ij", "J", "j", "K", "k",
    "k", "L", "l", "L", "l", "L", "l", "L",
    "l", "L", "l", "N", "n", "N", "n", "N",
    "n", "'n", "N", "n", "O", "o", "O", "o",
    "O", "o", "Oe", "oe", "R", "r", "R", "r",
    "R", "r", "S", "s", "S", "s", "S", "s",
    "S", "s", "T", "t", "T", "t", "T", "t",
    "U", "u", "U", "u", "U", "u", "U", "u",
    "U", "u", "U", "u", "W", "w", "Y", "y",
    "Y", "Z", "z", "Z", "z", "Z", "z", "s",
];

fn is_combining(character: char) -> bool {
    matches!(character, '\u{300}'..='\u{36f}' | '\u{fe20}'..='\u{fe2f}' | '\u{20d0}'..='\u{20ff}')
}

/// Remove accents and apostrophes before splitting words.
fn plain(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\u{c0}'..='\u{17f}' => plain.push_str(UNACCENTED[character as usize - 0xc0]),
            _ if is_combining(character) => {}
            _ => plain.push(character),
        }
    }
    plain.retain(|character| !matches!(character, '\'' | '\u{2019}'));
    plain
}

fn is_lower(character: char) -> bool {
    matches!(character, 'a'..='z' | '\u{df}'..='\u{f6}' | '\u{f8}'..='\u{ff}')
}

fn is_upper(character: char) -> bool {
    matches!(character, 'A'..='Z' | '\u{c0}'..='\u{d6}' | '\u{d8}'..='\u{de}')
}

fn is_break(character: char) -> bool {
    matches!(
        character,
        '\u{ac}' | '\u{b1}' | '\u{d7}' | '\u{f7}' | '\0'..='/' | ':'..='@' | '['..='`' | '{'..='\u{bf}'
            | '\u{2000}'..='\u{206f}' | '\u{180e}'
    ) || is_space(character)
}

fn is_dingbat(character: char) -> bool {
    matches!(character, '\u{2700}'..='\u{27bf}')
}

fn is_astral(character: char) -> bool {
    character.len_utf16() == 2
}

/// A letter of a script without the cases above.
fn is_other(character: char) -> bool {
    !(is_astral(character)
        || is_break(character)
        || character.is_ascii_digit()
        || is_dingbat(character)
        || is_lower(character)
        || is_upper(character))
}

static COMPLEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("[a-z][A-Z]|[A-Z]{2}[a-z]|[0-9][a-zA-Z]|[a-zA-Z][0-9]|[^a-zA-Z0-9 ]")
        .expect("valid pattern")
});

fn words(text: &str) -> Vec<String> {
    if !COMPLEX.is_match(text) {
        return text
            .split(' ')
            .filter(|word| !word.is_empty())
            .map(str::to_owned)
            .collect();
    }
    let characters: Vec<_> = text.chars().collect();
    let mut words = Vec::new();
    let mut start = 0;
    while start < characters.len() {
        let length = word_length(&characters[start..]);
        if length > 0 {
            words.push(characters[start..start + length].iter().collect());
        }
        start += length.max(1);
    }
    words
}

/// The length of the word at the start of the text, or zero.
fn word_length(text: &[char]) -> usize {
    let run = |from: usize, accept: &dyn Fn(char) -> bool| {
        text[from..]
            .iter()
            .take_while(|next| accept(**next))
            .count()
    };
    let at = |index: usize, accept: &dyn Fn(char) -> bool| {
        text.get(index).is_some_and(|next| accept(*next))
    };
    let initial = usize::from(is_upper(text[0]));

    // Capitalized or lowercase word that ends at a boundary.
    let lower = run(initial, &is_lower);
    let end = initial + lower;
    if lower > 0 && (end == text.len() || at(end, &is_break) || at(end, &is_upper)) {
        return end;
    }
    // Acronym, without the capital that starts the next word.
    let lower_or_other = |next| is_lower(next) || is_other(next);
    let acronym = run(0, &|next| is_upper(next) || is_other(next));
    for end in (1..=acronym).rev() {
        if end == text.len()
            || at(end, &is_break)
            || (at(end, &is_upper) && at(end + 1, &lower_or_other))
        {
            return end;
        }
    }
    let mixed = run(initial, &lower_or_other);
    if mixed > 0 {
        return initial + mixed;
    }
    let upper = run(0, &is_upper);
    if upper > 0 {
        return upper;
    }
    let digits = run(0, &|next| next.is_ascii_digit());
    if digits > 0 {
        return digits + ordinal_length(text[digits - 1], &text[digits..]);
    }
    emoji_length(text)
}

/// The `st` of `1st`, when the suffix ends the word or changes case.
fn ordinal_length(digit: char, rest: &[char]) -> usize {
    let suffix = match digit {
        '1' => ['s', 't'],
        '2' => ['n', 'd'],
        '3' => ['r', 'd'],
        _ => ['t', 'h'],
    };
    let ends = |same_case: fn(&char) -> bool| {
        rest.get(2)
            .is_none_or(|next| !next.is_ascii_digit() && !same_case(next))
    };
    let is_ordinal = (rest.starts_with(&suffix) && ends(char::is_ascii_lowercase))
        || (rest.starts_with(&suffix.map(|letter| letter.to_ascii_uppercase()))
            && ends(char::is_ascii_uppercase));
    if is_ordinal { 2 } else { 0 }
}

fn emoji_length(text: &[char]) -> usize {
    let is_regional = |next: &char| matches!(next, '\u{1f1e6}'..='\u{1f1ff}');
    let modifiers = |mut end: usize| {
        if matches!(text.get(end), Some('\u{fe0e}' | '\u{fe0f}')) {
            end += 1;
        }
        if text
            .get(end)
            .is_some_and(|next| is_combining(*next) || matches!(next, '\u{1f3fb}'..='\u{1f3ff}'))
        {
            end += 1;
        }
        end
    };
    let symbol = |start: usize| {
        let pair = text.get(start..start + 2);
        1 + usize::from(pair.is_some_and(|pair| pair.iter().all(is_regional)))
    };
    if !is_dingbat(text[0]) && !is_astral(text[0]) {
        return 0;
    }
    let mut end = modifiers(symbol(0));
    while text.get(end) == Some(&'\u{200d}') && end + 1 < text.len() {
        end = modifiers(end + 1 + symbol(end + 1));
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_words_like_lodash() {
        assert_eq!(
            words("fooBARBaz 2nd 12th4 x_y"),
            ["foo", "BAR", "Baz", "2nd", "12", "th", "4", "x", "y"]
        );
        assert_eq!(words("plain text"), ["plain", "text"]);
        assert_eq!(words("ship 🚀 it"), ["ship", "🚀", "it"]);
    }

    #[test]
    fn ignores_quoted_names_but_not_apostrophes() {
        assert_eq!(
            remove_quoted("use `ESLint` and \"B\" or 'C'"),
            "use  and  or "
        );
        assert_eq!(remove_quoted("don't say it's"), "don't say it's");
        assert!(!Case::Sentence.matches("add ESLint"));
        assert!(Case::Sentence.matches("Add ESLint"));
    }
}
