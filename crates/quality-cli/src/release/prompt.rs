//! Asking for a change in a terminal, with the packages that Git says changed as the default.

use std::collections::BTreeSet;
use std::io::{BufRead, Write};

use anyhow::{Context, Result};

use super::semver::Level;

/// What the command line already answered, and then everything.
#[derive(Debug, Default, PartialEq)]
pub struct Answers {
    pub level: Option<Level>,
    pub packages: Vec<String>,
    pub message: String,
}

pub struct Prompt<R, W> {
    pub input: R,
    pub output: W,
}

impl<R: BufRead, W: Write> Prompt<R, W> {
    fn line(&mut self, question: &str) -> Result<String> {
        write!(self.output, "{question} ")?;
        self.output.flush()?;
        let mut line = String::new();
        if self.input.read_line(&mut line)? == 0 {
            anyhow::bail!("stopped without creating a change file");
        }
        Ok(line.trim().to_owned())
    }

    /// Asks for whatever `answers` does not have yet.
    pub fn complete(
        &mut self,
        mut answers: Answers,
        names: &[&str],
        changed: &BTreeSet<String>,
    ) -> Result<Answers> {
        if answers.packages.is_empty() {
            answers.packages = self.packages(names, changed)?;
        }
        while answers.level.is_none() {
            let text = self.line("Change: patch, minor, major, or none? [patch]")?;
            answers.level = match text.to_lowercase().as_str() {
                "" | "patch" => Some(Level::Patch),
                "minor" => Some(Level::Minor),
                "major" => Some(Level::Major),
                "none" => Some(Level::None),
                _ => None,
            };
        }
        while answers.message.is_empty() && answers.level != Some(Level::None) {
            answers.message = self.line("Describe it for the people who use it:")?;
        }
        Ok(answers)
    }

    fn packages(&mut self, names: &[&str], changed: &BTreeSet<String>) -> Result<Vec<String>> {
        if let [only] = names {
            return Ok(vec![(*only).to_owned()]);
        }
        writeln!(self.output, "Packages:")?;
        for (index, name) in names.iter().enumerate() {
            let mark = if changed.contains(*name) {
                " (changed)"
            } else {
                ""
            };
            writeln!(self.output, "  {} {name}{mark}", index + 1)?;
        }
        let default: Vec<String> = changed.iter().cloned().collect();
        let question = if default.is_empty() {
            "Which ones? Use numbers or names:".to_owned()
        } else {
            format!("Which ones? [{}]", default.join(", "))
        };
        loop {
            let text = self.line(&question)?;
            if text.is_empty() && !default.is_empty() {
                return Ok(default);
            }
            match choose(&text, names) {
                Ok(chosen) if !chosen.is_empty() => return Ok(chosen),
                Ok(_) => {}
                Err(error) => writeln!(self.output, "{error}")?,
            }
        }
    }
}

fn choose(text: &str, names: &[&str]) -> Result<Vec<String>> {
    let mut chosen = BTreeSet::new();
    for part in text.split([',', ' ']).filter(|part| !part.is_empty()) {
        let name = match part.parse::<usize>() {
            Ok(number) => number.checked_sub(1).and_then(|index| names.get(index)),
            Err(_) => names.iter().find(|name| **name == part),
        };
        let name = name.with_context(|| format!("`{part}` is not one of these packages."))?;
        chosen.insert((*name).to_owned());
    }
    Ok(chosen.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(input: &str, answers: Answers, changed: &[&str]) -> Result<(Answers, String)> {
        let mut prompt = Prompt {
            input: input.as_bytes(),
            output: Vec::new(),
        };
        let changed = changed.iter().map(|name| (*name).to_owned()).collect();
        let answers = prompt.complete(answers, &["@x/core", "@x/policy"], &changed)?;
        Ok((answers, String::from_utf8(prompt.output)?))
    }

    #[test]
    fn suggests_changed_packages_and_repeats_unclear_questions() {
        let (answers, shown) = ask("\n\nFix it.\n", Answers::default(), &["@x/core"]).unwrap();
        assert!(shown.contains("1 @x/core (changed)\n  2 @x/policy\n"));
        assert_eq!(
            answers,
            Answers {
                level: Some(Level::Patch),
                packages: vec!["@x/core".to_owned()],
                message: "Fix it.".to_owned(),
            }
        );

        let (answers, shown) = ask(
            "\n3\n2, @x/core\nhuge\nMinor\n\nAdd it.\n",
            Answers::default(),
            &[],
        )
        .unwrap();
        assert!(shown.contains("`3` is not one of these packages."));
        assert_eq!(answers.packages, ["@x/core", "@x/policy"]);
        assert_eq!(answers.level, Some(Level::Minor));
        assert_eq!(answers.message, "Add it.");
    }

    #[test]
    fn asks_only_for_what_is_missing() {
        let given = Answers {
            level: Some(Level::Major),
            packages: vec!["@x/core".to_owned()],
            message: String::new(),
        };
        let (answers, shown) = ask("Drop it.\n", given, &[]).unwrap();
        assert!(!shown.contains("Packages:") && !shown.contains("major"));
        assert_eq!(answers.message, "Drop it.");
        let (answers, _) = ask("1\nnone\n", Answers::default(), &[]).unwrap();
        assert_eq!(answers.message, "");
        assert!(ask("1\n", Answers::default(), &[]).is_err());
    }
}
