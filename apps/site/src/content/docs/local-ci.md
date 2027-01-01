---

title: Local CI and PR gates
description: Run reproducible pull-request checks before pushing and inspect the remaining GitHub-only boundary.
---

`quality` can run a repository's version-controlled Git hook as a timed local CI
gate. This catches deterministic failures before a push consumes a hosted
runner, while GitHub Actions remains authoritative for the exact pushed commit.

## Inspect coverage

```bash
quality ci plan
quality ci plan --strict
quality ci plan --hook pre-commit --format json
```

The default plan compares pull-request workflows with `hooks.pre-push` in
`quality.yml`. Each workflow step is classified as:

- **covered** when its normalized `run:` command and working directory exactly
  match a local hook step;
- **GitHub-only** when it uses an action, expression, or conditional that needs
  GitHub context;
- **uncovered** when it is a plain command that could run locally but is absent
  from the selected hook.

The comparison is deliberately exact. It does not claim that a broad wrapper
script covers a different workflow command, because doing so would turn an
inference into false parity. Declare the relationship explicitly when a broader
local wrapper genuinely includes the CI command:

```yaml
hooks:
  pre-push:
    steps:
      - name: Run full local validation
        command: pnpm
        args: [run, pre-push]
        covers:
          - pnpm run ci
```

`covers` affects the plan only; execution still runs the declared hook command.
Use `--strict` in adoption checks to reject uncovered commands.

Workflow- and job-level `defaults.run.working-directory` values are resolved
before comparison. A declared `env` or custom `shell` is not silently treated
as equivalent to a local hook: static context is uncovered, while expressions
that require GitHub context remain GitHub-only.
Jobs pinned to a different runner operating system are also GitHub-only; a
matching command on macOS does not claim coverage for Windows or Linux.

## Run the gate

```bash
quality ci local
quality ci local --hook pre-commit
quality ci local --step 2
```

Steps run sequentially and stop after the first failure. The terminal report
shows each step's wall time, the total wall time, the exit code and a concise
tail of bounded failure output, followed by normalized diagnostics and a focused rerun command. `--step`
accepts a one-based number from the plan or prior report. When a step forwards
Git hook arguments, the rerun uses a `<git-hook-args>` placeholder instead of
persisting values such as remote URLs; replace it with the original hook
arguments.

Just above the final wall-time line, a failed run names the step that stopped
it, its exit code and time, how many later steps did not run and the command to
retry only that step. Runs of two or more steps also name the slowest step and
its share of the wall time. JSON reports are unchanged.

Hook steps default to the generic `path:line[:column]` parser. Select a
structured parser when the command emits that format:

```yaml
hooks:
  pre-push:
    steps:
      - name: Lint source
        command: pnpm
        args: [exec, eslint, ., --format, json, --max-warnings=0]
        parser: eslint-json
```

Failed reports then include normalized file, line, column, severity, message,
and rule fields. Structured parsers read standard output independently of
standard error, so a tool warning cannot corrupt a JSON report. Successful hook
output is never treated as a diagnostic.

Managed Git hooks use this same execution and reporting path. A typical policy
keeps `pre-commit` limited to staged-file checks and uses `pre-push` for affected
tests and builds:

```yaml
hooks:
  pre-commit:
    steps:
      - name: Check staged files
        command: pnpm
        args: [exec, lint-staged]
  pre-push:
    steps:
      - name: Run affected validation
        command: pnpm
        args: [run, pre-push]
```

