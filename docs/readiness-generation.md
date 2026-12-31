# Generating a readiness policy

`quality ci readiness` writes the first draft of `quality-readiness.json` from your GitHub Actions
workflow files. It reads the files in the checkout and nothing else. It does not run a workflow
command, call GitHub or read Git history. The result goes through the same validation as a
hand-written policy, so `quality release doctor`, `quality ci parity` and `quality ci diagnose` accept
it unchanged.

```sh
quality ci readiness                                   # print the policy
quality ci readiness --write                           # create quality-readiness.json
quality ci readiness --write --force                   # replace it
quality ci readiness --workflow .github/workflows/ci.yml --workflow .github/workflows/e2e.yml
quality ci readiness --format json                     # policy and notes for scripts
```

Without `--workflow`, Quality reads every `.yml` or `.yaml` file directly in `.github/workflows`
that runs on `pull_request`. A workflow path is relative to the repository root. You can select it
with `--root PATH`. Write the policy to a different file with `--policy PATH`. Quality refuses to
replace an existing file unless you pass `--force`.

By default the policy is printed to standard output and the notes to standard error. You can
redirect the policy without the notes. With `--format json`, standard output holds one object with
`schema_version`, `written`, `policy`, `omitted` and `notes`.

## Workflows that discovery leaves out

Without `--workflow`, a valid workflow with no job that can be listed does not stop the preview. That
includes a workflow whose only job calls a reusable workflow that is not read, as described below.
Quality previews the other workflows and reports the workflow as omitted:

- a `workflow-omitted` note on standard error, after the `job-omitted` notes that explain it, and a
  closing `Omitted N of M discovered workflows` line
- the workflow path in the `omitted` array and the same notes in `notes` with `--format json`

An omitted workflow is never written. `--write` fails while discovery omits a workflow, because the
file would be incomplete without saying so. Preview without `--write`, then write the policy for the
workflows you want with `--workflow`, and add the omitted workflow by hand if releases need it.

Generation still fails in these cases:

