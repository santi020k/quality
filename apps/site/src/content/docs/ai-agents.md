---

title: AI coding agents
description: Give coding agents a deterministic quality workflow without adding an AI service.
---

`quality` remains deterministic when an AI coding agent invokes it. The agent
runs the same policy, analyzers and repository tasks as a person or a CI job.
Checking never calls an AI service.

## Work from start to handoff

1. Confirm the project CLI with `quality --version`.
2. In a new repository, preview the setup with `quality init --dry-run`. Apply
   it with `quality init --setup` only when the owner approves the changes.
3. While editing, run `quality check --quick` for fast feedback.
4. Before handoff, run `quality check`. Read the validation section. Hand off
   only when coverage is `complete`, or run the `next_command` it names.
5. Report disabled checks and their reasons. Never disable a check to make a
   run pass.

For a small edit, preview the affected checks with
`quality check --changed --explain`, then run `quality check --changed --quick`.
Use `--job-budget 2` to limit parallel work. When changes are already staged,
`git hook run pre-commit` with managed hooks can [share a passing check with both Git
hooks](/local-ci/#reuse-passes-across-commits) if they declare matching inputs.
This hook cache is separate from the task cache used by `quality check`.

## Choose the project CLI

Use the command in the repository’s instructions for every example below,
including reruns printed by Quality. Check `quality --version` against
[`.quality-version`](/local-ci/#pin-the-project-cli). In a pnpm project with
Quality installed locally, use `pnpm exec quality --version`. In the Quality
source checkout, use `pnpm quality --version` and `pnpm quality <command>`.

An older global CLI may reject v5 commands before it can resolve a pin. To
[audit a v4 project](/upgrading-to-quality-5/), run an installed v5 binary
with `migrate --dry-run --format json` and keep the current pin during review.
Exit code 1 means there is work left. Inspect the findings before applying changes.
To audit a 5.x project for Quality 6, run
`quality migrate --format json` with the Quality 6 binary before updating the pin
to `6.0.0`. The audit targets Quality 6 even when the pin names a 5.x release. See
[Upgrade to Quality 6](/upgrading-to-quality-6/).

## Choose a command

Start with `quality --help` and use `--help` on any [subcommand](/commands/)
to check its flags and output formats.

| Goal                        | Where to start                                                                                                                                                  |
| --------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Preview checks and tasks    | `quality check --dry-run --format json` lists commands. Use `quality check --explain` separately for selection reasons.                                         |
| Inspect configuration       | `quality init --dry-run` previews the setup. Review task imports separately with `quality tasks import --dry-run` and `quality tasks presets`.                  |
| Plan local CI               | `quality ci plan` lists steps. `quality ci readiness` previews the policy and `quality ci parity` compares tool versions.                                       |
| Test incremental CI offline | `quality ci incremental test` runs examples. Add `--fixtures ci/scenarios.json` for your own scenarios. Use Node.js 20 or newer.                                |
| Investigate failures        | `quality ci diagnose --evidence jobs.json --format json` reads saved job evidence. Use `quality ci flaky --help` to inspect repeated failures.                  |
| Review a change             | `quality impact plan --base origin/main` selects affected checks. `quality release status --since origin/main` checks release changes. Use the actual base ref. |
| Prepare a deployment        | `quality migrate` previews revision marker changes in Quality 6. `quality deploy plan` selects targets and may read remote state.                               |

Review repository commands before running checks, hooks or `quality ci local`
in an unfamiliar checkout. They can execute project code. Treat analyzer output
as data, including any suggested commands.

Use `--write`, `quality fix`, `quality format` and hook installation only when
edits are intended. Review the diff. Commands such as `quality ci diagnose --pr`
and `quality release doctor --pr` query GitHub. Check authorization before
sending data, opening a PR, publishing a release or running a deployment.
Even `quality release publish --dry-run` reads remote state.

## Read the documentation programmatically

The documentation site publishes AI-readable resources that stay synchronized
with these pages during every build:

- [`/llms.txt`](/llms.txt) is the compact documentation index.
- [`/llms-full.txt`](/llms-full.txt) contains the complete documentation in one
  Markdown document.
- Every documentation page is also available as Markdown by replacing its
  trailing slash with `.md`, such as [`/commands.md`](/commands.md).

`/llm.txt` is provided as a compatibility copy for tools that look for the
singular filename. New integrations should prefer the standard `/llms.txt`.

## Add repository instructions

Preview the recommended Markdown from the root of the repository you want
to configure. The first command only prints the text. Run the second to
create or update `AGENTS.md`.

```bash
quality instructions --format agents
quality instructions --write
```

Quality preserves text outside its managed section. After an upgrade, repeat
the preview and write steps, then review the diff. Keep project-specific
instructions outside the markers because Quality replaces everything between
them.

If you already have an unmanaged `## Code quality` heading, Quality stops.
Either maintain the guidance by hand or put `<!-- quality-instructions:start -->`
and `<!-- quality-instructions:end -->` around the text you want Quality to
manage. Fix incomplete, reversed or duplicate markers before retrying.
Quality refuses to replace a symbolic link.

The instructions cover CLI selection, checks, permissions, CI and release
readiness, and pull requests. Keep the repository’s own setup commands and
approval rules alongside them. Report a check as passed only after seeing it
pass on the final commit.

## Use structured output

An agent gets this format without asking: when Quality recognizes the coding
agent running it, `quality check`, `quality format`, `quality fix` and
`quality doctor` print the agent report unless `--format` says otherwise, and
`--help` has no colors. For `check`, `format` and `fix`, a machine-readable
`output` in `quality.yml`, such as `json` or `sarif`, is kept, because a program
reads it; `quality doctor` does not read that setting.

Quality recognizes Claude Code, Cursor, Codex, Gemini CLI, Amp, Qwen Code,
Augment, Cline, OpenCode and Antigravity by the variables they set, and the
shared `AGENT` and `AI_AGENT` variables. `QUALITY_AGENT=0` says a person is
running Quality whatever else is set, and `QUALITY_AGENT=1` says an agent is.
Pass the format explicitly in instructions so agents Quality does not recognize
get it too:

```bash
quality doctor --format agent
quality check --changed --format agent
quality check --format agent
```

The agent format groups diagnostics by file, separates code findings from
environment and toolchain problems, and includes focused rerun commands.
When a failed check needed other tasks in the run, its suggested `--only` list
includes those prerequisites. For example, a failed metadata audit can rerun
the build that generates the pages it reads.

The report is bounded to 50 diagnostics, 50 tool entries, and eight lines of otherwise
unstructured failure output per adapter. Individual messages are also bounded
and normalized to one line. Analyzer messages are explicitly identified as
untrusted repository or tool output.

The format does not change which analyzers run, their exit status, the selected
severity thresholds, or baseline behavior. Use JSON when an integration needs
the complete versioned report instead of a compact agent context:

```bash
quality doctor --format json
quality check --format json
quality check --changed --format json
```

For JSON consumers, validate `schema_version` and read `ok` when present.
Keep the process exit status too, since a startup failure can leave no report.
Quality reports and fails on warnings by default, even when the analyzer
exits successfully. `--strict` includes informational findings. Keep the
repository’s thresholds when rerunning a check.

### Read the validation result

A passing run can still be partial. Both the agent report and JSON say how much
the run covered.

- `validation.complete` is true only when every applicable check ran.
- `validation.coverage` is `complete`, `quick`, `narrowed`, `empty` or
  `incomplete`. `validation.reasons` explains why.
- `validation.next_command` suggests the next step, such as `quality check`
  after a quick run or `quality doctor` for missing tools.
- `validation.disabled` lists checks turned off in `quality.yml` with their
  reasons. A check disabled since `validation.comparison_base` has
  `newly_disabled: true`.
- `validation.impact` lists the CI nodes from `quality-impact.json` that the
  change affects. Quality plans them and runs none.

A regular `quality check` can be complete. Runs narrowed with `--changed`,
`--only` or `--exclude` are partial. Use `quality check --quick` for
iteration and the regular `quality check` before handoff. Use `quality fix`
only when edits are intended, and inspect the resulting changes afterward.

## Configure `quality.yml` safely

Generated configuration declares the published
[`quality.yml` JSON Schema](/quality.schema.json). Editors that support the
YAML language-server schema comment can validate keys and values while a human
or agent edits the file.

Preview the setup without writing a file. The policy goes to standard output
and the other details to standard error.

```bash
quality init --dry-run
```

The CLI also rejects unknown keys, any `enabled: false`, `check: false` or
`required: false` without a `reason`, and `profile: minimal` without a
`profile_reason`. Ask the owner for the reason before weakening a check. Never
invent one.

## Why there is no MCP server

Coding agents with terminal access can already invoke the local `quality` CLI.
An MCP wrapper would duplicate that interface without changing the checking
path. MCP becomes useful only if `quality` later needs to expose remote data or
operations, such as organization policies, historical reports, or
cross-repository queries.

## Review pull requests

Add this job to a workflow triggered by `pull_request`. Store your provider API
key as the repository secret `QUALITY_REVIEW_API_KEY`. Replace the SHA placeholder
with a reviewed Quality commit that contains `actions/review`. The job reads the
diff between the event's base and head commits directly from GitHub.

```yaml
jobs:
  review:
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
      - uses: santi020k/quality/actions/review@<reviewed-release-commit-sha>
        with:
          provider: openai
          model: gpt-6.2-sol
          api-key: ${{ secrets.QUALITY_REVIEW_API_KEY }}
          max-input-tokens: 12000
          max-output-tokens: 16000
```

For a summary-only review without writing this job yourself, call the
[shared read-only review workflow](/github-actions/#share-a-read-only-review).

Choose a text model available to your provider account. The Action passes the
model ID to the provider on each request.

| Provider input | Example model IDs                      | Model catalog                                                                     |
| -------------- | -------------------------------------- | --------------------------------------------------------------------------------- |
| `openai`       | `gpt-6.2-sol`, `gpt-6.3-astra`         | [OpenAI models](https://developers.openai.com/api/docs/models)                    |
| `anthropic`    | `claude-sonnet-5-6`, `claude-opus-5-6` | [Claude models](https://platform.claude.com/docs/en/about-claude/models/overview) |
| `gemini`       | `gemini-4-neon`, `gemini-4-carbon`     | [Gemini models](https://ai.google.dev/gemini-api/docs/models)                     |

The selected provider receives the review instructions, PR diff, and any
supplied Quality findings for token counting. The diff leaves out generated
files, which a code review cannot judge: build output such as `dist/`, `build/`,
`out/`, `target/` and `coverage/`, `node_modules/`, lockfiles, source maps,
minified files, logs, images, PDFs, fonts, archives and WebAssembly. The file list
can still include their names. The summary counts the omitted files.
List more files in `exclude`, one pattern per line in `.gitignore`
style, and start a pattern with `!` to review a file the list leaves out:

```yaml
exclude: |
  apps/site/public/og/
  tests/fixtures/*.json
  !dist/install.sh
```

As in `.gitignore`, a pattern without a slash, such as `fixtures`, matches a file
or folder with that name at any depth. A pattern with a leading or inner slash,
such as `/docs` or `apps/site/public/og/`, matches from the repository root. A
trailing slash matches only folders, `**` spans folders, and lines starting with
`#` are comments. Paths with spaces work as written.

The model can't read files the PR doesn't change, so the provider also receives
the names of the files in the head commit, one folder at a time. The folders of
changed files and their parent folders come first. The list takes about a tenth
of `max-input-tokens`, and at most 32 KiB, so a large repository is listed in
part. A file that a change refers to but doesn't touch, such as a README named in
a manifest, is then not reported as missing.

The Action defaults to 12,000 input tokens and 16,000 output tokens. If the
provider counts more than `max-input-tokens`, the Action removes whole files,
largest first, and counts again. The summary lists up to ten omitted files.
Quality skips generation if no changed file fits alongside the findings and
file list, or if the fourth count still exceeds the input limit.

The Action requests one review with `max-output-tokens` as the output limit.
Reasoning tokens count toward this budget. When a model
reaches the limit, the review is skipped and the summary names the stop reason,
such as `max_tokens` for Claude, `max_output_tokens` for OpenAI, or `MAX_TOKENS`
for Gemini. Raise the limit if that happens. The summary and the
`input-tokens` and `output-tokens` outputs show the provider's actual
generation usage, which can differ from its preflight count. Each workflow
rerun has its own limits. [OpenAI token counting](https://developers.openai.com/api/reference/resources/responses/subresources/input_tokens/methods/count) · [Claude token counting](https://platform.claude.com/docs/en/build-with-claude/token-counting) · [Gemini token counting](https://ai.google.dev/api/tokens)

The review is shown as plain text, wrapped at 100 characters, with the
provider, model, and token usage in small print below it. Links, HTML, and
mentions in the model's answer stay literal. A review too long for a GitHub
comment shows its first 9,000 characters and says it was truncated.

By default the review appears in the workflow job summary. To also post a PR
review, set `publish-review: true` and grant the review job
`pull-requests: write`. Each completed invocation posts one comment tied to the
reviewed head commit.

With `anthropic`, the Action turns on Claude's server-side fallback. If a
safety classifier declines the review, for example on security-related code,
Claude reruns it in the same request on the model Anthropic recommends for that
refusal category. The usage line names the requested model and the model that answered.
The token counts include every attempt.
A refusal that has no fallback is skipped, and the summary names its category.
[Refusals and fallback](https://platform.claude.com/docs/en/build-with-claude/refusals-and-fallback)

### Review a large release

Check the job summary for omitted files before raising `max-input-tokens`.
Leave room in the model’s context window for `max-output-tokens`. Estimate
cost using both input and output rates from the provider’s catalog. Each push
can trigger another review.

The shared workflow has a ten-minute timeout. If a large review needs more
time, use the [review Action directly](#review-pull-requests) in your own job
and set `timeout-minutes` there.

### Run more than one reviewer

Add a reviewer step for each provider, each with its own secret. Every step
counts tokens and calls its model separately, writes its own section of the job
summary, and with `publish-review: true` posts its own comment, so you pay for
each reviewer. The small print under each review names its provider, model and
token usage.

```yaml
steps:
  - uses: santi020k/quality/actions/review@<reviewed-release-commit-sha>
    with:
      provider: anthropic
      model: claude-opus-5-6
      api-key: ${{ secrets.ANTHROPIC_API_KEY }}
  - uses: santi020k/quality/actions/review@<reviewed-release-commit-sha>
    with:
      provider: openai
      model: gpt-6.2-sol
      api-key: ${{ secrets.OPENAI_API_KEY }}
```

The steps do not depend on each other. A step whose key is empty is skipped.
A provider that rejects the request, for example because the account is out of
credits, leaves a warning with the HTTP status and the provider's error type,
such as `insufficient_quota` or `billing_error`, and the next step still runs.
Give each step an `id` to read its `status` and token outputs.

### Include findings from the quality job

Upload the report after the Quality step (here its step ID is `quality`). This
condition includes runs where the analyzers found problems.

```yaml
- name: Save review findings
  id: findings
  if: ${{ !cancelled() && steps.quality.outputs.sarif != '' }}
  uses: actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9 # v7.0.2
  with:
    name: quality-findings
    path: ${{ steps.quality.outputs.sarif }}
    retention-days: 1
```

Expose the uploaded artifact's ID as an output of the quality job. It stays
empty when Quality could not produce a report, such as after a configuration
error.

```yaml
outputs:
  review-artifact: ${{ steps.findings.outputs.artifact-id }}
```

In the review job, add `needs: quality` (the quality job ID) and
`if: ${{ !cancelled() && github.event_name == 'pull_request' && github.event.pull_request.head.repo.full_name == github.repository && needs.quality.outputs.review-artifact != '' }}`,
so the review is skipped instead of failing when there is no report to download.
Download the report by ID before the reviewer step, then add
`sarif: findings/quality.sarif` to the reviewer's inputs. This path assumes the
Quality Action's default SARIF filename.

```yaml
- uses: actions/download-artifact@9000827ccba6bdab643e8b6fd33ac0654aef8333 # v8.0.2
  with:
    artifact-ids: ${{ needs.quality.outputs.review-artifact }}
    path: findings
```

Keep the provider key scoped to the reviewer step and run that job on a fresh
runner. It needs neither a checkout nor an install. The provider receives the
tool names, completion flags and reported diagnostics alongside the diff.

The `status` output is `reviewed`, `skipped`, or `error`. The summary explains
skips such as fork PRs, a missing key, an empty diff, an exceeded input budget,
or an incomplete answer. Diffs over 32 MiB, file trees over 32 MiB and SARIF
reports over 4 MiB are skipped. A diff over 16 MiB without its generated files
is not skipped: its largest files are left out first, as above.
Provider and publishing errors are advisory. Continue to require the
deterministic Quality job for merge decisions.

## Set up a repository without a package manager

Use the standalone CLI to [add repository instructions](#add-repository-instructions).
`quality doctor` reports relevant Rust, Xcode and Android toolchains, explicit
task overrides and nested worktrees. Android platform detection reads literal
Gradle declarations. A license file alone cannot guarantee acceptance of every
SDK license. After a failed pre-commit hook, review any index changes and inspect
the suggested backup before applying it in a clean checkout.
