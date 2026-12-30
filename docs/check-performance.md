# Find slow checks

Start in a trusted checkout. The profiler runs your configured checks, so it has the same
permissions and side effects as a regular check. For this repository, run the commands
below with `pnpm quality` to use the local CLI.

## Measure a change

```sh
quality perf check
quality perf check
quality perf history
quality perf compare
```

Keep the checkout, tools, worker budget and selection the same between runs. A faster second
run can reflect a warm cache. To isolate the cost of running the checks themselves, repeat
with `quality perf check --no-cache`. This disables Quality's result cache. Tools such as
Cargo and Turbo can still use their own caches.

Use wall time to measure how long you waited. Tasks running together overlap, so adding their
durations can overstate the cost. The critical path follows the last task to finish back through
the last dependency to finish at each step. Also check how long ready tasks waited for a worker.
An expensive check that finishes while another chain is still running may have little effect on total time.

A repeated command is a candidate to investigate. Two tasks can have identical arguments
and still need separate runs to verify different states. Quality keeps running both.

### Set a budget

```sh
quality perf check --budget 60s --format json
quality perf compare --fail-on-regression
```

A failed check still fails the command. A check that reaches or exceeds the budget fails the
budget even if the checks pass. A comparison flags a slowdown of at least 100 ms when it
also exceeds the percentage threshold (10% by default, configurable with `--threshold`). A lost cache hit counts when executing the task takes
at least 100 ms. Compare like workloads before using these signals in CI.

Quality retains up to 50 profiles under the worktree's Git directory. Profiles contain task
identifiers, statuses and timings. They omit command arguments, environment values and task
output. Use `--no-history` to avoid saving a run. Profiles larger than 1,000 tasks are
displayed without retention.

## Time a release

`quality perf release` combines a pre-push report, the jobs of one or more CI runs and,
optionally, publication runs into one timeline. It reads only the files you give it. It does
not run commands or contact GitHub. Paths are relative to the project root.

```sh
(
set -e
sample=$(mktemp -d)
trap 'rm -rf "$sample"' EXIT
quality ci show latest --hook pre-push --format json > "$sample/pre-push.json"
gh api --paginate --slurp "repos/OWNER/REPO/actions/runs/$CI_RUN/jobs" > "$sample/ci.json"
gh api --paginate --slurp "repos/OWNER/REPO/actions/runs/$PUBLISH_RUN/jobs" > "$sample/publish.json"
quality perf release --pre-push "$sample/pre-push.json" --ci "$sample/ci.json" \
  --publish "$sample/publish.json" --sha "$(git rev-parse HEAD)" --budget 15m
)
```

Choose the pre-push report for the push you are timing. Hook reports record times but lack a
commit ID. Quality checks their order against CI. Only GitHub jobs can be matched to `--sha`.
If the merge creates another commit, time that revision separately.

Repeat `--ci` or `--publish` for each workflow run. Each file can hold one response, the pages
that `--paginate` prints, the array that `--slurp` makes of them, or a bare array of jobs.
Add `--format json` for a report with `ok`.

Elapsed time runs from the first start to the last finish. Active time counts the moments when
something was queued or running, and counts overlapping jobs once. Idle time is the remainder,
such as the gap between the push and the first queued job or the wait for a publication
workflow. Each stage reports its jobs, peak concurrency, summed runner time and queue time
(`created_at` to `started_at`). If a job lacks a creation time or its creation time is later
than its start, the timeline uses the start time and marks its queue time as unknown.
The last job may only collect results. Check `longest_job` in each hosted stage to find
the longest-running job and its slowest step.

For a timeline to pass verification, each supplied stage must include work that ran.

- Each file must contain every job in its reported `total_count`. Each job must finish with
  `success` or `skipped` and have timestamps in order. Include only one attempt of each job.
- All jobs must carry the same full commit hash. You can abbreviate `--sha` to seven characters.
- A supplied pre-push report must cover every step, pass and end before CI queues its jobs.

An unverified timeline still shows timings. The command fails and leaves the budget uncounted.
Reaching the budget exactly is a miss. GitHub records whole seconds, so short gaps can differ
by up to a second. Runner time measures execution and can differ from billed time.

The report includes job and step names, run and job IDs, the commit, statuses and timings.
It omits commands, output, logs, URLs, runner details and file paths.

## Inspect the working tree

```sh
quality snapshot
quality snapshot --format json
```

The snapshot inspects the files Git lists for the project, including untracked files that Git
does not ignore. It reads file contents to measure how much data is shared. It does not run
checks, publish a result or change the index.

When planning cache hits, Quality can share a Git inventory and a batch of file hashes across
tasks with overlapping inputs. Each task still has its own cache key. A task that runs gets
fresh input checks before and after execution so a change during the run prevents storing a
stale pass.

## Find broad validation rules

```sh
quality impact audit --last 50
quality impact audit --config quality-impact.json --last 10 --format json
```

The audit replays up to 500 first-parent changes against today's [impact policy](impact-pipelines.md).
It does not check out older revisions, run historical commands or change the policy. Its counts
describe what the current planner would select for each individual change. A push that groups
several commits, an explicit full run and a workflow that reuses verified jobs can all differ.

Review frequent triggers alongside the checks that read those files. If a path belongs to one
node, verify that every consumer is covered before changing the rule. Keep shared toolchain
inputs and the planner itself global. A high trigger count alone cannot prove that a check is
safe to skip.

### Estimate task time

To weight the audit with measured durations, supply the JSON console report from a successful
full impact run on the same graph. Store it outside the checkout. The report can contain task
output and command arguments. Use it only in a trusted environment.

In a clean checkout, use `--results` without `--cache` to request fresh measurements even
when [Quality 6](quality-6.md) can reuse earlier passes. Pass the JSON printed to standard
output to the audit. The separate `results.json` file is for `quality impact verify`.

```sh
sample=$(mktemp -d)
quality impact run --full --results "$sample/results.json" --format json > "$sample/full-run.json"
quality impact audit --last 50 --timings "$sample/full-run.json"
```

The audit requires one uncached passing result per node. It sums the sample durations of the
nodes selected for each commit and reports the difference from running every node every time.
Concurrent work overlaps, so the difference estimates aggregate task time. It does not predict
elapsed time or authorize skipping future validation.
