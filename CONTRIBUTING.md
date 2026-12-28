# Contributing

Install Node.js 24 (the CI version) and pnpm 12.31.0. The private development
workspace requires Node.js 22.23.4 or newer. The workspace `rust-toolchain.toml`
pins Rust 1.101.0 with rustfmt and clippy, so rustup installs it automatically.
Published crates support Rust 1.88 or newer.
Then run:

```sh
pnpm install --frozen-lockfile
pnpm quality check
```

After a change, run `pnpm quality check` (or `pnpm check`). The strict profile
runs the repository analyzers, workspace tests, playground verification, version
contracts and production builds. Builds regenerate the Action bundle and site
assets, so review any changes to generated files. Use `pnpm quality check --quick`
for feedback while editing.

Once your work is committed, plan and run the checks that it affects, as GitHub does:

```sh
pnpm ci:plan --base origin/main
pnpm run ci --base origin/main
```

Both read [`quality-impact.json`](quality-impact.json) and compare commits, so they
do not see uncommitted edits. The dependency audit, release-reference checks and
analyzers always run. A shared or unclassified input, or missing Git history,
selects everything. Use the explicit `run`: pnpm's own `pnpm ci` reinstalls
dependencies. `pnpm validate`, pre-push, and release validation remain full gates.
See [Impact pipelines](docs/impact-pipelines.md).

Pre-push prepares Chromium and runs every node with `pnpm run ci --full`,
including the production browser tests. Run `pnpm quality ci local` to try the
whole hook without pushing. Add new PR checks to `quality-impact.json` and map
them to a job in `.github/incremental-ci.json` or depend on an existing node
in that job. The workflow tests reject checks added directly to `ci.yml`
outside the shared graph.

This repository uses the Quality it is building. `pnpm quality <command>` runs
this checkout's CLI with Cargo. After `pnpm install`, run `pnpm hooks:install`
once to let Git hooks use the same workspace binary. Repeat this when
`pnpm quality hooks status` reports outdated launchers.

`pnpm run migrate:check` runs the read-only migration audit as part of
`pnpm check:versions`. Blocking findings fail validation locally and in CI. The PR title job builds Quality from the pull
request's base revision and never builds or runs code from the pull request.

The daily check runs `pnpm test:site` after the production build for UI changes.
It also runs the pnpm and Cargo audits independently when their manifests or
lockfiles change. Audits need network access. The first Rust audit installs the
pinned cargo-audit into your cache. Use `pnpm quality check --full` to run all
three regardless of changes. Install the browser once with `pnpm --filter @quality/site exec playwright
install chromium`, or use local Chrome with `PW_CHROMIUM_CHANNEL=chrome pnpm
test:site`. See [the site design guide](apps/site/DESIGN.md) for visual and
accessibility contracts.

Add tests for behavior changes and a change file for user-visible changes. Use
`quality` for the CLI and Action, and `site` for the website:

```sh
pnpm release add minor --package quality --message "What changed for the user."
```

Run `pnpm release add --empty` when a change to those packages needs no release.

When a santi020k tool has a new release, test it with the rest of the stack, then update
its version in `crates/quality-cli/src/stack.json` and the table in
`apps/site/src/content/docs/stack.md`. Pawl, Biome, and Tilde also have constants in `presets.rs`,
and the Tilde version is repeated in its install hint, the adapters guide, and the root
`package.json`, whose `@santi020k/tilde` is the Tilde that CI runs. `pnpm stack:update` changes
them all. Tests fail when these disagree.

Pull requests should keep the CLI deterministic, resolve all diagnostics, and
rebuild the committed GitHub Action bundle whenever `packages/action/src`
changes.

## Enable AI review in this repository

CI runs one reviewer for each provider that has a model set. In GitHub Actions
settings, add a repository variable with the model ID and an Actions secret with
that provider's API key:

| Provider | Variable                         | Secret                             |
| -------- | -------------------------------- | ---------------------------------- |
| Claude   | `QUALITY_REVIEW_ANTHROPIC_MODEL` | `QUALITY_REVIEW_ANTHROPIC_API_KEY` |
| OpenAI   | `QUALITY_REVIEW_OPENAI_MODEL`    | `QUALITY_REVIEW_OPENAI_API_KEY`    |

Clearing a variable turns that reviewer off. A reviewer whose account is out of
credits leaves a warning, and the other one still reviews.

Each review reads at most 100,000 input tokens and leaves out generated files, such
as the Action bundles, lockfiles and site images. To review a large release, set the
repository variable `QUALITY_REVIEW_MAX_INPUT_TOKENS`, for example to `1000000`, and
delete it once the release is merged. A model's context window holds its output too, so
a 1,000,000-token model reviews at most about 984,000 input tokens. If the release is
larger, set `QUALITY_REVIEW_EXCLUDE` to more patterns to leave out, one per line, such
as `*.md`, and delete it with the limit. Every pull request, a release included, runs the
reviewer from its base, so a pull request cannot change the code that receives the keys.

On same-repository PRs targeting a branch that contains the reviewer, CI sends
the PR diff and the canonical check's SARIF findings to each configured provider.
Each reviewer posts its advisory review and token usage on the PR as a comment,
once per push, and in the **AI PR review** job summary, including when the quality
check reports findings. See the [review guide](apps/site/src/content/docs/ai-agents.md#review-pull-requests)
for token limits and model examples.