- a workflow that you name with `--workflow` has no job that can be listed
- every discovered workflow is omitted
- any workflow is invalid, as listed under [What it does not guess](#what-it-does-not-guess)
- a local reusable workflow call is unsafe or its called workflow is invalid, as listed under
  [Reusable workflows](#reusable-workflows)

## What the generator reads

| Workflow                | Policy                                                                                   |
| ----------------------- | ---------------------------------------------------------------------------------------- |
| `name`                  | `workflow.name`. A workflow without one is named after its path, as on GitHub.           |
| File path               | `workflow.path`.                                                                         |
| `on`                    | `workflow.event` is `pull_request` when the workflow runs on it, or else its only event. |
| Each job                | One required job per display name.                                                       |
| Local `uses:` call      | One required job per called job, named `caller / called`. See below.                     |
| `needs`                 | `needs`, expanded to every matrix entry of the needed job.                               |
| One plain `run` command | `rerun`, the command that reproduces the job locally.                                    |
| Anything else           | `hosted_only: true`.                                                                     |

The display name is the job's `name`, or the job id when it has none. For a matrix job, GitHub
appends the values of each matrix entry in parentheses, such as `test (ubuntu-latest, 22)`. When the
name uses `${{ matrix.KEY }}`, Quality substitutes the values instead and appends nothing, as GitHub
does.

The matrix is expanded the way GitHub expands it. It takes every combination of the lists in key
order, removes the `exclude` entries, then applies `include`. An `include` entry extends each
combination whose list values it matches. It never overwrites a value from a list. An entry that
matches no combination becomes a new one. Numbers keep the form GitHub prints, so `3.10` becomes
`3.1`. Quote a version when the trailing zero matters.

A `rerun` command is taken only from a job whose single remaining `run` step is one plain command.
Dependency installation such as `pnpm install` or `npm ci` is skipped. The command must not use
quoting, variables, expressions, redirection or chaining. The step must not set `shell`,
`working-directory` or `if`. Quality never runs this command. The diagnostics only display it.

## Reusable workflows

GitHub reports each job of a called workflow as `CALLER / CALLED`. `CALLER` is the calling job's
`name`, or its id. `CALLED` is the called job's display name, with the same matrix rules as above.
Quality reads the called workflow when the call is written as a local file in the same directory:

```yaml
jobs:
  review:
    uses: ./.github/workflows/reusable-dependency-review.yml
```

When that file has one job named `Review dependency changes`, the policy lists
`review / Review dependency changes`. The job is `hosted_only` and uses the caller's `needs`. Notes
about called jobs, such as `job-optional` or `job-conditional`, name the calling job and start with
`called job ID in PATH`. The called workflow is read only as part of the call. It gets no policy of
its own unless it also runs on `pull_request`.

The called workflow is read as text and nothing in it runs. Quality reads only one level. It needs
every one of these:

- `uses` is exactly `./.github/workflows/FILE.yml` or `.yaml`, with no `@ref`, subdirectory, `..`,
  backslash or expression
- the file is a regular file, not a symbolic link, and its real path is in the repository's own
  `.github/workflows` directory
- the file is at most 1 MiB and is valid YAML with an `on: workflow_call` trigger and at least one job

A call that breaks one of these rules, a missing file and a workflow that calls itself are errors.
Generation then stops, even during discovery.

These calls are valid on GitHub, but their names cannot be settled from the files. Quality leaves the
calling job out with a `job-omitted` note:

- a call to another repository (`OWNER/REPO/PATH@REF`) or a computed `uses`
- a calling job with a `strategy`, `continue-on-error`, or a `name` with an expression
- a called workflow whose job calls another reusable workflow, or whose jobs `need` each other
- a called job whose name or matrix is only known while the workflow runs

## What it does not guess

A wrong job name would make every release look unready. When the name or result of a job is only
known while the workflow runs, the generator leaves the job out and records a `job-omitted` note.
That includes:

- a computed matrix, such as `matrix: ${{ fromJSON(...) }}` or any expression inside the matrix
- a computed `strategy`
- a name that uses an expression other than `${{ matrix.KEY }}`
- a matrix value that is a list or mapping, without a name that selects a scalar from it
- a reusable workflow call that is not read, as listed under [Reusable workflows](#reusable-workflows)
- a `continue-on-error` expression other than `${{ matrix.KEY }}`
- an empty matrix, or one with more than 256 entries, which GitHub rejects
- two jobs or matrix entries with the same display name, whose results cannot be told apart

Every job that the generator lists is required. It never writes `"required": false`, including for
`continue-on-error` jobs, so regenerating or combining workflows never turns a gate into a
diagnostic. Mark a job optional by hand, as described in
[Optional jobs](release-readiness.md#optional-jobs).

A job that needs an omitted job inherits that job's own dependencies. The dependency order stays
intact. When no job remains, the workflow is omitted during discovery. Generation fails when you
named the workflow with `--workflow`. Either way, you write its policy by hand.

Invalid workflows are errors rather than notes. These include YAML that does not parse, a missing
`on` or `jobs`, an invalid job id, a `needs` entry that names an unknown job or the job itself, and
a `needs` cycle.

## Notes

Every note names the workflow and usually the job id. Review each one before you commit the policy.

| Note               | Meaning and action                                                                                                                 |
| ------------------ | ---------------------------------------------------------------------------------------------------------------------------------- |
| `job-omitted`      | Add the job by hand with the name GitHub shows in the Checks tab, if releases need it.                                             |
| `job-optional`     | The job or matrix entry sets `continue-on-error`, so it is left out. Add it by hand with `"required": false` to diagnose it.       |
| `job-gated`        | The required incremental gate validates the job selection. A reused success does not need a fresh job conclusion.                  |
| `job-conditional`  | The job has an `if`. A skipped required job blocks readiness. Remove it, or use a stable aggregate job, when skipping is expected. |
| `rerun-missing`    | The job is `hosted_only`. Replace that with a `rerun` command when it can run locally.                                             |
| `needs-inherited`  | The job's dependency on an omitted job was replaced by that job's dependencies.                                                    |
| `not-pull-request` | `quality release doctor --pr` reads only `pull_request` runs, so this workflow will be missing there.                              |
| `event-unpinned`   | Several events, none of them `pull_request`. Set `workflow.event` to require one.                                                  |
| `path-filtered`    | The workflow skips some pull requests. Keep it only if every release must run it.                                                  |
| `workflow-omitted` | Discovery left the whole workflow out, so `--write` refuses. Pick workflows with `--workflow` and write this one by hand.          |

## Migrating a hand-written policy

1. Print a draft and compare it with the current file:

   ```sh
   quality ci readiness > /tmp/readiness.json
   diff quality-readiness.json /tmp/readiness.json
   ```

2. Carry over what the generator cannot know. That covers `tools`, `environment`,
   `max_evidence_age_hours`, better `rerun` commands, `"required": false` on jobs you chose to make
   optional, and jobs listed in `job-omitted` notes. The
   generated file always sets `max_evidence_age_hours` to the default of 24 and leaves `tools` and
   `environment` empty.

   Jobs from a local reusable workflow are now generated as `caller / called`. If your file lists
   them by hand, compare the names and keep one entry for each. Earlier versions omitted these calls,
   and failed when a discovered workflow had only such a job. If the draft reports a
   `workflow-omitted` note, carry that workflow's hand-written entries over as well.
3. Remove jobs that releases do not depend on, such as conditional jobs that are expected to skip.
4. Write the result with `quality ci readiness --write --force` and reapply your edits, or edit the
   printed draft and save it yourself. When discovery omits a workflow, `--write` refuses. Pass
   `--workflow` for each workflow to generate, then add the omitted ones by hand.
5. Check that the policy loads and matches the latest run:

   ```sh
   quality ci parity
   quality release doctor --pr <number>
   ```

Regenerate after you rename a job, change a matrix or add a workflow. Regeneration replaces the
whole file, so keep your manual additions somewhere you can reapply them, or review the diff
before you commit.

## Incremental workflows

The generator recognizes Quality's incremental Action in both the plan job and a mandatory
`always()` gate. Use the same full commit pin on both steps. The gate must take the entire
needs context as `${{ toJSON(needs) }}` and depend on the plan and each selected job.
A job with the exact condition `fromJSON(needs.plan.outputs.jobs).<job>` is covered by the
gate. The generated policy keeps the plan and gate and records a `job-gated` note. Other
conditions remain subject to review. Verify that your repository requires the stable gate.
