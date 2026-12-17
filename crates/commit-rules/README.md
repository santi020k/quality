# Commit rules

Checks commit messages against the Conventional Commits rules, without Node.js. It is a
library with no terminal, Git, or file access, so any command-line tool can reuse it.
`quality commit check` is the first one.

```rust
use commit_rules::Policy;

let report = Policy::default().check("feat(cli): add a check");
assert!(report.valid());
```

`Policy::default()` applies the rules of `@commitlint/config-conventional`.
`Policy::conventional` changes some of them, and `Policy::from_commitlint` reads a complete
Commitlint configuration. Plugins, custom parsers, ignore functions, and other shared
configurations need JavaScript, so they return `PolicyError::Unsupported` instead of being
skipped.

## Match with Commitlint

Results match Commitlint 21.3.0, including its parser, default ignores, case detection, and
length counting. The only deliberate difference is a message of nothing but whitespace:
Commitlint throws an error, and this crate reports `message-empty`.

`tests/fixtures/commitlint.json` records what Commitlint reports, and the tests compare every
result. After a Commitlint update, record it again from a directory that has
`@commitlint/lint` and `@commitlint/config-conventional` installed:

```bash
cd crates/commit-rules
node tests/fixtures/generate.mjs <directory> > tests/fixtures/commitlint.json
cargo test --package commit-rules
```

To compare other messages, such as a repository's history, pass a JSON array of them as the
second argument and point `COMMIT_RULES_FIXTURES` at the output. Keep private messages out
of the committed file.