`quality init` and presets import root package scripts named `pre-commit`, `pre-pull`, or `pre-push`, including the spellings without hyphens. A declared Commitprompt dependency supplies the commit-message validator; otherwise, [`quality commit check`](/commands/#quality-commit-check) does when the repository has Commitlint rules that Quality can read. A declared Pawl dependency supplies `pawl check --changed` when the repository has no pre-commit script. In a Git commit hook, Pawl selects the staged paths and reads their working-tree contents. Keep an existing staged-snapshot workflow such as lint-staged when partial staging matters. Presets keep explicitly configured hooks.

## Reuse passes across commits

To run an expensive source check once across an agent session, commit and push,
declare the same step with the same inputs in both hooks. For example, in a
single Go module whose tests read only Go files and the module files:

```yaml
hooks:
  pre-commit:
    - run: [go, test, ./...]
      inputs: ["**/*.go", go.mod, go.sum]
  pre-push:
    - run: [go, test, ./...]
      inputs: ["**/*.go", go.mod, go.sum]
```

After staging, run `git hook run pre-commit` with the managed hook installed.
This gives an agent the same Git environment as a commit. You can also run
`quality ci local --hook pre-commit` directly. A second run can
reuse the pass, even after a staged documentation edit. Changing a Go file
runs the tests again. Include fixtures, embedded files and build configuration
if the tests read them. Leave out `inputs` for formatters, checks that inspect
the staged diff and commands with side effects.

Pre-commit reuse requires the entire working tree to match the index.
Unstaged edits, untracked files, conflicts and temporary indexes cause a
fresh run. Without `inputs`, pre-commit always runs. Pre-push still requires
a clean commit. A different environment, including a different `PATH`, can
cause a fresh run. For recognized source checks with declared inputs,
Quality removes `QUALITY_HOOK`, `GIT_AUTHOR_NAME`, `GIT_AUTHOR_EMAIL`,
`GIT_AUTHOR_DATE` and `GIT_EDITOR` from the check and its cache key.

Outside CI, a pre-push source check such as `cargo test`, `go test ./...`,
`pnpm exec eslint .` or `pnpm run test` can reuse its own pass from the last hour
in the same clone. By default the pass is bound to the clean commit, refs and
push input. To reuse it on another clean commit, such as after rewording a
commit or changing only documentation, declare every repository file the step
reads:

```yaml
hooks:
  pre-push:
    steps:
      - name: Test the crate
        command: cargo
        args: [test, --locked]
        inputs: [src/, tests/, Cargo.toml, Cargo.lock]
```

Inputs use the same repository-relative paths and globs as task `inputs`. The
pass is then bound to the tracked files they select, the ignored files among
them, the step's configuration, every inherited environment variable, the
platform, the Quality release and the resolved toolchain. The step runs when
its inputs leave out a manifest, lockfile or
tool configuration it reads, such as `Cargo.lock`, `go.sum`, `package.json` or
`tsconfig.json`, and when the hook sets `expose_push_range`. Declare inputs only
for steps that read nothing else from the repository, its refs or the push
input. `quality ci local --step N` always runs the step.

When a pre-push step runs instead of reusing a pass, its progress line says why:

```text
Running step 2/3: Test the crate (not reused: its declared inputs leave out `Cargo.lock`, which `cargo` reads)
```

## Use the actual push range with Turbo

Git sends the proposed ref updates to the pre-push hook on standard input. Each step in a managed pre-push hook receives the complete stream, even when an earlier step reads it to the end. This also works with another hook manager that calls `quality hooks run pre-push "$@"`. [Git pre-push protocol](https://git-scm.com/docs/githooks#pre-push)

Set `expose_push_range: true` to let a repository script select affected packages. Quality exports `QUALITY_PUSH_BASE` and `QUALITY_PUSH_HEAD` when Git proposes one fast-forward update to an existing branch, the local tip matches the checked-out commit, and Git reports a clean working tree. The base comes from the destination Git reports, including when the local and remote branch names differ.

```yaml
hooks:
  pre-push:
    expose_push_range: true
    steps:
      - command: pnpm
        args: [run, check:root]
      - command: sh
        args:
          - -c
          - |
            if [ -n "${QUALITY_PUSH_BASE:-}" ] && [ -n "${QUALITY_PUSH_HEAD:-}" ]; then
              export TURBO_SCM_BASE="$QUALITY_PUSH_BASE" TURBO_SCM_HEAD="$QUALITY_PUSH_HEAD"
              exec pnpm exec turbo run check test --affected
            fi
            exec pnpm exec turbo run check test
```

Replace `check:root`, `check`, and `test` with your repository's tasks. The example runs the full workspace checks on new branches, tags, deletions, divergent histories, multi-ref pushes, dirty worktrees, and manual `quality ci local` runs. Keep hosted checks on the pushed commit for developers who push a different revision from their checkout.

## Check before pulling

Git provides native commit and push hooks. The `pre-pull` gate runs when you invoke `quality pull`. Configure the steps that must pass before Git fetches or integrates changes. [Git hook reference](https://git-scm.com/docs/githooks)

```yaml
hooks:
  pre-pull:
    steps:
      - name: Check local edits for whitespace errors
        command: git
        args: [diff, --check, HEAD, --]
```

```bash
quality ci local --hook pre-pull       # Run only the checks
quality pull -- --ff-only origin main  # Check, then pull
```

The wrapper requires a configured gate, passes arguments after `--` directly to Git, and stops on a failed check with exit code `1`. If Git then fails, the command exits with `2` and names Git's status. Status `2` also reports a missing gate or invalid configuration. A script that needs Git's own status can run `quality ci local --hook pre-pull -- <args> && git pull <args>`. Use `pass_hook_args: true` on a step that needs the same pull arguments. This gate works alongside other Git hook managers. Plain `git pull` keeps Git's usual behavior.

## Reports and privacy

The 20 most recent runs of each hook store metadata without command output
under the Git directory at `quality/local-ci/` (per-worktree in a linked
worktree). Frequent commit-message checks cannot evict pre-push history. The
history stays outside the worktree and cannot be committed accidentally. A history write failure emits a warning but
does not change the gate result. Disable history with `--no-history`.

Inspect timing and status without retaining command output or diagnostics:

```bash
quality ci history --hook pre-push
quality ci show latest --hook pre-push
quality ci compare --hook pre-push
quality ci compare run-1790000000000 latest --format json
```

`compare` defaults to the latest run and the preceding run of the same hook
with the same executed step identities. It reports total and per-step duration
changes. A skipped step has no duration delta; an explicit base can compare
different workloads. Selectors accept `latest`, `previous`, a millisecond
timestamp, a `run-<timestamp>` ID, or its `run-<timestamp>-<sequence>` collision form.
`previous` selects the second-newest retained run after applying the hook filter.

Concurrent runs receive distinct IDs even when they start in the same millisecond.
Use the full ID from `history` to select a particular run. When you select an older
head without an explicit base, comparison uses the preceding comparable run.

Quality 6 writes new run files with schema version 2 and reads retained runs of
versions 1 and 2. `history` and `compare` output stays the same.

### Check a time budget

To check a known retry against a 15-minute target, read its row as soon as
the hook finishes. Use `--limit 1` for the latest run of that hook.

```bash
quality ci history --hook pre-push --limit 1 --budget-seconds 900
```

Each row shows how much time remained or how far the run exceeded the budget.
Only runs in which every step passed count toward the totals. A run must finish
in **less than** 900 seconds to meet this target. At or above the limit, the row
also names the slowest step and its share of elapsed time. Failed runs and runs
with skipped steps, including focused retries of a single step in a longer hook,
are listed separately.

The budget accepts positive whole seconds and requires `--hook`. Omit it for
`--format json`. History keeps the latest 20 runs per hook, including the time
spent in the hook on this machine. Queue time, other hooks and remote CI fall
outside that measurement. History cannot distinguish a retry from a first attempt.
Use the run ID with `quality ci show` to inspect individual steps.

### Save a complete report

Write a complete versioned report explicitly when another local tool needs the
captured output:

```bash
quality ci local --json reports/local-ci.json
```

`--json PATH` writes the report while the console keeps the format you chose.
Quality 4 named this flag `--report`.

Combined output retention defaults to 1 MiB per step and can be changed with
`--max-output-bytes`. Explicit reports may contain anything printed by a check;
do not commit or share them when a command may expose sensitive information.
The contracts are published as the [plan schema](/quality-ci-plan.schema.json),
[run-report schema](/quality-local-ci.schema.json),
[history schema](/quality-local-ci-history.schema.json), and
[comparison schema](/quality-local-ci-comparison.schema.json).

## Pin the project CLI

Quality 2 and newer enforce `.quality-version` in the selected project root
(the directory passed to `--root`, or the current directory). Write a released
version without a leading `v`:

```bash
installed=$(quality --version) && printf '%s\n' "${installed#quality }" > .quality-version
```

When the running version differs, Quality tries to run the exact release
from the project’s installed `@santi020k/quality` package, then from
`$QUALITY_HOME/versions/<version>`. It checks the candidate before handing
over the command. No download is required. To choose a binary explicitly,
set `QUALITY_PIN_BINARY` to its absolute path. An invalid override stops the
command.

Use `QUALITY_PIN_RESOLUTION=cache` to skip npm or `off` to disable handoff.
Unset `QUALITY_PIN_BINARY` before using `off`. If no exact release runs,
a newer CLI in the same major version warns and continues. Hooks accept any
newer release with a warning so the commit updating the pin can run. Other
mismatches stop with installation instructions.

The pinned release may know a command or flag that the running CLI cannot
parse. Quality hands such a project command over in the same way. If no exact
release runs, the parse error comes first and the pin's diagnostic follows it
on stderr, with exit code `2`.

`quality stack`, `quality migrate` and `quality deploy audit` can inspect an
outdated pin. They run with the current CLI and keep their own parse errors.
A parent repository’s pin does not apply automatically to another `--root`.
See [local CLI resolution](https://github.com/santi020k/quality/blob/main/docs/local-cli.md)
for cache locations and trust checks.

## What remains in GitHub

Local CI does not emulate hosted runner images or execute arbitrary `uses:`
actions. Secrets, GitHub permissions, service containers, CodeQL and dependency
review services, deployment, release publication, and platform-specific hosted
checks remain GitHub-only. Keep one protected GitHub check for the exact pushed
commit even after the local gate passes.
