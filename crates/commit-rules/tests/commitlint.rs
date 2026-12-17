//! Compares every result with the one recorded from Commitlint itself.
//!
//! `COMMIT_RULES_FIXTURES` can name a larger file written by `fixtures/generate.mjs`.

use std::{env, fs};

use commit_rules::{Policy, Problem, Report};
use serde_json::Value;

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/commitlint.json"
);

fn sorted(problems: &[Problem]) -> Vec<String> {
    let mut problems: Vec<_> = problems.iter().map(ToString::to_string).collect();
    problems.sort();
    problems
}

fn recorded(result: &Value, key: &str) -> Vec<String> {
    result[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|problem| problem.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn results_match_commitlint() {
    let path = env::var("COMMIT_RULES_FIXTURES").unwrap_or_else(|_| FIXTURES.to_owned());
    let fixtures: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let mut compared = 0;
    let mut differences = Vec::new();
    for suite in fixtures["suites"].as_array().unwrap() {
        let policy = Policy::from_commitlint(&suite["configuration"]).unwrap();
        for result in suite["results"].as_array().unwrap() {
            let message = result["message"].as_str().unwrap();
            let Report { errors, warnings } = policy.check(message);
            let actual = (sorted(&errors), sorted(&warnings));
            let expected = (recorded(result, "errors"), recorded(result, "warnings"));
            compared += 1;
            if actual != expected {
                differences.push(format!(
                    "{}\n{message:?}\n  commitlint: {expected:?}\n  commit-rules: {actual:?}",
                    suite["configuration"]
                ));
            }
        }
    }
    assert!(compared > 0, "the fixtures are empty");
    assert!(
        differences.is_empty(),
        "{} of {compared} results differ:\n{}",
        differences.len(),
        differences[..differences.len().min(20)].join("\n")
    );
}
