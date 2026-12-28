# Continuous release validation

Run a trusted [impact graph](impact-pipelines.md) on a clean release checkout. Use a small graph of
release contracts, build checks and tests in `quality-validation.json`. A minimal example follows.

```json
{
  "schema_version": 1,
  "global_inputs": ["quality-validation.json", "pnpm-lock.yaml"],
  "nodes": {
    "contracts": { "inputs": ["scripts/"], "command": "pnpm", "args": ["test"] }
  }
}
```

On pushes, pass `--base <sha>` for the last successful ancestor on the same branch. Quality compares
it directly to HEAD. Use `--full` when the base is uncertain and on a schedule. Full is the default.
CI supplies the triggers and installs dependencies. Never run an untrusted graph with secrets.

```sh
out=$(mktemp -d)
result=0
quality release validate --full --repeat 2 --environment linux-x64-node22 \
  --history "$out/history.json" --format json > "$out/validation.json" || result=$?
quality ci flaky --history "$out/history.json" --format json > "$out/flaky.json" || result=1
exit "$result"
```

Use a new history path and keep reports outside the checkout. Upload them even after failure.
Each attempt runs the selected graph with Quality caching off. Disable tool caches separately.
Choose 1 to 10 attempts (default 1). A later pass cannot clear an earlier failure. Changes to HEAD
or the working tree invalidate the measurement. These reports do not authorize publication.

## Test reporters

Every attempt records the command's result under the reserved name `[command]` alongside any
reported tests. If only the command fails and a retry succeeds, `quality ci flaky` lists
`[command]` as flaky even when all reported tests passed both times.
A runner timeout is recorded there with the cause `timeout`, and a node that did not run is
`skipped`. For individual tests, also append one JSON object per line to the file named by
`QUALITY_TEST_RESULTS`. The path is unique to a node and attempt. Use unique, stable names
including file and test group. Do not include secrets or command output.

```json
{ "test": "release / version matches tag", "status": "passed", "duration_ms": 12 }
```

Duration is optional. Status can be `passed`, `failed`, `skipped`, `cancelled` or `infra_error`.
Quality adds the full commit SHA as `revision`, the node as `suite`, the supplied `environment`
and a unique `attempt`. Labels allow 1 to 200 printable characters. History is a JSON array
limited to 16 MiB. For multiple runs, concatenate arrays in chronological order before analysis.

## Reading the report

Only a pass and failure on distinct attempts for the same revision, environment, suite and test
count as flaky. Include platform and tool versions in the environment. Skips, cancellations and
infrastructure errors never supply evidence of flakiness. Duplicate samples count once and
conflicting records for one attempt are rejected.

A failure without a pass at that revision appears under `regressions` if the previous measured
revision passed cleanly, otherwise under `failures`. Revisions follow first appearance.
A single attempt cannot establish flakiness. Both commands return a failing status on failures,
cancellations or infrastructure errors. Check the sample count to distinguish an empty plan.
