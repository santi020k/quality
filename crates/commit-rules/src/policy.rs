use std::fmt;

use serde_json::{Map, Value, json};

use crate::ignored::is_ignored;
use crate::parser::{Syntax, parse};
use crate::rules::{Rule, Severity};
use crate::text::is_space;

const CONVENTIONAL: &str = "@commitlint/config-conventional";

/// The rules that a repository applies to its commit messages.
#[derive(Debug)]
pub struct Policy {
    syntax: Syntax,
    rules: Vec<Rule>,
    default_ignores: bool,
}

/// One rule that a message breaks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Problem {
    pub rule: String,
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.rule, self.message)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Report {
    pub errors: Vec<Problem>,
    pub warnings: Vec<Problem>,
}

impl Report {
    pub fn valid(&self) -> bool {
        self.errors.is_empty()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PolicyError {
    /// The configuration is wrong for every implementation.
    Invalid(String),
    /// The configuration is valid, but only Commitlint can run it.
    Unsupported(String),
}

impl fmt::Display for PolicyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(reason) | Self::Unsupported(reason) => formatter.write_str(reason),
        }
    }
}

impl std::error::Error for PolicyError {}

impl Default for Policy {
    fn default() -> Self {
        Self::conventional(&Map::new()).expect("the conventional rules are valid")
    }
}

impl Policy {
    /// The conventional rules, with each given rule replacing the default one.
    pub fn conventional(overrides: &Map<String, Value>) -> Result<Self, PolicyError> {
        let mut rules = conventional_rules();
        rules.extend(overrides.clone());
        Self::new(Syntax::Conventional, &rules, true)
    }

    /// Read the plain data of a Commitlint configuration file.
    pub fn from_commitlint(configuration: &Value) -> Result<Self, PolicyError> {
        let Value::Object(configuration) = configuration else {
            return Err(PolicyError::Invalid(
                "a Commitlint configuration must be an object".to_owned(),
            ));
        };
        for key in ["parserPreset", "plugins", "ignores"] {
            let is_unused = configuration
                .get(key)
                .is_none_or(|value| value.is_null() || value.as_array().is_some_and(Vec::is_empty));
            if !is_unused {
                return Err(PolicyError::Unsupported(format!("`{key}` runs JavaScript")));
            }
        }
        let default_ignores = match configuration.get("defaultIgnores") {
            None => true,
            Some(Value::Bool(enabled)) => *enabled,
            Some(_) => {
                return Err(PolicyError::Invalid(
                    "`defaultIgnores` must be true or false".to_owned(),
                ));
            }
        };
        let empty = Map::new();
        let rules = match configuration.get("rules") {
            None => &empty,
            Some(Value::Object(rules)) => rules,
            Some(_) => {
                return Err(PolicyError::Invalid("`rules` must be an object".to_owned()));
            }
        };
        let extended = extended_names(configuration.get("extends"))?;
        if let Some(name) = extended.iter().find(|name| **name != CONVENTIONAL) {
            return Err(PolicyError::Unsupported(format!(
                "`extends` loads `{name}`; only `{CONVENTIONAL}` is built in"
            )));
        }
        // Without any rules, a message would pass unchecked. Use the defaults.
        let mut policy = if !extended.is_empty() || rules.is_empty() {
            Self::conventional(rules)?
        } else {
            Self::new(Syntax::Angular, rules, true)?
        };
        policy.default_ignores = default_ignores;
        Ok(policy)
    }

    fn new(
        syntax: Syntax,
        rules: &Map<String, Value>,
        default_ignores: bool,
    ) -> Result<Self, PolicyError> {
        let rules = rules
            .iter()
            .filter_map(|(name, value)| Rule::read(name, value).transpose())
            .collect::<Result<_, _>>()?;
        Ok(Self {
            syntax,
            rules,
            default_ignores,
        })
    }

    /// Check one complete message. Messages that Git writes, such as merges, pass.
    pub fn check(&self, message: &str) -> Report {
        let mut report = Report::default();
        if message.trim_matches(is_space).is_empty() {
            report.errors.push(Problem {
                rule: "message-empty".to_owned(),
                message: "message may not be empty".to_owned(),
            });
            return report;
        }
        if self.default_ignores && is_ignored(message) {
            return report;
        }
        let commit = parse(message, self.syntax);
        if commit.header.is_none() && commit.body.is_none() && commit.footer.is_none() {
            return report;
        }
        for rule in &self.rules {
            let Some(message) = rule.problem(&commit) else {
                continue;
            };
            let problem = Problem {
                rule: rule.name.clone(),
                message,
            };
            match rule.severity {
                Severity::Error => report.errors.push(problem),
                Severity::Warning => report.warnings.push(problem),
            }
        }
        report
    }
}

