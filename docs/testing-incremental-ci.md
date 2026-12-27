# Testing incremental CI offline

`scripts/test-incremental-ci.mjs` checks which jobs a pull request update would run before you push it.
It uses the real `loadConfig` and `plan` from `scripts/incremental-ci.mjs` but answers every GitHub API call
with synthetic data. It needs no network, no token and no dependencies, and it never runs repository commands.

```sh
node scripts/test-incremental-ci.mjs \
  --config .github/incremental-ci.json \
  --fixtures scripts/fixtures/quality-incremental-ci.json
```

`--config` defaults to `.github/incremental-ci.json`. `--fixtures` is required. Run the command from the
repository root, because the `impact` graph is resolved from there, as in CI.

## Fixtures

```json
{
  "scenarios": [
    {
      "name": "failed action job reruns despite a documentation change",
      "changed": ["docs/incremental-ci.md"],
      "failed": ["action"],
      "run": ["action", "security", "versions", "analyzers", "release"]
    }
  ]
}
```

Each scenario simulates one earlier run of the same pull request on the same base:

- `changed`: repository paths changed since that run. List at least one.
- `failed`: optional job ids that failed in that run. Every other job passed.
- `run`: every job id the planner must select. All other jobs must be reused. Fresh jobs and jobs whose
  impact node is `always` run in every scenario, so list them too.

## Results

| Exit code | Meaning                                                                                      |
| --------- | -------------------------------------------------------------------------------------------- |
| 0         | Every scenario selected the expected jobs.                                                   |
| 1         | A scenario selected other jobs or fell back to a full run. The output shows each reason.     |
| 2         | Invalid arguments, configuration or fixtures: unknown fields, duplicates or unknown job ids. |

An unknown job id in `failed` or `run` means the fixture has drifted from the configuration. Update the
fixture together with the change that renamed, added or removed the job.

## In tests

`scripts/test-incremental-ci.test.mjs` runs the Quality fixtures with `node --test`. Other repositories can
import `runFixtures({ config, fixtures, root })` and assert that every result has `passed: true`.
