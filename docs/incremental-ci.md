# Incremental CI

`quality ci incremental plan` decides which jobs of a pull request workflow need to run before
GitHub schedules them. A job is skipped only when GitHub's Actions API shows that the same job
already succeeded, in the same workflow, for an earlier commit of the same pull request, and
nothing that job reads has changed since. Every other case runs the job.

The same rule applies below the job level. A job can declare its matrix [lanes](#lanes) and its
[steps](#steps), and each lane and step is reused or rerun on its own evidence. Explicit
[`needs`](#needs) between jobs, or between steps of one job, rerun dependents when a prerequisite
runs and pull in the prerequisites a running dependent consumes.

Quality 5 embeds the planner and [offline fixtures](testing-incremental-ci.md) in the CLI.
The CLI needs Node.js 20 or later. The [composite Action](../actions/incremental-ci/action.yml)
uses the same planner. Both interfaces work without maintaining scripts in your project.
For workflows, replace `QUALITY_SHA` below with a reviewed release commit. Keep the same pin
on the planner and the gate. The pinned gate needs no checkout. If you already use an impact
graph, [assign and execute nodes](../actions/impact-jobs/README.md) without copying commands.

## Contract

| Command                       | Purpose                                                        |
| ----------------------------- | -------------------------------------------------------------- |
| `quality ci incremental plan` | Select jobs. Writes step outputs.                              |
| `quality ci incremental gate` | Stable required check. Fails unless every selected job passed. |

`plan` options: `--config <path>` (default `.github/incremental-ci.json`) and `--full` to run every
job. `gate` takes no options; it reads the selection from the `plan` job's outputs.

The planning job id must be `plan`, and `plan` cannot be a configured job.

### Configuration

```json
{
  "workflow": "ci.yml",
  "shared": ["package.json", "pnpm-lock.yaml", "pnpm-workspace.yaml", ".nvmrc", ".node-version"],
  "ignore": ["**/*.md", "LICENSE"],
  "fullLabels": ["ci:full"],
  "maxRuns": 30,
  "jobs": {
    "lint": { "paths": ["src/**", "eslint.config.js"] },
    "test": { "name": ["Test (20)", "Test (22)"], "paths": ["src/**", "tests/**"] }
  }
}
```

| Field              | Required  | Meaning                                                                                                                                                                                               |
| ------------------ | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `workflow`         | yes       | Workflow file name in `.github/workflows/`. Only runs of this file count.                                                                                                                             |
| `jobs`             | yes       | Keys are the workflow's job ids (the keys of `needs`).                                                                                                                                                |
| `jobs.<id>.paths`  | see below | Globs the job reads. A change to one runs the job.                                                                                                                                                    |
| `jobs.<id>.node`   | see below | Impact graph node whose inputs the job reads. Requires `impact`.                                                                                                                                      |
| `jobs.<id>.nodes`  | see below | Several impact graph nodes, for a job that covers more than one. A nonempty list of unique node ids. Cannot be combined with `node`. Requires `impact`.                                               |
| `jobs.<id>.name`   | no        | Display name, or every matrix display name, as the Actions API reports it. Defaults to the id. All names must have succeeded in one run for that run to count. Each name must belong to one job only. |
| `jobs.<id>.fresh`  | see below | `true` runs the job on every event and never reuses a result.                                                                                                                                         |
| `jobs.<id>.needs`  | no        | Configured job ids this job consumes. See [Needs](#needs).                                                                                                                                            |
| `jobs.<id>.lanes`  | no        | Matrix lanes reused one by one. Replaces `name`. See [Lanes](#lanes).                                                                                                                                 |
| `jobs.<id>.steps`  | no        | Steps reused one by one. See [Steps](#steps).                                                                                                                                                         |
| `shared`           | no        | Dependency, toolchain and shared-input globs. A change runs every job.                                                                                                                                |
| `ignore`           | no        | Globs no job reads. A change to only these runs nothing.                                                                                                                                              |
| `fullLabels`       | no        | Pull request labels that force every job. Default `["ci:full"]`.                                                                                                                                      |
| `maxRuns`          | no        | Earlier runs inspected for a reusable success. Default `30`, maximum `100`.                                                                                                                           |
| `maxAgeHours`      | no        | Hours an earlier run stays reusable, counted from when it was created. A whole number from `1` to `168`. Default `4`. See [Slow workflows](#slow-workflows).                                          |
| `baseFromRunName`  | no        | Read the original base commit from the workflow run name. Defaults to `false`.                                                                                                                        |
| `baseFromPlanStep` | no        | Read the original base commit from a proof step name, so the run name can stay readable. Defaults to `false`. Cannot be combined with `baseFromRunName`.                                              |
| `releaseBranches`  | no        | Branch name prefixes, such as `"release/"`, that turn on [release qualification](#release-qualification). A nonempty list of unique literal prefixes. Off by default.                                 |

The configuration file and workflow file are shared inputs, including changes to the Action pin.

GitHub can return the latest pull request head and base on earlier runs. To reuse results
across pushes with Quality 6, use [the planning step](#readable-run-names).
Quality 6 deprecates `baseFromRunName` but continues to read it. For a Quality 5
planner, set `"baseFromRunName": true` and add this top-level field to the workflow.

```yaml
run-name: CI · PR ${{ github.event.pull_request.number }} · base ${{ github.event.pull_request.base.sha }}
```

Keep the final `base` and full commit SHA in the name. Use the event's base SHA directly
and keep user-supplied text out of the suffix. Runs without a matching base run again.

#### Readable run names

With Quality 6 or later, set `"baseFromPlanStep": true` and remove `baseFromRunName`.
Give the planning job the display name `Plan`. Its first step records the exact event
base for later runs. The run list can then show the purpose and pull request number.

```yaml
run-name: Check code quality · PR ${{ github.event.pull_request.number }}

jobs:
  plan:
    name: Plan
    runs-on: ubuntu-latest
    permissions:
      actions: read
      contents: read
    outputs:
      jobs: ${{ steps.plan.outputs.jobs }}
    steps:
      - name: Record PR base ${{ github.event.pull_request.base.sha }}
        if: github.event_name == 'pull_request'
        env:
          BASE_SHA: ${{ github.event.pull_request.base.sha }}
        run: |
          echo "Comparing against [${BASE_SHA:0:8}]($GITHUB_SERVER_URL/$GITHUB_REPOSITORY/commit/$BASE_SHA)." >> "$GITHUB_STEP_SUMMARY"
      - name: Check out the repository
        uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - name: Select required checks
        id: plan
        uses: santi020k/quality/actions/incremental-ci@QUALITY_SHA
```

Keep the step name exactly as shown and reserve the prefix `Record PR base ` for this step.
The planner reads the job records with its existing `actions: read` permission. It requires
one successful `Plan` job on the original head and exactly one successful recording step
with the full matching base SHA. Missing, duplicate, malformed or conflicting records
stop reuse from that run and older runs. The title cannot supply a missing base in this mode.
Changing the workflow and configuration causes a fresh run when you switch.

Every job must say what it reads, or that it never reuses a result. Give it non-empty `paths`, map
it with `node` (or `nodes`) to impact nodes that have inputs (their own, their consumers' or their
prerequisites'), or set `fresh: true`. An `always` impact node counts as `fresh`. A job with none of these fails the
plan step, because a reused result could hide a regression.

Display names must identify exactly one job. Two jobs that report the same name, including a job
whose default name (its id) equals another job's `name`, fail the plan step. So does a name listed
twice for one job. Give each workflow job, and each matrix lane, a unique `name`.

#### Migrating from version 4

Version 5 checks the configuration before looking up earlier results. Use this table to resolve plan errors.

| Error                                                       | Fix                                                                                       |
| ----------------------------------------------------------- | ----------------------------------------------------------------------------------------- |
| `jobs.<id> declares no inputs`                              | Add the globs the job reads to `paths`, map it to an impact `node`, or set `fresh: true`. |
| `jobs.<id> maps to impact node <node>, which has no inputs` | Add `inputs` to the node, add `paths` to the job, or set `fresh: true`.                   |
| `jobs.<a> and jobs.<b> both use the display name`           | Rename one workflow job and update its `name` in the configuration.                       |
| `jobs.<id>.name lists "<name>" twice`                       | Remove the duplicate entry.                                                               |
| `jobs.<id>.node requires a top-level "impact"`              | Add `"impact": "quality-impact.json"` or remove `node`.                                   |
| `jobs.<id> sets both "node" and "nodes"`                    | Move the `node` id into `nodes` and remove `node`.                                        |
| `jobs.<id>.nodes must list at least one impact node id`     | List the node ids, or remove `nodes`.                                                     |
| `jobs.<id>.nodes lists "<node>" twice`                      | Remove the duplicate entry.                                                               |
| `jobs.<id> sets both "name" and "lanes"`                    | Move each matrix display name into `lanes.<lane>.name` and remove `name`.                 |
| `jobs.<id>.lanes.<lane> declares no inputs`                 | Add `paths` to the job or the lane, map one to an impact node, or set `fresh: true`.      |
| `jobs.<id>.steps.<step> declares no inputs`                 | Add `paths` to the job or the step, map one to an impact node, or set `fresh: true`.      |
| `jobs.<id>.steps.<a> and jobs.<id>.steps.<b> both use`      | Give each workflow step a unique `name:` and list it in `steps.<step>.name`.              |
| `... needs lists unknown job` or `unknown step`             | Use a configured job id, or a step id of the same job. `plan` is never a configured job.  |
| `jobs needs form a cycle` or `jobs.<id>.steps needs form`   | Remove the edge that closes the loop shown in the message.                                |
| `which differ only by case`                                 | Rename one job, lane, step or matrix key. Actions matches these keys case-insensitively.  |
| `"<id>" is not a selectable job id`                         | Rename the job. `plan` is reserved in any case, such as `Plan`.                           |
| `matrix cannot set "<key>"`                                 | Rename the matrix key. `lane` is reserved in any case, such as `Lane`.                    |

If a job checks both the CLI and site, use `"nodes": ["rust", "site-build"]`. Remove any
`paths` already covered by those nodes and keep extra globs for files outside the graph.
Existing single-node jobs can keep `node`.

The `plan` and `gate` commands, their options and their existing outputs (`jobs`, `full` and
`run-<id>`) are unchanged, and version 1 impact graphs are still supported. A configuration
that passes validation can still omit `lanes`, `steps` and `needs`. The new `steps`, `matrix` and
`selection` outputs are additive. See [Adopting lanes, steps and needs](#adopting-lanes-steps-and-needs).
Runs with more than 100 jobs can now reuse results without any configuration change. See
[Large workflows](#large-workflows).

Globs are matched against repository-relative paths: `*` and `?` stay within one path segment,
`**` spans segments, and a pattern without wildcards matches that file or everything below that
directory.

### Plan outputs

Written to `$GITHUB_OUTPUT`:

| Output      | Value                                                                                                                  |
| ----------- | ---------------------------------------------------------------------------------------------------------------------- |
| `jobs`      | JSON object, job id to `true` (run) or `false` (reuse). A job with lanes or steps runs when any of them runs.          |
| `run-<id>`  | `true` or `false` for each job id.                                                                                     |
| `full`      | `true` when every job runs because of a full-run trigger.                                                              |
| `steps`     | JSON object for jobs with `steps`: step id to boolean, or lane id to step id to boolean when the job also has `lanes`. |
| `matrix`    | JSON object for jobs with `lanes`: a strategy matrix, `{"include": [...]}`, of the lanes to run.                       |
| `selection` | Versioned JSON report (`version: 1`) with `full`, `jobs`, `reasons`, `steps`, `matrix` and per-unit `units` decisions. |
| `metrics`   | Rerun and reuse counts, rerun causes and estimated runner time saved. See [Metrics](#metrics).                         |
| `release`   | Only with `releaseBranches` on `pull_request`: `ready`, `draft`, `uncertain` or `not-release`.                         |

`selection` also includes `metrics`. Every value is single-line JSON. Jobs without lanes or steps do not appear in `steps`, `matrix` or
`selection.units`. Read `selection` from tools, not from shell scripts: its reasons include file names
from the pull request, so never interpolate them into a `run:` command.

A reason table, with one row per job and one row per lane or step, goes to `$GITHUB_STEP_SUMMARY`
and standard output. A metrics line and a table of rerun causes follow it.

In that table, a reused result names the commit that passed it by an 8-character ID linked to
the commit page on `GITHUB_SERVER_URL` (default `https://github.com`). Without a valid `https://`
server URL the ID is shown without a link. The `selection` reasons keep the 7-character ID, and
the planner always compares full commit SHAs.

### Metrics

```json
{
  "jobs": { "total": 4, "rerun": 1, "reused": 3 },
  "units": { "total": 6, "rerun": 2, "reused": 4 },
  "misses": { "input-changed": 1, "fresh": 1 },
  "saved": { "seconds": 300, "measured": 3, "unmeasured": 0 }
}
```

- `jobs`: configured jobs. A job counts as rerun when any of its lanes or steps runs.
- `units`: jobs, lanes and steps as the planner decides them. See
  [Lanes, steps and needs](#lanes-steps-and-needs).
- `misses`: rerun units by cause. Causes with no units are omitted.
- `saved`: runner time of reused results, in whole seconds, measured from the earlier run that
  authorized each reuse.

Rerun causes:

- `full-run`: a non-`pull_request` event, `--full` (the Action's `full` input), a full label, or
  [release qualification](#release-qualification).
- `history-unavailable`: the Actions API could not be read, so every unit runs.
- `fresh`: the job, lane or step is `fresh`.
- `no-history`: no earlier run with the same base passed the unit, or its creation time is unreadable.
- `expired`: the only earlier results are older than `maxAgeHours`.
- `previous-failure`: the earlier result failed, was cancelled, missing or incomplete.
- `ambiguous`: the earlier run reported the job or step name more than once.
- `comparison-unavailable`: the earlier head cannot be compared, for example after a force push or
  rebase, or when a large comparison cannot be completed locally.
- `shared-input`: a `shared`, workflow, configuration or impact graph input changed.
- `input-changed`: a path or impact input of the unit changed.
- `unclassified-path`: a changed file matches no configured path or `ignore` glob.
- `needs`: a configured `needs` edge pulled the unit in.

The saving is an estimate from the `started_at` and `completed_at` times the Actions API reported
for the reused result. It is never counted twice:

- When nothing in a job (or in one lane) runs, the whole record is saved once, including setup
  steps such as checkout and install. Its steps are not added on top. A job without lanes that
  reports several matrix names counts each record. When its units reuse different runs, the
  newest of those runs supplies the duration.
- When part of a job or lane runs, only its reused steps count, because the job still starts and
  runs its setup steps.

`saved.measured` is the number of estimates that had timing. `saved.unmeasured` is the number of
reused jobs, lanes or steps without readable times, which add nothing to `seconds`. Full runs
report `0` for all three. The metrics never affect which units run.

### Environment

`plan` reads only GitHub-provided values: `GITHUB_TOKEN` (or `GH_TOKEN`), `GITHUB_REPOSITORY`,
`GITHUB_EVENT_NAME`, `GITHUB_EVENT_PATH`, `GITHUB_RUN_ID`, `GITHUB_OUTPUT`,
`GITHUB_STEP_SUMMARY`, and optionally `GITHUB_API_URL` and `GITHUB_SERVER_URL` (for summary
commit links). The token needs `actions: read` and `contents: read`.

To force a full run, pass `--full` to `plan` or set the Action's `full` input to `true`. The Action
accepts only `true` or `false` for `full`. `plan` no longer reads `INCREMENTAL_CI_FULL`, and fails
with guidance when it is set to anything other than an empty value or `false`, so a requested full
run is never silently skipped.

`gate` reads `INCREMENTAL_CI_NEEDS`, which must be `${{ toJSON(needs) }}`.

## Workflow

```yaml
name: CI
on:
  pull_request:
  push:
    branches: [main]
  workflow_dispatch:

permissions:
  actions: read
  contents: read

concurrency:
  group: ci-${{ github.event.pull_request.number || github.ref }}
  cancel-in-progress: true

jobs:
  plan:
    runs-on: ubuntu-latest
    outputs:
      jobs: ${{ steps.plan.outputs.jobs }}
    steps:
      - name: Check out the repository
        uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - name: Select required checks
        id: plan
        uses: santi020k/quality/actions/incremental-ci@QUALITY_SHA

  lint:
    needs: plan
    if: fromJSON(needs.plan.outputs.jobs).lint
    runs-on: ubuntu-latest
    steps:
      - run: echo lint

  test:
    needs: plan
    if: fromJSON(needs.plan.outputs.jobs).test
    name: Test (${{ matrix.node }})
    strategy:
      matrix:
        node: [20, 22]
    runs-on: ubuntu-latest
    steps:
      - run: echo test

  ci:
    name: CI
    needs: [plan, lint, test]
    if: always()
    runs-on: ubuntu-latest
    steps:
      - name: Verify required checks
        uses: santi020k/quality/actions/incremental-ci@QUALITY_SHA
        with:
          command: gate
          needs: ${{ toJSON(needs) }}
```

Make only the `CI` gate job a required status check. Its name never changes, it always runs, and
it passes only when `plan` succeeded, every selected job succeeded, and every unselected job was
skipped or succeeded. Every configured job must be listed in the gate's `needs`, and any other job
listed there must succeed.

The gate requires a nonempty JSON object in the `plan` job's `jobs` output. Each selectable job
id must occur once with a boolean value. The gate rejects reserved ids such as `plan`. An object
with all values set to `false` is valid when every job can reuse a result. The action also
requires the `needs` input.

A selectable job that needs another selectable job must not inherit its skip. Use
`if: ${{ !cancelled() && !failure() && fromJSON(needs.plan.outputs.jobs).build }}` for it.

Full labels are read from the event payload. Pull request workflows do not start on `labeled` by
default, so the label applies from the next push, or add `labeled` to `pull_request.types`.

## Selection rules

The plan runs every job when any of these hold:

- The event is not `pull_request` (pushes, `workflow_dispatch`, `merge_group`, release and publish
  workflows always verify the full commit).
- `--full` (the Action's `full: true` input) or a configured full label is present.
- The Actions API cannot be read, or returns an unexpected response. The plan still succeeds, so
  the failure costs time, not correctness. This includes inconsistent job pages and runs with more
  than 1000 jobs (see [Large workflows](#large-workflows)).

Otherwise each job is decided on its own:

1. Look up earlier runs by workflow, PR number, head repository and branch. Require the same
   base SHA. By default, the head in the PR metadata must also match the run's head. With
   `baseFromRunName`, the run name supplies the base and the run's own `head_sha` identifies
   the tested commit. With `baseFromPlanStep`, the run's one proof step supplies the base
   instead (see [Readable run names](#readable-run-names)). Results expire `maxAgeHours` after the run was created (four hours by default).
2. Each required display name must appear exactly once for a pass to count. Duplicate names in
   GitHub's results force a fresh run of the affected job. Every matrix lane must have succeeded
   on that run's head. A failed, missing, cancelled or
   incomplete result forces a retry. Only a skipped job can lead to an older success.
3. Compare against the earlier successful head. If it is no longer an ancestor, run the job.
4. Count both sides of renames. A changed base invalidates the result because PR jobs test a merge.
5. The job runs when a changed file matches `shared`, matches the job's `paths` or impact inputs,
   or matches no job, `shared` or `ignore` glob (unknown paths run). A comparison reaching
   GitHub's 300-file limit triggers a local Git comparison of the two exact commits. The CLI
   and Action use the full list only if it includes every path GitHub reported. Missing history,
   unreadable paths, a timeout or output over 8 MiB runs the job. A checkout that already has
   both commits can benefit without another fetch. Keep shallow checkouts where that costs less.
6. `fresh` jobs always run.
7. Jobs with `lanes` or `steps` apply rules 1 to 6 to each lane and step separately, with the
   job's inputs added to each. The job runs when any of them runs.
8. Configured `needs` are applied last: dependents of anything that runs, then the prerequisites
   of everything that runs.

Consecutive pushes work because a skipped job is never a success: the next push compares against
the last commit where the job actually ran and passed, so changes from every intermediate push are
included. A cancelled run counts only for the jobs that finished successfully before cancellation.

### Trust boundaries

- Only job conclusions from the Actions API are trusted, plus, with `baseFromPlanStep`, the name
  and conclusion of the one proof step. Caches, artifacts, commit statuses and anything a pull
  request can write are never consulted.
- The workflow and configuration are shared inputs, so a pull request that edits
  the selection logic runs every job.
- Toolchain and dependency files must be listed in `shared`. List every file that changes how a job
  behaves, such as lockfiles, `.nvmrc`, `rust-toolchain.toml`, and shared configuration.

## Lanes, steps and needs

A unit is the smallest result the planner reuses: a job, one lane of a job, or one step of a job
(in one lane, when the job has both). Each unit needs its own verified success. A placeholder,
a skipped unit or a success on another head never counts.

The `plan` job exposes the extra outputs to the jobs that read them:

```yaml
plan:
  runs-on: ubuntu-latest
  outputs:
    jobs: ${{ steps.plan.outputs.jobs }}
    steps: ${{ steps.plan.outputs.steps }}
    matrix: ${{ steps.plan.outputs.matrix }}
  steps:
    - name: Check out the repository
      uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
      with:
        persist-credentials: false
    - name: Select required checks
      id: plan
      uses: santi020k/quality/actions/incremental-ci@QUALITY_SHA
```

### Lanes

List each matrix lane under `lanes` instead of listing display names under `name`:

```json
{
  "workflow": "ci.yml",
  "jobs": {
    "test": {
      "paths": ["src/**", "tests/**"],
      "lanes": {
        "node20": { "name": "Test (20)", "matrix": { "node": 20 } },
        "node22": { "name": "Test (22)", "matrix": { "node": 22 }, "paths": ["tests/node22/**"] }
      }
    }
  }
}
```

| Field                       | Required | Meaning                                                                               |
| --------------------------- | -------- | ------------------------------------------------------------------------------------- |
| `lanes.<lane>.name`         | yes      | The lane's display name as the Actions API reports it. Unique across every job.       |
| `lanes.<lane>.matrix`       | no       | Matrix values for the lane: strings, numbers or booleans. The key `lane` is reserved. |
| `lanes.<lane>.paths`        | no       | Globs only this lane reads, added to the job's inputs.                                |
| `lanes.<lane>.node`/`nodes` | no       | Impact nodes only this lane reads. Requires `impact`.                                 |
| `lanes.<lane>.fresh`        | no       | `true` runs the lane every time.                                                      |

The planner's `matrix` output becomes the job's matrix. Each entry holds the lane's `matrix`
values and `lane`, the lane id:

```yaml
test:
  needs: plan
  if: fromJSON(needs.plan.outputs.jobs).test
  name: Test (${{ matrix.node }})
  strategy:
    fail-fast: false
    matrix: ${{ fromJSON(needs.plan.outputs.matrix).test }}
  runs-on: ubuntu-latest
  steps:
    - run: echo "node ${{ matrix.node }}"
```

- Give the job an explicit `name:` built from the matrix values, so `lane` never appears in it,
  and list each resulting name in `lanes.<lane>.name`.
- The configuration is the source of truth for the lanes. Remove the static matrix from the
  workflow. Both files are shared inputs, so editing either runs every lane.
- `fail-fast: false` keeps one failing lane from cancelling the others. With `fail-fast`, the
  cancelled lanes simply run again on the next push.
- A lane counts as passed only when its name appears once, with `success`, on that run's head. A
  failed or cancelled lane is retried. A lane that is missing from a run where other lanes of the
  job ran was left out of that run's matrix, so the planner looks further back for it, as it does
  for a skipped job.
- A matrix skipped as a whole is reported once, without lane names. The planner recognizes the
  job id, or a name such as `Test` when every lane is named `Test (…)`. When the name is a bare
  expression such as `${{ matrix.os }}`, GitHub reports the unexpanded text, such as
  `matrix.os`. Set `jobs.<id>.skippedName` to that text. A run whose only record for the job
  is that name with `skipped` counts as absent, so the planner looks further back. Any other
  conclusion under that name reruns every lane. The name cannot be another job's display name.
- When the job does not run, `matrix` still lists every lane, so the skipped job stays valid.

### Steps

List the steps that can be reused one by one under `steps`:

```json
{
  "workflow": "ci.yml",
  "jobs": {
    "check": {
      "name": "Check",
      "paths": ["package.json", "pnpm-lock.yaml"],
      "steps": {
        "build": { "name": "Build", "paths": ["src/**", "tsconfig.json"] },
        "unit": { "name": "Unit tests", "paths": ["tests/unit/**"], "needs": ["build"] },
        "e2e": { "name": "End-to-end tests", "paths": ["tests/e2e/**"], "needs": ["build"] },
        "lint": { "name": "Lint", "paths": ["src/**", "eslint.config.js"] }
      }
    }
  }
}
```

| Field                       | Required | Meaning                                                                                    |
| --------------------------- | -------- | ------------------------------------------------------------------------------------------ |
| `steps.<step>.name`         | no       | The step's `name:` as the Actions API reports it. Defaults to the step id. Unique per job. |
| `steps.<step>.paths`        | no       | Globs only this step reads, added to the job's (and lane's) inputs.                        |
| `steps.<step>.node`/`nodes` | no       | Impact nodes only this step reads. Requires `impact`.                                      |
| `steps.<step>.fresh`        | no       | `true` runs the step, and so the job, every time.                                          |
| `steps.<step>.needs`        | no       | Step ids of the same job whose output this step reads. See [Needs](#needs).                |

Each listed step reads its selection from the `steps` output:

```yaml
check:
  needs: plan
  if: fromJSON(needs.plan.outputs.jobs).check
  name: Check
  runs-on: ubuntu-latest
  steps:
    - name: Check out the repository
      uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
      with:
        persist-credentials: false
    - run: pnpm install --frozen-lockfile
    - name: Build
      if: fromJSON(needs.plan.outputs.steps).check.build
      run: pnpm build
    - name: Unit tests
      if: fromJSON(needs.plan.outputs.steps).check.unit
      run: pnpm test:unit
    - name: End-to-end tests
      if: fromJSON(needs.plan.outputs.steps).check.e2e
      run: pnpm test:e2e
    - name: Lint
      if: fromJSON(needs.plan.outputs.steps).check.lint
      run: pnpm lint
```

In a job that also has `lanes`, the selection is keyed by lane first:
`if: fromJSON(needs.plan.outputs.steps).test[matrix.lane].unit`.

- Steps that are not listed, such as checkout and install, run whenever the job runs. They must
  not read the output of a listed step: a reused step produces nothing in this run.
- A listed step that reads another listed step's output must name it in `needs`.
- Keep the step's condition to its selection. Do not add `continue-on-error` or `always()`, and
  use lanes, not extra conditions, for platform-specific steps.
- A step counts as passed only when it appears once, with `success`, in the job's record for
  that run's head, in every lane the unit covers. The record must also explain any failure: if a
  step that is not listed failed, or the job failed or was cancelled without a listed step
  failing, every step of that job runs again. A failed listed step is retried alone, together
  with the steps it needs and the steps that need it. A skipped step looks further back.
- Duplicate step names in one record are ambiguous and run the step.

### Needs

`jobs.<id>.needs` lists configured job ids. `steps.<step>.needs` lists step ids of the same job,
and applies within each lane separately.

```json
{
  "workflow": "ci.yml",
  "jobs": {
    "build": { "paths": ["src/**"] },
    "unit": { "paths": ["tests/unit/**"], "needs": ["build"] },
    "e2e": { "paths": ["tests/e2e/**"], "needs": ["build"] },
    "preview": { "paths": ["deploy/**"], "needs": ["e2e"] }
  }
}
```

- When a prerequisite runs, for any reason (changed inputs, a retry after a failure or
  cancellation, missing evidence or `fresh`), everything that needs it runs, transitively. In the
  example a change under `src/` runs all four jobs.
- When a dependent runs, its prerequisites run too, transitively, because a workflow run cannot
  read artifacts or files produced by an earlier run. A change under `deploy/` runs `preview`,
  `e2e` and `build`, but not `unit`.
- A prerequisite pulled in only to feed a dependent does not rerun its other dependents: a change
  under `tests/unit/` runs `unit` and `build`, not `e2e`.
- Job-level needs rerun every lane and step of the affected job.
- Unknown ids, self-references, duplicates and cycles fail the plan step.
- Declare only real consumption. The gate already checks every job on its own.

The workflow still declares its own `needs:`. A job that needs another selectable job uses
`if: ${{ !cancelled() && !failure() && fromJSON(needs.plan.outputs.jobs).unit }}`, so a reused
prerequisite does not skip it.

The gate is unchanged: it checks job results, and a job's result covers the lanes and steps that
ran in it.

### Adopting lanes, steps and needs

1. Add `steps` and `matrix` to the `plan` job's `outputs` as shown above.
2. For a matrix job, replace `"name": ["Test (20)", "Test (22)"]` with `lanes`, give each lane its
   `name` and `matrix` values, replace the workflow's static matrix with
   `${{ fromJSON(needs.plan.outputs.matrix).test }}`, and set an explicit job `name:`.
3. For a job with independent steps, list them under `steps` with their exact `name:` and add the
   `if:` conditions. Start with steps whose inputs are clearly separate, such as tests and lint.
4. Add `needs` for build outputs that other steps or jobs consume.
5. Push the change. It edits the configuration and the workflow, so the first run runs every unit
   and records the evidence the next push reuses.

Use `quality ci incremental test --fixtures ci/scenarios.json` to verify job, lane and step
selection. [Offline fixtures](testing-incremental-ci.md) can simulate a single failed step in one lane.

## Release pull requests

A release pull request updated by automation is an ordinary `pull_request` event, so each update
reruns only jobs whose inputs changed (for example, version manifests). Add changelogs to `ignore`
only if no job reads them. Mark publish-readiness jobs, such as package dry runs, `fresh: true` so
they always run against the exact commit. The publish workflow itself runs on push or release
events, which always run every job.

### Release qualification

Quality 6.1 can require one full run before a release pull request merges, while drafts keep
reusing results. The policy is opt-in:

```json
{
  "workflow": "ci.yml",
  "releaseBranches": ["release/"],
  "jobs": { "lint": { "paths": ["src/**"] } }
}
```

For a `pull_request` event, a pull request matches when its head branch or its base branch
starts with a listed prefix. Prefixes are literal text, not globs. Then:

| Pull request                                                    | Plan                                                                  |
| --------------------------------------------------------------- | --------------------------------------------------------------------- |
| Matches and is ready for review (`draft: false`)                | Every job runs (`full: true`, `release=ready`).                       |
| Matches and is a draft                                          | Incremental, reusing existing evidence as usual (`release=draft`).    |
| Head or base branch missing, or a match without a boolean draft | Every job runs (`full: true`, `release=uncertain`). It fails closed.  |
| Does not match                                                  | Incremental as usual (`release=not-release`). Draft state is ignored. |

`--full` and full labels are checked first and always win. Other events already run every job
and report no `release` output. The planner reads the event payload only. It never changes the
pull request, its labels or its draft state.

#### Required workflow events

GitHub's default `pull_request` types are `opened`, `synchronize` and `reopened`. Marking a
draft ready for review starts no run by default. The last run would then be the draft's
incremental run, and its passing gate would silently stand in for qualification. Add
`ready_for_review` so that the ready run qualifies the exact head commit:

```yaml
on:
  pull_request:
    types: [opened, synchronize, reopened, ready_for_review]
```

Keep `labeled` in the list too if you use full labels. Keep the `concurrency` group keyed by
pull request number with `cancel-in-progress: true`, so the ready run replaces the draft run.

#### Final gate

Make only the `CI` gate job a required status check, as in [Workflow](#workflow). On a
ready run every job is selected, so the gate passes only when every job passed on that
commit. To make the gate refuse a release pull request that was never qualified, add a step
that reads the plan's `release` output, and expose it from the `plan` job:

```yaml
plan:
  outputs:
    jobs: ${{ steps.plan.outputs.jobs }}
    release: ${{ steps.plan.outputs.release }}

ci:
  name: CI
  needs: [plan, lint]
  if: always()
  runs-on: ubuntu-latest
  steps:
    - name: Verify required checks
      uses: santi020k/quality/actions/incremental-ci@QUALITY_SHA
      with:
        command: gate
        needs: ${{ toJSON(needs) }}
    - name: Require release qualification
      if: needs.plan.outputs.release == 'draft'
      run: |
        echo "Release pull requests must be qualified by a full run. Mark the pull request ready for review." >&2
        exit 1
```

With this step a draft release pull request shows a failing gate, which is expected until it is
ready. If `ready_for_review` is then missing from the workflow, the required check stays red
instead of passing on draft evidence. Without the step, GitHub blocks merging the draft itself,
but after it is marked ready the draft run's green gate still counts for that commit.

## Slow workflows

Quality measures `maxAgeHours` from the time GitHub creates a run. With the four-hour default,
a two-hour Apple build has about two hours of reuse left when it finishes. To reuse that build
after an overnight review, set a longer window and declare the inputs each job reads.

```json
{
  "workflow": "ci.yml",
  "maxAgeHours": 24,
  "ignore": ["docs/**"],
  "jobs": {
    "apple": { "name": "Apple build", "paths": ["apple/**", "Package.resolved"] },
    "a11y": { "name": "Accessibility", "paths": ["src/**", "tests/a11y/**"] }
  }
}
```

With this configuration, a docs-only push ten hours later can reuse both successful jobs.
Changing `src/button.ts` reruns Accessibility. A new base commit invalidates both results.
Use [offline fixtures](testing-incremental-ci.md) with `ageHours` to test the cutoff.

A longer window also accepts older results for external inputs such as runner images, simulator
runtimes or unpinned downloads. Mark jobs that need to check those inputs on every push
`fresh: true`.

## Large workflows

The plan reads the jobs of an earlier run in pages of 100 and accepts up to 1000 job records,
counting each expanded matrix lane. It runs every job instead of reusing a result when:

- the run reports more than 1000 jobs, a negative count or a fractional count;
- a full first page omits `total_count`;
- a later page reports a different `total_count`, or a page lists more than 100 jobs;
- a page is missing, or lists fewer or more records than the count requires;
- a job record on a run with several pages has no `id`, or one `id` appears more than once.

Version 4 stopped at 100 records and ran every job for larger runs. No configuration change is
needed to migrate. To get reuse for a workflow with more than 1000 jobs, split it into several
workflows, each with its own configuration. Offline fixtures split the simulated records into the same
pages, so a [scenario](testing-incremental-ci.md) can verify a lane that appears on a later page.

## Use the repository impact graph

To share file ownership with `quality impact plan`, point `impact` at the repository-relative
version 1 graph and map each job to its node. The planner reads the graph locally and never
runs its commands.

```json
{
  "workflow": "ci.yml",
  "impact": "quality-impact.json",
  "jobs": {
    "cli": { "node": "rust" },
    "website": { "node": "site-build", "paths": ["screens/**"] },
    "integration": { "nodes": ["rust", "site-build"] }
  }
}
```

A job that covers several nodes lists them in `nodes`. It reads the union of every listed node's
inputs, including their consumers and prerequisites, and is fresh when any listed node, or any node
it depends on, is `always`. Each id must exist in the graph and appear once, and `nodes` cannot be
combined with `node`.

Changes to the graph or its global inputs run every job. Node inputs use exact file names
and directory prefixes ending in `/`. Job globs add inputs. A changed node selects its
consumers and the prerequisites they need. An `always` node makes those jobs fresh on every
run. Unclassified changes still run every job unless explicitly ignored. Missing nodes,
mappings without inputs on a job that has no `paths` and is not `fresh`, cycles and unreadable
graphs fail the planning step.
