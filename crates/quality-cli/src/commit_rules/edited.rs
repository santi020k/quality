use super::text::{is_space, lines};

const SCISSORS: &str = "------------------------ >8 ------------------------";

/// What Git does with the comment lines of a message file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Comments {
    Drop,
    Keep,
}

/// Read a message file the way Git does: the comment lines that it drops and
/// everything below the scissors line never reach the commit. The header keeps its
/// indentation, because Git keeps it too.
pub fn strip_git_comments(message: &str, comment: &str, comments: Comments) -> String {
    let scissors = format!("{comment} {SCISSORS}");
    lines(message)
        .into_iter()
        .take_while(|line| *line != scissors)
        .filter(|line| comments == Comments::Keep || !line.starts_with(comment))
        .skip_while(|line| line.trim_matches(is_space).is_empty())
        .collect::<Vec<_>>()
        .join("\n")
        .trim_end_matches(is_space)
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_comments_and_the_verbose_diff() {
        let message = format!(
            "feat: add a thing\n\nWhy.\n# On branch main\n# {SCISSORS}\ndiff --git a/x b/x\n+long\n"
        );
        assert_eq!(
            strip_git_comments(&message, "#", Comments::Drop),
            "feat: add a thing\n\nWhy."
        );
    }

    #[test]
    fn respects_a_custom_comment_prefix() {
        assert_eq!(
            strip_git_comments(
                "feat: x\r\n\r\n#12 stays\r\n// gone\r\n",
                "//",
                Comments::Drop
            ),
            "feat: x\n\n#12 stays"
        );
    }

    #[test]
    fn keeps_the_header_indentation() {
        assert_eq!(
            strip_git_comments("# Intro\n \n feat: x\n", "#", Comments::Drop),
            " feat: x"
        );
    }

    #[test]
    fn keeps_comment_lines_when_git_does() {
        assert_eq!(
            strip_git_comments("# header\n\nBody.\n#\n# more\n", "#", Comments::Keep),
            "# header\n\nBody.\n#\n# more"
        );
    }
}
