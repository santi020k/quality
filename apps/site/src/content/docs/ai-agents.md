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

Print a ready-to-paste `AGENTS.md` section:

```bash
quality instructions --format agents
```

Add the output to the consumer repository's `AGENTS.md`. The command only
prints Markdown: it never creates or modifies the instruction file.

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
          max-output-tokens: 2048
```

Choose a text model available to your provider account. The Action passes the
model ID to the provider on each request.

| Provider input | Example model IDs                      | Model catalog                                                        |
| -------------- | -------------------------------------- | -------------------------------------------------------------------- |
| `openai`       | `gpt-6.2-sol`, `gpt-6.3-astra`         | [OpenAI models](https://developers.openai.com/api/docs/models)       |
| `anthropic`    | `claude-sonnet-5-5`, `claude-opus-5-5` | [Claude models](https://platform.claude.com/docs/en/models/overview) |
| `gemini`       | `gemini-3.8-flash`, `gemini-4-carbon`  | [Gemini models](https://ai.google.dev/gemini-api/docs/models)        |

The selected provider receives the review instructions, PR diff, and any
supplied Quality findings for token counting. Generation runs once if the
count fits `max-input-tokens`, with `max-output-tokens` passed to the model.
The defaults are 12,000 and 2,048 respectively. The summary and the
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
or an incomplete answer. Diffs over 256 KiB and reports over 4 MiB are skipped.
Provider and publishing errors are advisory. Continue to require the
deterministic Quality job for merge decisions.
