//! Semantic versions and the change levels that move them.

use std::cmp::Ordering;
use std::fmt;
use std::sync::OnceLock;

use anyhow::{Context, Result};
use clap::ValueEnum;
use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize, ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Records a change that releases nothing.
    #[default]
    #[value(skip)]
    None,
    Patch,
    Minor,
    Major,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
    pub build: Option<String>,
}

impl Version {
    pub fn parse(text: &str) -> Result<Self> {
        static PATTERN: OnceLock<Regex> = OnceLock::new();
        let captures = PATTERN
            .get_or_init(|| {
                Regex::new(
                    r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-((?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*))*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$",
                )
                .expect("valid semantic version regular expression")
            })
            .captures(text)
            .with_context(|| format!("`{text}` is not a semantic version"))?;
        let number = |index: usize| {
            captures[index]
                .parse::<u64>()
                .with_context(|| format!("`{text}` has a number that is too large"))
        };
        Ok(Self {
            major: number(1)?,
            minor: number(2)?,
            patch: number(3)?,
            pre: captures.get(4).map(|part| part.as_str().to_owned()),
            build: captures.get(5).map(|part| part.as_str().to_owned()),
        })
    }

    pub fn is_prerelease(&self) -> bool {
        self.pre.is_some()
    }

    fn core(&self) -> (u64, u64, u64) {
        (self.major, self.minor, self.patch)
    }

    /// The next stable version. A prerelease already announces its target, so
    /// `2.0.0-rc.1` becomes `2.0.0` unless the change needs a higher version.
    pub fn bump(&self, level: Level) -> Self {
        let pre = self.is_prerelease();
        let (major, minor, patch) = match level {
            Level::None => return self.clone(),
            Level::Major if pre && self.minor == 0 && self.patch == 0 => self.core(),
            Level::Major => (self.major + 1, 0, 0),
            Level::Minor if pre && self.patch == 0 => self.core(),
            Level::Minor => (self.major, self.minor + 1, 0),
            Level::Patch if pre => self.core(),
            Level::Patch => (self.major, self.minor, self.patch + 1),
        };
        Self {
            major,
            minor,
            patch,
            pre: None,
            build: None,
        }
    }

    /// The next `-<channel>.N` version on the way to the stable one.
    pub fn bump_prerelease(&self, level: Level, channel: &str) -> Self {
        if level == Level::None {
            return self.clone();
        }
        let mut next = self.bump(level);
        let previous = self
            .pre
            .as_deref()
            .filter(|_| self.core() == next.core())
            .and_then(|pre| pre.strip_prefix(channel)?.strip_prefix('.')?.parse().ok());
        let number: u64 = previous.map_or(0, |number: u64| number + 1);
        next.pre = Some(format!("{channel}.{number}"));
        next
    }

    /// Whether `^self` accepts `other`.
    pub fn caret_accepts(&self, other: &Self) -> bool {
        let same = if self.major > 0 {
            self.major == other.major
        } else if self.minor > 0 {
            other.major == 0 && self.minor == other.minor
        } else {
            self.core() == other.core()
        };
        same && !other.is_prerelease() && other >= self
    }

    /// Whether `~self` accepts `other`.
    pub fn tilde_accepts(&self, other: &Self) -> bool {
        (self.major, self.minor) == (other.major, other.minor)
            && !other.is_prerelease()
            && other >= self
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(pre) = &self.pre {
            write!(formatter, "-{pre}")?;
        }
        if let Some(build) = &self.build {
            write!(formatter, "+{build}")?;
        }
        Ok(())
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Semantic precedence, with the build text as a tie breaker so that the order
/// agrees with equality.
impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core()
            .cmp(&other.core())
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(left), Some(right)) => compare_prerelease(left, right),
            })
            .then_with(|| self.build.cmp(&other.build))
    }
}

fn compare_prerelease(left: &str, right: &str) -> Ordering {
    let mut left = left.split('.');
    let mut right = right.split('.');
    loop {
        let order = match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(left), Some(right)) => match (left.parse::<u64>(), right.parse::<u64>()) {
                (Ok(left), Ok(right)) => left.cmp(&right),
                (Ok(_), Err(_)) => Ordering::Less,
                (Err(_), Ok(_)) => Ordering::Greater,
                (Err(_), Err(_)) => left.cmp(right),
            },
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn parses_only_semantic_versions() {
        for text in ["0.1.0", "1.2.3-beta.1", "1.2.3+build.01", "1.0.0-0a"] {
            assert_eq!(version(text).to_string(), text);
        }
        for text in [
            "1.2",
            "v1.2.3",
            "01.2.3",
            "1.2.3-01",
            "1.2.3-",
            "1.2.3\n",
            "99999999999999999999.0.0",
        ] {
            assert!(Version::parse(text).is_err(), "{text}");
        }
        assert!(version("1.2.3-beta.1").is_prerelease());
        assert!(!version("1.2.3+build-1").is_prerelease());
    }

    #[test]
    fn bumps_stable_and_prerelease_versions() {
        for (from, level, to) in [
            ("1.2.3", Level::Patch, "1.2.4"),
            ("1.2.3", Level::Minor, "1.3.0"),
            ("0.2.3", Level::Major, "1.0.0"),
            ("2.0.0-rc.1", Level::Patch, "2.0.0"),
            ("2.0.0-rc.1", Level::Major, "2.0.0"),
            ("2.1.0-rc.1", Level::Major, "3.0.0"),
            ("2.1.1-rc.1", Level::Minor, "2.2.0"),
        ] {
            assert_eq!(version(from).bump(level).to_string(), to, "{from}");
        }
        for (from, level, to) in [
            ("1.2.3", Level::Major, "2.0.0-rc.0"),
            ("2.0.0-rc.0", Level::Major, "2.0.0-rc.1"),
            ("2.0.0-beta.4", Level::Major, "2.0.0-rc.0"),
            ("1.3.0-rc.2", Level::Major, "2.0.0-rc.0"),
        ] {
            assert_eq!(version(from).bump_prerelease(level, "rc").to_string(), to);
        }
    }

    #[test]
    fn orders_by_precedence() {
        let ordered = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0",
            "1.0.1",
            "10.0.0",
        ];
        for pair in ordered.windows(2) {
            assert!(version(pair[0]) < version(pair[1]), "{pair:?}");
        }
    }

    #[test]
    fn checks_dependency_ranges() {
        assert!(version("1.2.0").caret_accepts(&version("1.9.0")));
        assert!(!version("1.2.0").caret_accepts(&version("2.0.0")));
        assert!(!version("1.2.0").caret_accepts(&version("1.3.0-rc.0")));
        assert!(version("0.2.0").caret_accepts(&version("0.2.1")));
        assert!(!version("0.2.0").caret_accepts(&version("0.3.0")));
        assert!(!version("0.0.1").caret_accepts(&version("0.0.2")));
        assert!(version("1.2.0").tilde_accepts(&version("1.2.9")));
        assert!(!version("1.2.0").tilde_accepts(&version("1.3.0")));
    }
}
