//! Conventional Commits rules that behave like Commitlint, without Node.js.
//!
//! A [`Policy`] is built from the conventional defaults or from the plain data
//! of a Commitlint configuration. Configuration that needs JavaScript, such as a
//! plugin, is reported as [`PolicyError::Unsupported`] and never skipped.
//!
//! The module does no I/O: `quality commit check` and the `commit-msg` hook read
//! the message and the configuration, and these rules only judge them.
//!
//! Results match Commitlint 21.3.0, including its parser, default ignores, case
//! detection, and length counting. The only deliberate difference is a message of
//! nothing but whitespace: Commitlint throws an error, and this reports
//! `message-empty`.
//!
//! `tests/fixtures/commitlint.json` records what Commitlint reports, and the
//! `commitlint` tests compare every result. After a Commitlint update, record it
//! again from a directory that has `@commitlint/lint` and
//! `@commitlint/config-conventional` installed, from `crates/quality-cli`:
//!
//! ```text
//! node tests/fixtures/commitlint.mjs <directory> > tests/fixtures/commitlint.json
//! cargo test --package quality commit_rules
//! ```
//!
//! To compare other messages, such as a repository's history, pass a JSON array of
//! them as the second argument and point `COMMIT_RULES_FIXTURES` at the output.
//! Keep private messages out of the committed file.

mod case;
#[cfg(test)]
mod commitlint;
mod edited;
mod ignored;
mod parser;
mod policy;
mod rules;
mod text;

pub use edited::{Comments, strip_git_comments};
pub use policy::{Policy, PolicyError, Problem, Report};
