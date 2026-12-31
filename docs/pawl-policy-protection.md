# Pawl policy protection

Quality 6's reusable pnpm workflow (`.github/workflows/reusable-pnpm-ci.yml`) protects a
repository's Pawl policy on pull requests. This page describes what the workflow does and the
contract that Pawl 2 must meet for it to work. The workflow's `Protect the Pawl policy` step
and `scripts/pawl-policy-protection.test.mjs` are the reference.

## What the workflow does

On `pull_request` and `pull_request_review` events, after the repository command and before it
records the validated revision, the workflow:

1. Fails closed unless the event names a full base commit
   (`github.event.pull_request.base.sha`), the checkout is not shallow (`fetch-depth: 0`), the
   base commit is present and shares history with `HEAD`, and `HEAD` or its second parent (the
   merge ref) is `github.event.pull_request.head.sha`.
2. Fails when the base revision used Pawl but the pull request no longer does, because Pawl
   could not compare the policy. A pull request that removes Pawl needs an administrator to
   bypass the check.
3. Reads `pawl --version`. Pawl 1 cannot compare policies. With `pawl-policy-protection: auto`,
   the default, Pawl 1 passes with a warning. With `required` it fails. Either way it fails
   when the base revision's lockfile (`cache-dependency-path`) installs Pawl 2 or later, so a
   pull request cannot downgrade Pawl to skip the comparison.
4. Runs the full check, `pawl check --ci`. The comparison runs in addition to it. It never
   replaces it.
5. Runs `pawl check --ci --format json --since <base> --protect-policy`, where `<base>` is the
   full base commit SHA. It writes the report to `$RUNNER_TEMP`, outside the checkout.
6. Passes only when the comparison exits 0 with no findings or setup issues. When the only
   blocking findings are `pawl/no-weaker-policy` or `pawl/no-baseline-growth`, it also passes
   on a `pull_request_review` event that records an independent approval of this revision.
   Every other finding fails, whoever approves.

An independent approval is the review that GitHub wrote to `GITHUB_EVENT_PATH`, with:

- `action` `submitted` and `review.state` `approved`;
- a reviewer whose `type` is `User` and whose numeric `id` differs from the pull request
  author's;
- `review.author_association` `OWNER`, `MEMBER` or `COLLABORATOR`;
- `review.commit_id` and `pull_request.head.sha` equal to the checked head, and
  `pull_request.base.sha` equal to the compared base.

Pawl never receives an approval. Commit messages, trailers, repository files and environment
variables cannot approve a change.

## The contract Pawl 2 must meet

Quality needs the following from `pawl check --ci --format json --since <base> --protect-policy`.

### Arguments

- `--since <base>` takes a full commit SHA, 40 or 64 hexadecimal characters. Pawl reads the
  policy and the baseline at that commit from Git history. It must not use the working tree or
  a remote ref instead.
- `--protect-policy` compares the policy and the baseline at `HEAD` with those at `<base>`.
- When `<base>` is missing from the history or cannot be read, Pawl reports a `setup` issue
  and exits 2. It must not fall back to a smaller comparison.
- `--version` prints the release as `major.minor.patch`, optionally after a name, such as
  `pawl 2.0.0`.

### Report

The report is Pawl's version 1 CI report, which Quality already parses
(`crates/quality-cli/src/diagnostics/pawl.rs`), with one more top-level field:

```json
{
  "reportVersion": 1,
  "policyComparedWith": "<the --since commit SHA, unchanged>",
  "findings": [],
  "setup": [],
  "baselined": 0,
  "engines": ["pawl"],
  "commands": [],
  "hasBaseline": true,
  "canShrinkBaseline": false,
  "nothingToCheck": false
}
```

- `reportVersion` stays `1`. The new field is additive, so Quality's existing Pawl task parser
  keeps reading plain `pawl check --ci --format json` reports from Pawl 1 and Pawl 2.
- `policyComparedWith` is present only when the comparison ran, and equals the `--since`
  argument byte for byte. Quality fails when it is missing or different, so a Pawl that ignores
  `--protect-policy` cannot pass.
- A weaker policy is a finding with `engine` `pawl`, `engineRule` `no-weaker-policy`,
  `rule` `pawl/no-weaker-policy` and `severity` `error`. A weaker policy turns off a rule,
  lowers its severity, widens an ignore, removes an engine or a preset, raises `maxWarnings`,
  or adds an exception. `file` and `line` point at the change.
- A larger baseline is a finding with `engineRule` `no-baseline-growth` and
  `rule` `pawl/no-baseline-growth`, as in Pawl 1.
- Every other finding keeps its own engine and rule. Quality never waives those.

### Exit status

- `0`: the comparison ran, and there are no findings at error severity and no setup issues.
- `1`: the comparison ran, and there are findings.
- `2`: setup issues, including a missing base. The report lists them under `setup`.

The exit status must agree with the report, as the existing Pawl parser already requires.

### Approvals

Under `--protect-policy`, Pawl must not accept approvals at all. A commit trailer such as
`Policy-Approved-By:`, a configuration entry, an environment variable or a file in the
repository must not downgrade, hide or remove a `no-weaker-policy` or `no-baseline-growth`
finding. The trusted CI that runs Pawl decides whether an independent reviewer approved the
change. The default is to fail.

## What the repository must configure

The workflow can only protect a policy that it runs on. Configure the repository so that a pull
request cannot remove the check:

- Call the reusable workflow, pinned to a release commit, with `fetch-depth: 0`, on both
  `pull_request` and `pull_request_review` (`types: [submitted]`). `quality ci github`
  generates this trigger.
- Make the job a required status check in a branch ruleset.
- Require pull request reviews. Require a code owner's review for `.github/workflows/`,
  `quality.yml`, `pawl.config.*`, `.pawl/`, `package.json` and the lockfile. Require approval
  of the most recent reviewable push.

A pull request that edits its own workflow can still change what runs for it. Code owner review
of `.github/workflows/` is what stops that, as it does for every other check.

## Known limits

- `author_association` records a relationship, not a permission. A `MEMBER` or `COLLABORATOR`
  may lack write access. The workflow cannot check permissions without an API call. The
  branch ruleset's required review and code owner rule are what limit approvals to people with
  write access.
- `merge_group` and `push` events do not run the comparison. The pull request must already
  have passed it.
- The Pawl 1 downgrade check reads pnpm lockfiles at `cache-dependency-path`. Other lockfile
  paths or patterns are not read.
