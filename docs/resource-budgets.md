# Resource budgets

Quality runs checks in parallel, and many checks start tools that run in parallel too: Cargo
builds crates, Turbo runs packages, Vitest starts workers. Several Quality runs can share one
machine as well, such as a pre-push hook, an editor and an agent. Quality shares workers across
all of them without any setup, so they split the machine rather than each assuming it is alone.

## How workers are shared

1. **Budget.** A run's worker budget is the stricter of `--job-budget` and `QUALITY_JOB_BUDGET`.
   Without either, the budget is the machine's capacity: `QUALITY_MACHINE_JOBS`, or the number of
   processors available to Quality.
2. **Share.** Each check plans an equal share of the budget: the budget divided by the number of
   checks that can run at once, and never less than one.
3. **Lease.** Just before a check starts, it leases up to its share from a pool that every Quality
   run of the same user on the machine shares. When other runs are busy, the check gets fewer
   workers. It holds the lease until its process exits.
4. **Limits.** The leased count reaches the check's process as `CARGO_BUILD_JOBS`,
   `TURBO_CONCURRENCY`, `VITEST_MAX_WORKERS` and `QUALITY_JOB_BUDGET`.

Leasing never waits. A check that finds the machine fully leased still starts, with one worker. No
check is delayed by another process, so checks that wait on each other, nested runs and wrappers
cannot deadlock. A busy machine can therefore run one extra worker per running check at most.

A budget set with `--job-budget` or `QUALITY_JOB_BUDGET` also caps `--jobs`. The machine's capacity
does not: `--jobs 16` on an 8-processor machine still starts 16 checks, each with one worker.

## Stricter limits always win

Quality never raises a limit that you set. For each variable, it uses the smaller of the lease and
the value from the task's `env` in `quality.yml`, or from the environment Quality was started in.
It reads each value the way its tool does:

- `CARGO_BUILD_JOBS`: a count, or a negative count of processors to leave free, such as `-2`.
- `TURBO_CONCURRENCY` and `VITEST_MAX_WORKERS`: a count, or a percentage of processors, such
  as `50%`.
- `QUALITY_JOB_BUDGET`: a count.

A value that names no usable count, such as `0` or `auto`, is replaced by the lease.

These variables are requests. A tool's own command-line option, such as `cargo build --jobs 32`
or `vitest --maxWorkers 8`, takes precedence over them. Other process pools, such as a test
runner's own threads or a language server, are outside the budget.

## Nested runs

A check can run Quality again, directly or through a wrapper such as Turbo or a package script.
The nested run receives `QUALITY_JOB_BUDGET` set to its parent's lease and treats it as a stricter
budget. Because its parent already leased those workers, the nested run does not lease from the
machine again. If a wrapper removes Quality's variables from the environment, the nested run
leases on its own. Leasing never waits, so this costs at most one extra worker per check.

## Settings

- `QUALITY_JOB_BUDGET` caps the workers of this run and of the runs it starts. When
  `--job-budget` is also set, the stricter value wins.
- `QUALITY_MACHINE_JOBS` sets the workers the machine offers to every Quality run together.
- `QUALITY_RESOURCE_DIR` sets where the shared lease files live.

On Unix the lease files live in `quality-resources-<uid>` in the system temporary directory.
Quality uses the directory only when the current user owns it and nobody else can write to it.
Otherwise it prints a note and keeps only the run's own budget. Leases are advisory locks that the
operating system releases when a process exits, so a crashed or killed run cannot hold workers.

To share a budget between containers of one user, point `QUALITY_RESOURCE_DIR` at a shared local
volume. To let a single run use more than the default machine capacity, raise
`QUALITY_MACHINE_JOBS`. Windows uses exclusive handles in the `quality-resources` folder
under the user’s temporary directory. Closing a handle releases the worker slot.

## Infrastructure failures in flaky reports

`quality ci flaky` separates failures caused by the infrastructure from failures of the code under
test, but only from evidence that the test reporter recorded. It never guesses a cause from timing
or output. A history sample may carry an optional `cause`:

```json
{
  "revision": "0123456789abcdef0123456789abcdef01234567",
  "environment": "linux",
  "suite": "unit",
  "test": "parses",
  "attempt": "2",
  "status": "failed",
  "cause": "timeout",
  "duration_ms": 30000
}
```

- `assertion`: the test ran, and an assertion or expectation failed.
- `timeout`: the test or its runner exceeded a time limit.
- `resource_contention`: the test could not get memory, processes, files, ports or similar.

A `cause` is allowed on `failed` results and, except for `assertion`, on `infra_error` results.
Two records for one attempt that differ only in their cause conflict and are rejected.

Each finding in `flaky`, `failures` and `regressions` now has a `classification` and `causes`,
which counts its failed attempts by cause:

- `assertion`: every failed attempt failed an assertion.
- `infrastructure`: every failed attempt timed out or lacked resources.
- `mixed`: every failed attempt has a cause, and both kinds occur.
- `unclassified`: at least one failed attempt has no recorded cause.

A cause explains a failure and never removes it. A failed attempt with an infrastructure cause is
still a failed attempt. It counts toward the failure rate, can make a test flaky or a regression,
and fails the check.

The new `infrastructure` list reports each test and revision with `infra_error` results and no
failed attempt. Before, such a test failed the check without appearing in any list. `counts` adds
`infrastructure`, the number of those findings, and `causes`, every failed attempt by cause.

## Migrating from Quality 4

- **Limits on every run.** Quality 4 set worker limits only with `--job-budget`. Quality 5 always
  sets them, using the machine's capacity as the default budget. A single check still gets every
  processor. Several concurrent checks now split them instead of each starting one worker per
  processor. To keep a larger share for one run, raise `QUALITY_MACHINE_JOBS`.
- **Shares follow the load.** A check can receive fewer workers than its planned share while other
  Quality runs are busy. A tool that needs a fixed number of workers should set it with its own
  command-line option.
- **Nested runs inherit the lease.** Checks receive `QUALITY_JOB_BUDGET`. A nested Quality run now
  stays within its parent's lease instead of planning for the whole machine.
- **Percentages and negative counts.** Quality 4 replaced `TURBO_CONCURRENCY=50%` or
  `CARGO_BUILD_JOBS=-2` with its own share. Quality 5 reads them as their tools do and keeps them
  when they are stricter.
- **Cache keys.** Quality 4 wrote budget limits into the task environment, so a different budget
  missed the result cache. Quality 5 sets them on the process only, and a cached pass is reused
  whatever the budget or load.
- **Failure kinds.** A tool that prints `JavaScript heap out of memory` now fails with
  `failure_kind: environment` instead of `code`. It still fails the run.
- **Flaky reports.** Histories without `cause` are read and judged exactly as before, and the exit
  status is unchanged. The report keeps `schema_version: 1` and only adds fields. Quality 4 rejects
  histories that contain `cause`, so record causes only once every reader runs Quality 5.
  `quality release validate` records runner timeouts and preserves an explicit `cause` from each
  `QUALITY_TEST_RESULTS` row. Unknown causes remain unclassified when the field is absent.
