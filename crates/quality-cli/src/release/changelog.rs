//! Reading and writing version sections in a Markdown changelog.

/// Top-level and version headings outside fenced code: `(start, end, line)`.
fn headings(changelog: &str) -> Vec<(usize, usize, &str)> {
    let mut headings = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut offset = 0;
    for line in changelog.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        if let Some(marker) = fence_marker(line) {
            fence = match fence {
                None => Some((marker.character, marker.length)),
                Some((character, length))
                    if marker.character == character && marker.length >= length && marker.bare =>
                {
                    None
                }
                unchanged => unchanged,
            };
        } else if fence.is_none() && (line.starts_with("## ") || line.starts_with("# ")) {
            headings.push((start, offset, line));
        }
    }
    headings
}

/// The changelog bodies for one version. A heading may continue after a space,
/// as in `## 1.2.0 - 2026-01-31`. Headings inside fenced code are content.
pub fn sections_for<'a>(changelog: &'a str, version: &str) -> Vec<&'a str> {
    let headings = headings(changelog);
    headings
        .iter()
        .enumerate()
        .filter(|(_, (_, _, line))| {
            line.strip_prefix("## ")
                .and_then(|heading| heading.trim().strip_prefix(version))
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
        })
        .map(|(index, (_, end, _))| {
            let next = headings
                .get(index + 1)
                .map_or(changelog.len(), |(start, _, _)| *start);
            changelog[*end..next].trim()
        })
        .collect()
}

/// Adds a version section above the previous one, below any `## Unreleased` notes.
pub fn insert(changelog: &str, name: &str, version: &str, notes: &str) -> String {
    let section = format!("## {version}\n\n{}\n", notes.trim());
    if changelog.trim().is_empty() {
        return format!("# {name}\n\n{section}");
    }
    let next = headings(changelog).into_iter().find(|(_, _, line)| {
        line.strip_prefix("## ")
            .is_some_and(|heading| !heading.trim().eq_ignore_ascii_case("unreleased"))
    });
    match next {
        Some((start, _, _)) => {
            format!("{}{section}\n{}", &changelog[..start], &changelog[start..])
        }
        None => format!("{}\n\n{section}", changelog.trim_end()),
    }
}

struct FenceMarker {
    character: char,
    length: usize,
    /// Nothing follows the marker, so it can close a fence.
    bare: bool,
}

fn fence_marker(line: &str) -> Option<FenceMarker> {
    let line = line.trim();
    let character = line
        .chars()
        .next()
        .filter(|character| matches!(character, '`' | '~'))?;
    let rest = line.trim_start_matches(character);
    let length = line.len() - rest.len();
    // An info string cannot contain backticks: that line is inline code.
    (length >= 3 && !(character == '`' && rest.contains('`'))).then_some(FenceMarker {
        character,
        length,
        bare: rest.is_empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_exact_changelog_sections() {
        let text = "# Changelog\n\n## 1.2.0-beta.1\n\nBeta\n\n## 1.2.0 - 2026-01-31\n\n### Added\n\n- One\n\n```md\n## 1.1.0\n```\n\n## 1.1.0\n\n- Old\n";
        assert_eq!(
            sections_for(text, "1.2.0"),
            ["### Added\n\n- One\n\n```md\n## 1.1.0\n```"]
        );
        assert_eq!(sections_for(text, "1.1.0"), ["- Old"]);
        assert!(sections_for(text, "1.2").is_empty());
        assert_eq!(sections_for("## 1.0.0\r\n\r\n## 0.9.0\r\n", "1.0.0"), [""]);
        assert_eq!(
            sections_for("## 1.0.0\nA\n## 1.0.0\nB\n", "1.0.0"),
            ["A", "B"]
        );
    }

    #[test]
    fn inserts_the_newest_section_first() {
        assert_eq!(
            insert("", "app", "1.0.0", "- First\n"),
            "# app\n\n## 1.0.0\n\n- First\n"
        );
        let text = "# app\n\nIntro.\n\n## Unreleased\n\n- None.\n\n## 1.0.0\n\n- First\n";
        let updated = insert(text, "app", "1.1.0", "- Second");
        assert_eq!(
            updated,
            "# app\n\nIntro.\n\n## Unreleased\n\n- None.\n\n## 1.1.0\n\n- Second\n\n## 1.0.0\n\n- First\n"
        );
        assert_eq!(sections_for(&updated, "1.1.0"), ["- Second"]);
        assert_eq!(
            insert("# app\n", "app", "0.1.0", "- First"),
            "# app\n\n## 0.1.0\n\n- First\n"
        );
    }
}
