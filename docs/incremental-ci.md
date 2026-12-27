# Incremental CI

`scripts/incremental-ci.mjs` decides which jobs of a pull request workflow need to run before
GitHub schedules them. A job is skipped only when GitHub's Actions API shows that the same job
already succeeded, in the same workflow, for an earlier commit of the same pull request, and
nothing that job reads has changed since. Every other case runs the job.

The script is a single Node file with no dependencies (Node 20 or later). The [composite action](../actions/incremental-ci/action.yml) runs the same file.
Pin `santi020k/quality/actions/incremental-ci` to a reviewed revision and use it after checkout
in the plan step below. Its `jobs` and `full` outputs match the script. In the final step use
the same action with `command: gate` and `needs: ${{ toJSON(needs) }}`. The gate requires no checkout
when using the pinned action. A repository can also copy the standalone script as shown below.

## Contract

| Command                                | Purpose                                                        |
| -------------------------------------- | -------------------------------------------------------------- |
| `node scripts/incremental-ci.mjs plan` | Select jobs. Writes step outputs.                              |
| `node scripts/incremental-ci.mjs gate` | Stable required check. Fails unless every selected job passed. |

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

| Field             | Required  | Meaning                                                                                                                                                                                               |
| ----------------- | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `workflow`        | yes       | Workflow file name in `.github/workflows/`. Only runs of this file count.                                                                                                                             |
| `jobs`            | yes       | Keys are the workflow's job ids (the keys of `needs`).                                                                                                                                                |
| `jobs.<id>.paths` | see below | Globs the job reads. A change to one runs the job.                                                                                                                                                    |
| `jobs.<id>.node`  | see below | Impact graph node whose inputs the job reads. Requires `impact`.                                                                                                                                      |
| `jobs.<id>.nodes` | see below | Several impact graph nodes, for a job that covers more than one. A nonempty list of unique node ids. Cannot be combined with `node`. Requires `impact`.                                               |
| `jobs.<id>.name`  | no        | Display name, or every matrix display name, as the Actions API reports it. Defaults to the id. All names must have succeeded in one run for that run to count. Each name must belong to one job only. |
| `jobs.<id>.fresh` | see below | `true` runs the job on every event and never reuses a result.                                                                                                                                         |
| `shared`          | no        | Dependency, toolchain and shared-input globs. A change runs every job.                                                                                                                                |
| `ignore`          | no        | Globs no job reads. A change to only these runs nothing.                                                                                                                                              |
| `fullLabels`      | no        | Pull request labels that force every job. Default `["ci:full"]`.                                                                                                                                      |
| `maxRuns`         | no        | Earlier runs inspected for a reusable success. Default `30`, maximum `100`.                                                                                                                           |

The configuration file, the workflow file and the script itself are always treated as `shared`.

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

If a job checks both the CLI and site, use `"nodes": ["rust", "site-build"]`. Remove any
`paths` already covered by those nodes and keep extra globs for files outside the graph.
Existing single-node jobs can keep `node`.

The `plan` and `gate` commands, their options and their outputs are unchanged, and version 1
impact graphs are still supported.

Globs are matched against repository-relative paths: `*` and `?` stay within one path segment,
`**` spans segments, and a pattern without wildcards matches that file or everything below that
directory.

### Plan outputs

Written to `$GITHUB_OUTPUT`:

| Output     | Value                                                     |
| ---------- | --------------------------------------------------------- |
| `jobs`     | JSON object, job id to `true` (run) or `false` (reuse).   |
| `run-<id>` | `true` or `false` for each job id.                        |
| `full`     | `true` when every job runs because of a full-run trigger. |

A per-job reason table goes to `$GITHUB_STEP_SUMMARY` and standard output.

### Environment

`plan` reads only GitHub-provided values: `GITHUB_TOKEN` (or `GH_TOKEN`), `GITHUB_REPOSITORY`,
`GITHUB_EVENT_NAME`, `GITHUB_EVENT_PATH`, `GITHUB_RUN_ID`, `GITHUB_OUTPUT`,
`GITHUB_STEP_SUMMARY`, and optionally `GITHUB_API_URL`. `INCREMENTAL_CI_FULL=true` forces a full run.
The token needs `actions: read` and `contents: read`.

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
      - uses: actions/checkout@v6
        with:
          persist-credentials: false
      - id: plan
        run: node scripts/incremental-ci.mjs plan
        env:
          GITHUB_TOKEN: ${{ github.token }}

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
      - uses: actions/checkout@v6
        with:
          persist-credentials: false
      - run: node scripts/incremental-ci.mjs gate
        env:
          INCREMENTAL_CI_NEEDS: ${{ toJSON(needs) }}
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
- `--full`, `INCREMENTAL_CI_FULL=true`, or a configured full label is present.
- The Actions API cannot be read, or returns an unexpected response. The plan still succeeds, so
  the failure costs time, not correctness.

Otherwise each job is decided on its own:

1. Look up earlier runs by workflow, PR number, head repository and branch. Require the same
   base SHA and a matching head SHA in GitHub's PR metadata. Results expire after four hours.
2. Each required display name must appear exactly once for a pass to count. Duplicate names in
   GitHub's results force a fresh run of the affected job. Every matrix lane must have succeeded
   on that run's head. A failed, missing, cancelled or
   incomplete result forces a retry. Only a skipped job can lead to an older success.
3. Compare against the earlier successful head. If it is no longer an ancestor, run the job.
4. Count both sides of renames. A changed base invalidates the result because PR jobs test a merge.
5. The job runs when a changed file matches `shared`, matches the job's `paths` or impact inputs,
   or matches no job, `shared` or `ignore` glob (unknown paths run). A comparison reaching
   GitHub's 300-file limit runs the job.
6. `fresh` jobs always run.

Consecutive pushes work because a skipped job is never a success: the next push compares against
the last commit where the job actually ran and passed, so changes from every intermediate push are
included. A cancelled run counts only for the jobs that finished successfully before cancellation.

### Trust boundaries

- Only job conclusions from the Actions API are trusted. Caches, artifacts, commit statuses and
  anything a pull request can write are never consulted.
- The workflow, the configuration and the script are shared inputs, so a pull request that edits
  the selection logic runs every job.
- Toolchain and dependency files must be listed in `shared`. List every file that changes how a job
  behaves, such as lockfiles, `.nvmrc`, `rust-toolchain.toml`, and shared configuration.

## Release pull requests

A release pull request updated by automation is an ordinary `pull_request` event, so each update
reruns only jobs whose inputs changed (for example, version manifests). Add changelogs to `ignore`
only if no job reads them. Mark publish-readiness jobs, such as package dry runs, `fresh: true` so
they always run against the exact commit. The publish workflow itself runs on push or release
events, which always run every job.

### Use the repository impact graph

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
