---

title: AI coding agents
description: Give coding agents a deterministic quality workflow without adding an AI service.
---

`quality` remains deterministic when an AI coding agent invokes it. The agent
runs the same local analyzers, configuration, and repository tasks as a human or
CI job; checking does not call an AI service.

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

Print ready-to-paste `AGENTS.md` sections:

```bash
quality instructions --format agents
```

Add the output to the consumer repository's `AGENTS.md`. The command only
prints Markdown: it never creates or modifies the instruction file.

The output has two sections. "Code quality" says which checks to run while
editing and before handoff. "Pull requests" says how to fill in the repository's
pull request template: write the summary from the branch, use
`quality impact plan` and `quality release status` when the repository has them
configured, and report a check as passed only after running it on the final
commit.

Keeping the instructions in the consuming repository makes its quality policy
visible to developers and compatible agents. Run the command again after a
`quality` upgrade to review the current recommendation.

## Use structured output

An agent gets this format without asking: when Quality recognizes the coding
agent running it, `quality check` and `quality doctor` print the agent report
unless `--format` says otherwise. For `quality check`, a machine-readable
`output` in `quality.yml`, such as `json` or `sarif`, is kept, because a program
reads it; `quality doctor` does not read that setting. `QUALITY_AGENT=0` turns
that off. Pass the
format explicitly in instructions so agents Quality does not recognize get it
too:

```bash
quality doctor --format agent
quality check --changed --format agent
quality check --format agent
```

The agent format groups diagnostics by file, separates code findings from
environment and toolchain problems, and includes focused rerun commands. It is
bounded to 50 diagnostics, 50 tool entries, and eight lines of otherwise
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

Use `quality check --changed` for iteration and the complete `quality check`
before handoff. Use `quality fix` only when edits are intended, and inspect the
resulting changes afterward.

## Configure `quality.yml` safely

Generated configuration declares the published
[`quality.yml` JSON Schema](/quality.schema.json). Editors that support the
YAML language-server schema comment can validate keys and values while a human
or agent edits the file.

Preview detected configuration without writing a file:

```bash
quality init --dry-run
```

Unknown keys are rejected by the CLI as well, so the schema improves authoring
but never replaces runtime validation.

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

Choose a text model available to your provider account. The Action passes the
model ID to the provider on each request.

| Provider input | Example model IDs                      | Model catalog                                                        |
| -------------- | -------------------------------------- | -------------------------------------------------------------------- |
| `openai`       | `gpt-6.2-sol`, `gpt-6.3-astra`         | [OpenAI models](https://developers.openai.com/api/docs/models)       |
| `anthropic`    | `claude-sonnet-5-5`, `claude-opus-5-5` | [Claude models](https://platform.claude.com/docs/en/models/overview) |
| `gemini`       | `gemini-3.8-flash`, `gemini-4-carbon`  | [Gemini models](https://ai.google.dev/gemini-api/docs/models)        |

The selected provider receives the review instructions, PR diff, and any
supplied Quality findings for token counting. The diff leaves out generated
files, which a code review cannot judge: build output such as `dist/`, `build/`
and `target/`, lockfiles, source maps, minified files, logs, images, fonts and
archives. The model gets only their names, and the summary says how many were
left out. List more files in `exclude`, one pattern per line in `.gitignore`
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

Generation runs once, with `max-output-tokens` passed to the model, after the
provider counts no more than `max-input-tokens`. A larger diff isn't skipped: the
review leaves out whole files, the largest first, and counts again, so a large
pull request still gets most of its files reviewed. The model gets the names of
the files left out, and the review lists up to ten of them above its text. Only
when no changed file fits next to the Quality findings and the file list is the
review skipped.
The defaults are 12,000 and 16,000 respectively. Current models reason before
they answer, and those tokens count toward `max-output-tokens`. When a model
reaches the limit, the review is skipped and the summary names the stop reason,
such as `max_tokens` for Claude, `max_output_tokens` for OpenAI, or `MAX_TOKENS`
for Gemini. Raise the limit if that happens. The summary and the
`input-tokens` and `output-tokens` outputs show the provider's actual
generation usage, which can differ from its preflight count. Each workflow
rerun has its own limits. [OpenAI token counting](https://developers.openai.com/api/reference/resources/responses/subresources/input_tokens/methods/count) · [Claude token counting](https://platform.claude.com/docs/en/build-with-claude/token-counting) · [Gemini token counting](https://ai.google.dev/api/tokens)

The review is shown as plain text, wrapped at 100 characters, with the
provider, model, and token usage in small print below it. Links, HTML, and
mentions in the model's answer stay literal.

By default the review appears in the workflow job summary. To also post a PR
review, set `publish-review: true` and grant the review job
`pull-requests: write`. Each completed invocation posts one comment tied to the
reviewed head commit.

With `anthropic`, the Action turns on Claude's server-side fallback. If a
safety classifier declines the review, for example on security-related code,
Claude reruns it in the same request on the model Anthropic recommends for that
refusal category. The usage line then names both models, such as
`claude-opus-5-5 → claude-opus-4-8`, and the token counts include every attempt.
A refusal that has no fallback is skipped, and the summary names its category.
[Refusals and fallback](https://platform.claude.com/docs/en/build-with-claude/refusals-and-fallback)

### Review a large release

A release PR can carry weeks of changes. Without its generated files, the
Quality 4.0.0 release is about 225 files and 2 MB of diff, roughly 600,000 to
700,000 tokens. With the usual limit, the review covers the files that fit and
names the rest. To review all of it, raise `max-input-tokens` for that PR only,
up to the model's context window less `max-output-tokens`. Claude Opus 5.5 has a 1,000,000-token
window, and at its price of $4 per million input tokens such a review costs about
$3 for each push. Generation can take several minutes, so allow the review job
at least 25 minutes.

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
      model: claude-opus-5-5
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
or an incomplete answer. Diffs over 32 MiB, or over 16 MiB without their
generated files, and reports over 4 MiB are skipped.
Provider and publishing errors are advisory. Continue to require the
deterministic Quality job for merge decisions.

## Set up a repository without a package manager

Run `quality instructions --write` to maintain a marked section in `AGENTS.md`.
Quality preserves surrounding text and stops on orphaned or duplicate markers.
If you already maintain a code quality section, review `quality instructions`
before adding the markers `<!-- quality-instructions:start -->` and
`<!-- quality-instructions:end -->` around the text you want Quality to own.

`quality doctor` reports relevant Rust, Xcode and Android toolchains, explicit
task overrides and nested worktrees. Android platform detection reads literal
Gradle declarations. A license file alone cannot guarantee acceptance of every
SDK license. After a failed pre-commit hook, review any index changes and inspect
the suggested backup before applying it in a clean checkout.