fn extended_names(extends: Option<&Value>) -> Result<Vec<&str>, PolicyError> {
    let invalid = || PolicyError::Invalid("`extends` must be a name or a list of names".to_owned());
    match extends {
        None => Ok(Vec::new()),
        Some(Value::String(name)) => Ok(vec![name]),
        Some(Value::Array(names)) => names
            .iter()
            .map(|name| name.as_str().ok_or_else(invalid))
            .collect(),
        Some(_) => Err(invalid()),
    }
}

/// The rules of `@commitlint/config-conventional` 21.3.0.
fn conventional_rules() -> Map<String, Value> {
    let rules = json!({
        "body-leading-blank": [1, "always"],
        "body-max-line-length": [2, "always", 100],
        "footer-leading-blank": [1, "always"],
        "footer-max-line-length": [2, "always", 100],
        "header-breaking-change": [2, "never"],
        "header-max-length": [2, "always", 100],
        "header-trim": [2, "always"],
        "subject-case": [2, "never", ["sentence-case", "start-case", "pascal-case", "upper-case"]],
        "subject-empty": [2, "never"],
        "subject-full-stop": [2, "never", "."],
        "type-case": [2, "always", "lower-case"],
        "type-empty": [2, "never"],
        "type-enum": [2, "always", [
            "build", "chore", "ci", "docs", "feat", "fix",
            "perf", "refactor", "revert", "style", "test",
        ]],
    });
    match rules {
        Value::Object(rules) => rules,
        _ => unreachable!("the rules are an object"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problems(policy: &Policy, message: &str) -> Vec<String> {
        policy
            .check(message)
            .errors
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn conventional_rules_accept_and_reject() {
        let policy = Policy::default();
        assert!(policy.check("feat(cli)!: add a check").valid());
        assert!(policy.check("Merge branch 'main' into next").valid());
        assert_eq!(
            problems(&policy, "feature: Add it."),
            [
                "subject-case: subject must not be sentence-case",
                "subject-full-stop: subject may not end with full stop",
                "type-enum: type must be one of [build, chore, ci, docs, feat, fix, perf, refactor, revert, style, test]",
            ]
        );
        assert_eq!(
            problems(&policy, " \n"),
            ["message-empty: message may not be empty"]
        );
    }

    #[test]
    fn overrides_replace_one_rule() {
        let rules = json!({ "header-max-length": [0], "type-enum": [2, "always", ["add"]] });
        let policy = Policy::conventional(rules.as_object().unwrap()).unwrap();
        assert!(policy.check(&format!("add: {}", "x".repeat(200))).valid());
        assert!(!policy.check("feat: x").valid());
    }

    #[test]
    fn configuration_that_needs_javascript_is_refused() {
        for configuration in [
            json!({ "plugins": ["local"] }),
            json!({ "parserPreset": "angular" }),
            json!({ "extends": ["@acme/commitlint-config"] }),
            json!({ "rules": { "references-empty": [2, "never"] } }),
            json!({ "rules": { "trailer-exists": [2, "always", "Change-Id:"] } }),
        ] {
            assert!(
                matches!(
                    Policy::from_commitlint(&configuration),
                    Err(PolicyError::Unsupported(_))
                ),
                "{configuration}"
            );
        }
    }

    #[test]
    fn wrong_configuration_is_invalid() {
        for rules in [
            json!({ "subject-cases": [2, "always"] }),
            json!({ "type-empty": 2 }),
            json!({ "type-empty": [3, "never"] }),
            json!({ "type-empty": [2] }),
            json!({ "type-empty": [2, "sometimes"] }),
            json!({ "header-max-length": [2, "always", "72"] }),
            json!({ "type-case": [2, "always", "title-case"] }),
        ] {
            assert!(
                matches!(
                    Policy::conventional(rules.as_object().unwrap()),
                    Err(PolicyError::Invalid(_))
                ),
                "{rules}"
            );
        }
    }

    #[test]
    fn an_empty_configuration_uses_the_conventional_rules() {
        let policy = Policy::from_commitlint(&json!({})).unwrap();
        assert!(!policy.check("nope").valid());
    }
}
