# Quality's own pull request CI

Quality uses incremental CI in two workflows, `CI` (`.github/workflows/ci.yml`) and
`Platform Compatibility` (`.github/workflows/platform-compatibility.yml`). With [incremental CI](incremental-ci.md), a small follow-up commit does not repeat checks that
already passed for an earlier commit of the same pull request. Release pull requests work the
same way.

## How the planner verifies an earlier result

Both workflows record the base commit in the run name when the pull request event arrives.
GitHub can update the pull request details on older runs when you push a new commit. The
planner therefore compares files from the run's own `head_sha` and checks the recorded base
against the current base. Missing or mismatched evidence makes the job run again.

## CI

| Job id      | Check name               | Graph nodes                  | Reuse               |
| ----------- | ------------------------ | ---------------------------- | ------------------- |
| `plan`      | `Plan`                   |                              | Always runs         |
| `site`      | `Site and browser`       | `site-build`, `site-browser` | Yes                 |
| `action`    | `GitHub Action and dist` | `action`, `action-dist`      | Yes                 |
| `rust`      | `Rust and playground`    | `rust`, `playground`         | Yes                 |
| `security`  | `Security audit`         | `security`                   | Never (fresh)       |
| `versions`  | `Version contracts`      | `release-contracts`          | Never (fresh)       |
| `analyzers` | `Analyzers`              | `analyzers`                  | Never (fresh)       |
| `release`   | `Release checks`         | none                         | Never (fresh)       |
| `ci`        | `Affected checks`        |                              | Required gate       |
| `review`    | `AI PR review`           |                              | Optional, not gated |

`.github/incremental-ci.json` maps each job to one node of `quality-impact.json`. A job owns that
node and every node that depends on it, so `site` also runs `site-browser`. Each graph node belongs
to exactly one job. If the plan selects a node that no job owns, the plan fails.

### How `plan` decides

1. The planner bundled as `quality ci incremental plan` asks the Actions API which jobs already passed for an
   earlier commit of this pull request, on the same base, with nothing they read changed since.
   The graph supplies what each job reads. A change to a global input of `quality-impact.json`
   (lockfiles, `.github/`, `scripts/` and so on), to the graph itself, or to an unclassified path
   reruns every job.
2. For ordinary pull requests, `quality impact plan` compares the change with the base branch.
   For release pull requests (`release/*` heads) and full runs, `plan` reads every node from the graph in dependency order so checks can start before the CLI
   compiles. The required `release` job runs `quality impact plan --full` in parallel with the
   other checks and fails if the jobs or ordered node lists differ.
3. A job runs only when step 1 does not reuse it and step 2 selects at least one of its nodes.
   The step summary shows the nodes for each job. The impact plan is uploaded as the
   `quality-impact` artifact.

The first run of a pull request has no earlier result, so no job is reused. On a release pull
request that first run is therefore the whole graph. Later pushes reuse a heavy job only when it
passed, with every node it owns, for an earlier commit on the same base and nothing it reads
changed. A failed or cancelled job always runs again. A manual run (`workflow_dispatch`, which
Quality's release automation also starts as the final release validation), the `ci:full` label,
or an unreadable Actions API runs every job. `security`, `versions` and `analyzers` come from `always`
graph nodes, and `release` is marked `fresh`, so they run on every event and are never reused.

Each heavy job uses `actions/impact-jobs` with `command: run`. It reads the commands of its nodes from
`quality-impact.json`, so the workflow never keeps a copy of them. `Install Chromium` runs only when
`site-browser` is selected. `Analyzers` writes the SARIF report that `AI PR review` reads. The
reviewer still loads its code from the pull request base.

### The required check

`Affected checks` remains the required gate for this workflow. CodeQL and PR title checks run separately. It always runs and passes only when:

- `plan` succeeded,
- every selected job succeeded,
- every other job was skipped or succeeded,
- every configured job is listed in its `needs`.

A failed, cancelled or missing job fails the gate. `AI PR review` stays outside it.

### Permissions

The workflow grants `contents: read`. Only `plan` adds `actions: read`, to read earlier job
results with `github.token`. Only `AI PR review` gets `pull-requests: write` and the provider
secrets. Every checkout sets `persist-credentials: false`.

## Platform Compatibility

The `ubuntu-22.04`, `xcode-27` and `windows-2022` lanes keep their names.
`.github/platform-compatibility-ci.json` declares the matrix and the input paths of each named check.
A launcher change reruns the launcher tests on all three operating systems. A Windows launcher
failure followed by a documentation edit retries only that step on Windows. Setup and the review
smoke test run on every selected lane. The gate, `Platform compatibility`, follows the same rules
as `Affected checks`. A full run includes all lanes and steps.

The `test` job is named `${{ matrix.os }}`. When a follow-up skips the whole matrix, GitHub
reports one `matrix.os` job with `skipped`, which `skippedName` maps to `test`. The next push
then compares against the last run in which the lanes ran, so several documentation-only pushes
in a row still reuse it. A failure in that run, or a matrix input changed since it, reruns the
affected lanes.

## Running the checks locally

The full impact commands still work outside CI:

```sh
pnpm run ci:plan --base origin/main   # show the affected nodes
pnpm run ci --base origin/main        # run them in dependency order
pnpm run ci --full                    # run the whole graph
pnpm validate                         # the full pre-push and release gate
```

Job reuse exists only in GitHub Actions, because it reads earlier job results from the Actions
API.

## Limits

- A release pull request's version bumps change global inputs such as `Cargo.toml`,
  `package.json` and the lockfiles. A follow-up commit that touches them reruns every job. Commits
  that change only changelogs, `.changeset/` or `docs/` reuse the heavy jobs.
- Runs started by `workflow_dispatch` always run every job, and later pull request runs cannot
  reuse their results.
- Results expire after four hours, the default `maxAgeHours`, and a new base commit invalidates
  them.
