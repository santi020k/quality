# Testing incremental CI offline

`quality ci incremental test` checks which jobs a pull request update would run before you push it.
The CLI bundles the planner used by the GitHub Action. It answers every GitHub API call with synthetic
data. It needs Node.js 20 or newer on PATH and never runs repository commands. It works offline without
a GitHub token, a package install or a copy of the Quality repository.

Run `quality ci incremental test` with no arguments to verify the four built-in examples. To test your own
workflow, supply a fixture file.

```sh
quality ci incremental test \
  --config .github/incremental-ci.json \
  --fixtures scripts/fixtures/quality-incremental-ci.json
```

`--config` defaults to `.github/incremental-ci.json`. Supplying `--config` requires `--fixtures`. Run the command from the
repository root, because the `impact` graph is resolved from there, as in CI.

## Fixtures

```json
{
  "scenarios": [
    {
      "name": "failed action job reruns despite a documentation change",
      "changed": ["docs/incremental-ci.md"],
      "failed": ["action"],
      "run": ["action", "security", "analyzers", "release"]
    }
  ]
}
```

Each scenario simulates one earlier run of the same pull request on the same base:

- `changed`: repository paths changed since that run. List at least one.
- `failed`: optional job ids that failed in that run. Every other job passed.
- `run`: every job id the planner must select. All other jobs must be reused. Fresh jobs and jobs whose
  impact node is `always` run in every scenario, so list them too.
- `ageHours`: optional age of that run in whole hours, from 0 to 336. It defaults to 0. A run as old as the
  configuration's `maxAgeHours` or older gives no baseline, so every non-fresh job, lane and step reruns.
- `headRef` and `baseRef`: optional branch names of the pull request. They default to `offline-fixture` and
  `main`. Each must be a valid Git branch name. The simulated earlier run uses the same head branch.
- `draft`: optional draft state of the pull request, `true` or `false`. It defaults to `false`.

## Release branches

With `releaseBranches` in the configuration, a pull request whose `headRef` or `baseRef` starts with a
listed prefix runs every job once it is ready for review. A draft stays incremental. A scenario for a
ready release pull request passes when `run` lists every job. Any other full run still fails the
scenario.

```json
{
  "scenarios": [
    {
      "name": "draft release pull request stays incremental",
      "changed": ["docs/guide.md"],
      "headRef": "feat/notes",
      "baseRef": "release/6.1",
      "draft": true,
      "run": []
    },
    {
      "name": "ready release pull request runs every job",
      "changed": ["docs/guide.md"],
      "headRef": "release/6.1",
      "run": ["lint", "build"]
    }
  ]
}
```

## Results

| Exit code | Meaning                                                                                      |
| --------- | -------------------------------------------------------------------------------------------- |
| 0         | Every scenario selected the expected jobs.                                                   |
| 1         | A scenario selected other jobs or fell back to a full run. The output shows each reason.     |
| 2         | Invalid arguments, configuration or fixtures: unknown fields, duplicates or unknown job ids. |

Exit code 2 also covers an invalid `headRef` or `baseRef` and a `draft` that is not `true` or `false`.

An unknown job id in `failed` or `run` means the fixture has drifted from the configuration. Update the
fixture together with the change that renamed, added or removed the job.

## In tests

`scripts/test-incremental-ci.test.mjs` runs the Quality fixtures with `node --test`. In other repositories,
run `quality ci incremental test --fixtures ci/scenarios.json` in the same job as the configuration checks.

## Test retries within a job

`failedUnits` simulates individual failures. `runUnits` asserts the exact set of steps or lanes that
must execute, alongside the required job list in `run`. Use the IDs from your configuration, joined
with dots. Write `job.step` for steps, `job.lane` for a matrix, or `job.lane.step` for both.
Omit `runUnits` to check only the job selection.

```json
{
  "scenarios": [
    {
      "name": "retry only the Windows launcher",
      "changed": ["docs/guide.md"],
      "failedUnits": ["test.windows.launcher"],
      "run": ["test"],
      "runUnits": ["test.windows.launcher"]
    }
  ]
}
```
