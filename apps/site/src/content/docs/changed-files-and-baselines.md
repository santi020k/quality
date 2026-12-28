---

title: Changed files and baselines
description: Keep local and pull-request feedback focused without hiding failures.
---

## Changed-file mode

Use `--changed` with checks, formatting, or fixes:

```bash
quality check --changed
quality check --changed origin/main
quality format --changed
quality fix --changed
```

In CI, reporting and failure thresholds can be tuned separately. Both default to
`warning`; this run shows warnings and fails only on errors:

```bash
quality check --changed origin/main --fail-level error
```

Without a base, `quality` includes staged, unstaged, and untracked files. With a base, it also includes branch changes since that revision.

Configuration changes trigger the corresponding full analyzer because a rules change can affect files that were not edited. Project-wide analyzers also retain their required project scope.

Deleted paths participate in relevance checks. Deleting an analyzer
configuration triggers a full run, and deleting a source file still triggers
matching project-wide tasks and analyzers. File-scoped tools receive only paths
that still exist, so a deleted file is never passed to an executable.

Renames include both the removed path and the new path, so moving a configuration
file still triggers its full analyzer. Replacing a regular file with a symlink,
or a symlink with a regular file, also counts as a changed input.

Paths beginning with a dash receive an explicit relative-path prefix before
being passed as file arguments. The stable detekt CLI receives comma-separated
inputs; filenames containing a comma trigger a complete project check because
they cannot be represented unambiguously in that input list.

Adapter selection composes with changed-file mode:

```bash
quality check --changed origin/main --only eslint,astro-check
quality check --changed --only oxlint
quality format --changed --exclude swiftformat
```

Repository tasks can match changes through `inputs`, `extensions`, or
`config_files`. Editing a tracked symlink's target inside the project can
select a task through the link. Changing `quality.yml` selects every task.
Lockfiles, `package.json`, and runtime pins select tasks with `inputs` that
use those files. Quality includes dependents of affected tasks and the
prerequisites needed to run them. Remaining tasks appear as `unchanged`.
See [task selection and caching](/configuration/#order-inputs-and-the-result-cache).

## Baseline an existing repository

Create a baseline after verifying every required tool is installed and runs successfully:

```bash
quality baseline create
git add .quality-baseline.json quality.yml
```

Existing matching findings are suppressed on later checks; new findings still fail.

Fingerprints exclude line and column positions, so moving code does not create noise. Duplicate occurrences are counted, which means adding another copy of an existing violation is still detected.

## Safety rules

A baseline is refused when a required tool is missing, crashes, or returns output that cannot be fully parsed. Infrastructure failures must never become accepted code-quality debt.

Existing baselines also leave findings visible when a failed analyzer's output
cannot be fully parsed. A recorded warning cannot turn an execution failure into
a passing check.

Failure thresholds apply to fully parsed findings, including those from an
analyzer that exits successfully. An unsuccessful analyzer with unrecognized
output still fails when `--fail-level error` is selected.

Baseline creation accepts the same `--jobs`, `--timeout-seconds`, and
`--max-output-bytes` controls as checks. Raise the capture limit when a structured
report exceeds the default limit; incomplete findings must not become a baseline.

## Migrate renamed rules

After an analyzer upgrade, run `quality baseline migrate --tool unused-code`.
Use the diagnostic's tool ID. Quality runs fresh checks and previews rule changes.
It matches the path, tool, severity, message and occurrence count for every
finding from that tool. New, missing or ambiguous matches block the migration.
Review the mapping, then repeat with `--write` to replace the baseline atomically.
Inspect the diff and run the complete check before committing.
