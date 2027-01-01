# Release readiness

Use these reports to decide what to investigate before publishing. They do not run the checks,
approve a release, change a pull request or replace branch protection.

```sh
quality ci parity
quality release doctor
quality release doctor --pr 154
quality ci diagnose --pr 154 --format json
quality ci diagnose --evidence /path/to/jobs.json
```

The default policy is `quality-readiness.json` in the repository root. Select another file with
`--policy PATH`. Use `--root PATH` to inspect a different checkout.

## Choose the evidence

Without a PR number the target is the local Git HEAD. Pass a trusted JSON file with
`--evidence` for offline analysis. A local file is a diagnostic input, never proof of authorization.
Do not commit captured evidence, logs or tokens.

With `--pr`, Quality uses the authenticated GitHub CLI with read access to pull requests and
Actions. It selects the latest run of each configured workflow for the current PR head and base,
then reads the latest job results, the first failing step and each job's start and completion
times. It checks the revision again before
reporting. If GitHub omits PR identity or the base changes, obtain a fresh run.
The policy still comes from the checkout where you run Quality.

Use the exact workflow filename and job display name, including matrix suffixes. Configure
stable aggregate checks when jobs can legitimately be skipped. Only require a path-filtered
workflow for releases where it must run. Keep the commands for reproducing failures up to date.
Quality displays these commands without executing them.

## Policy example

A single object describes one workflow. Use an array for several workflows with distinct paths.
`needs` names other listed jobs in the same workflow. Use `hosted_only` when a local command
cannot reproduce a job.

```json
{
  "schema_version": 1,
  "workflow": { "name": "CI", "path": ".github/workflows/ci.yml", "event": "pull_request" },
  "max_evidence_age_hours": 4,
  "jobs": [{ "name": "Tests", "rerun": ["pnpm", "test"] }, { "name": "Gate", "needs": ["Tests"], "hosted_only": true }],
  "tools": [{ "name": "node", "version": "22", "compare": "major" }],
  "environment": [{ "name": "TZ", "value": "UTC" }]
}
```

### Optional jobs

Each workflow needs at least one required job. All listed jobs are required by default.
Use `"required": false` to give a conditional lane a local command and include it in
the dependency graph when a required gate already checks the selected lanes. Quality
validates the names, dependencies and commands for every job.

```json
{
  "schema_version": 1,
  "workflow": { "name": "CI", "path": ".github/workflows/ci.yml", "event": "pull_request" },
  "jobs": [
    { "name": "Tests", "rerun": ["pnpm", "test"] },
    { "name": "Experimental", "rerun": ["pnpm", "test:experimental"], "required": false },
    { "name": "Gate", "needs": ["Tests", "Experimental"], "hosted_only": true }
  ]
}
```

If the experimental lane fails, `ci diagnose` shows its reproduction command and reports
an `optional-job-failed` warning. Missing and skipped optional lanes need no action.
The required gate still needs an explicit success. A failed or skipped gate that depends on
the failed lane produces a `job-blocked` error, with the lane as the root cause.

`quality ci readiness` generates required jobs only. Add optional jobs by hand after generation.

### Tool and environment parity

Use `major`, `minor` or `exact` for version comparison. Quality probes Node, pnpm, npm, Rust,
Cargo, Swift, Xcode, Java, Git, Go and Python 3 by name (`node`, `pnpm`, `npm`, `rustc`, `cargo`,
`swift`, `xcode`, `java`, `git`, `go`, `python3`). The `quality` probe reports the running binary.
Use `OS` and `ARCH` for the local platform and CPU architecture. Only `TZ`, `LANG`, `LC_ALL`, `NODE_ENV`, `CI`, `RUSTUP_TOOLCHAIN` and `DEVELOPER_DIR` can be
compared as environment settings. Never include credentials.

## Offline evidence example

Replace the revision with the full commit ID and the timestamp with the actual run time.
Supply one record per workflow as an array or a single record for one workflow.

```json
{
  "schema_version": 1,
  "revision": "0123456789abcdef0123456789abcdef01234567",
  "created_at": "2026-12-27T10:00:00Z",
  "workflow": { "name": "CI", "path": ".github/workflows/ci.yml", "event": "pull_request" },
  "jobs": [
    {
      "name": "Tests",
      "status": "failure",
      "failing_step": "Unit tests",
      "reason": "Two assertions failed",
      "started_at": "2026-12-27T10:00:20Z",
      "completed_at": "2026-12-27T10:06:20Z"
    },
    { "name": "Gate", "status": "skipped" }
  ],
  "tools": { "node": "22.23.5" },
  "environment": { "TZ": "UTC" }
}
```

### Release timing

`ci diagnose` reports how long the run took, for passing runs too, when jobs have RFC 3339
`started_at` and `completed_at` times. Both are optional. Evidence without them gives the same
report as before. Set `workflow.started_at` to the start of the run attempt, GitHub's
`run_started_at`; otherwise timing is measured from `created_at`. With `--pr`, Quality collects
these times itself.

The text report and the `timing` object in JSON show:

- `wall_elapsed_seconds`, from the run start to the latest job timestamp. While `finished` is
  false it is the time elapsed so far.
- `slowest`, up to five finished jobs with the longest duration.
- `start_delays`, up to five jobs with the longest delay between the run start and their own start.
  A start delay includes waiting for `needs` and for a runner, so it is not pure queue time.
- `active`, every queued, pending or in-progress job.

Skipped jobs are not timed. Timing uses only the evidence, never the current time, so the same
offline evidence always gives the same report.

`quality ci parity --evidence PATH` compares the observed versions and settings as well as the
policy pins. The Actions jobs API does not provide a complete tool inventory. To compare actual
runner versions, capture them in offline evidence. A successful parity check covers only the
declared tools and settings.

For a PR, the doctor checks hosted job results and reports a warning when the tool inventory
is unavailable. Without evidence or a PR number it also checks local pins and reports the missing
workflows. Diagnostics can inspect historical evidence without certifying its freshness.

A required job needs an explicit success. Missing, skipped, pending, failed or cancelled jobs
cannot certify a candidate. Optional jobs are reported as described in
[Optional jobs](#optional-jobs). Investigate upstream failures first. A dependency relationship is
a reason to check the earlier job, not proof that it caused every downstream failure.

The JSON summary contains `schema_version`, `ok` and `workflows` keyed by workflow path.
Each workflow has findings and a verdict. Diagnostics also group upstream and downstream jobs
and add `timing` when the evidence has job times.
Exit status 0 indicates success, 1 indicates findings that block the check, and 2 indicates a
command, input or collection error.
