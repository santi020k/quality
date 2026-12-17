//! Conventional Commits rules that behave like Commitlint, without Node.js.
//!
//! A [`Policy`] is built from the conventional defaults or from the plain data
//! of a Commitlint configuration. Configuration that needs JavaScript, such as a
//! plugin, is reported as [`PolicyError::Unsupported`] and never skipped.
//!
//! The crate does no I/O, so any front end can share the same rules.

mod case;
mod edited;
mod ignored;
mod parser;
mod policy;
mod rules;
mod text;

pub use edited::{Comments, strip_git_comments};
pub use policy::{Policy, PolicyError, Problem, Report};
