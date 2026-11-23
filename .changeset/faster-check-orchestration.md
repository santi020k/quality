---
"@quality/cli": minor
"@quality/action": minor
---

Make `quality check` gates faster without changing existing configurations.

Tasks accept `depends_on`, `inputs`, and `cache`. Independent tasks keep running
in parallel; a task with `depends_on` starts only after those tasks pass, and is
reported as skipped (failing the run) when one does not. A task that declares
`inputs` reuses its last clean pass while those files, its command, its
dependencies, and the repository's lockfiles and runtime pins are unchanged.
Tasks without `inputs` are never cached. Results live under `.quality/cache`
(`cache.directory` or `QUALITY_CACHE_DIR` moves it, `cache.enabled: false` or
`--no-cache` turns it off). The cache needs a Git work tree.

Reports gain the run's wall time, a `cached` marker, and a `skipped` list, and
readable runs inside GitHub Actions now write the per-adapter timing table to
the job summary, slowest first.

The ESLint adapter can use ESLint's own cache, but only when
`tools.eslint.cache: true` is set: it then passes
`--cache --cache-strategy content` with a location under the Quality cache
directory, unless its arguments are customized or the cache is disabled. It is
off by default because ESLint caches each file by its own contents, so
type-aware or cross-file rules (the default in
`@santi020k/eslint-config-basic`) can reuse a stale pass after another file
changes. Enable it only for configurations whose rules read one file at a time.

Add `quality tasks import [SCRIPT]`, which splits a serial package script (a pure
`&&` chain, `run-s`, `run-p`, or `npm-run-all` list, including nested scripts)
into one task per step. The original order is preserved with `depends_on`;
`--independent ID` frees a named step, and `--independent-known` frees only
read-only lint, type, format, spell, and unused-code checks. Scripts that need a
shell are refused or kept as one task. `--dry-run` prints the plan. Writing
edits only the `tasks` block, so comments and formatting elsewhere survive.

Add `quality impact run`, which computes the same plan as `quality impact plan`
and executes its selected nodes in dependency order through the worker pool.
`--plan` and `--results` write the files `quality impact verify` reads, and the
opt-in `--cache` reuses clean passes of nodes whose inputs are unchanged.

The reusable pnpm workflow and the `setup-pnpm` action gain opt-in inputs; every
existing input keeps its behavior. `task-cache-save: default-branch` makes the
task-output cache restore-only away from the default branch, `quality-cache`
restores and saves the Quality result cache, and Playwright browsers are cached
by the installed Playwright version (the action accepts `playwright-browsers`
too). The workflow also accepts `pull-request-command` with `QUALITY_BASE_REF`
for changed-file checks and `quality-version` to install an exact release.

`quality init` (and a preset applied to a repository without tasks) now imports
a gate script that is a pure serial chain as one task per step, in its original
order, instead of one opaque `repository-check` task. Scripts that need a shell
are still imported whole, and an existing `quality.yml` is never rewritten
unless `--force` is passed.

Declared `inputs` now also select tasks in `quality check --changed`: a task
none of whose inputs changed is reported under `unchanged` (pretty, agent, JSON,
and the job summary) instead of running, unless a selected task depends on it.
Lockfile, `package.json`, runtime-pin, and `quality.yml` changes still select
every such task. Tasks without `inputs` behave as before.

Add `quality cache dir`, `quality cache prune` (age and entry limits, with
`--dry-run`), and `quality cache clear`. Reusing a result refreshes it, and the
reusable workflow prunes before the cache is saved, so a persisted cache
directory stays bounded.

The Action gains `cache-directory` (also an output), `no-cache`, and
`prune-cache` inputs. Their defaults keep the previous behavior, and
`--no-cache` is passed only on request so older pinned CLI versions still work.

Migration: Quality 2.0 and 2.1 reject the new configuration keys, so upgrade
`.quality-version`, the Action or workflow pin, and every installed binary
before committing a configuration that uses `depends_on`, `inputs`, or `cache`.
Contributors' managed Git hooks fail with install instructions until they
install the pinned version. See the "Migrate to parallel, cached gates" guide.
