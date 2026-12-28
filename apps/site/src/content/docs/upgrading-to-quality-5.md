---

title: Upgrade to Quality 5
description: Move a repository from Quality 4 to 5. Fix the version pin, deploy revision checks, Knip and incremental CI, then roll back if needed.
---

Run the Quality 5 binary from the repository root before you change the pin.
The migration report leaves project files untouched.

```bash
quality migrate --dry-run
```

Resolve each `action` and check each `review` item by hand. The audit exits
with code `1` when actions remain and `2` if the audit fails. A report with
only `ready` and `review` items exits with code `0`.

Use the report to decide which steps apply to your repository.

- [Check the format of `.quality-version`](#check-the-pin-format).
- [Declare who writes the revision](#declare-who-writes-the-revision) for deploy
  targets with `check.revision_url`.
- [Upgrade Knip](#upgrade-knip) if you use the default adapter.
- [Move incremental CI to the CLI](#move-incremental-ci-to-the-cli) if your
  workflows import planner scripts.
- [Review worker limits](#review-worker-limits) on shared machines.

## Change the version

Update `.quality-version`, the Action and its `version` input, reusable workflows
and install commands in one change. Check CI images and onboarding scripts too.
The migration report lists each `santi020k/quality` reference still pinned to a
Quality 4 tag, and each `version` or `quality-version` input that still names
Quality 4. Move tags to `v5.0.0`, or pin the release commit with a `# v5.0.0`
comment. The report can't resolve commits offline, so it asks you to confirm a commit
whose comment names Quality 4.

If you install Quality through npm, update `@santi020k/quality` in the root
`package.json` to match the pin and refresh the lockfile. The audit flags
simple ranges such as `^4.7.0` and names npm scripts that run the copied
incremental CI planner, gate or tests.

The root Action accepts an exact release or `latest`. Values such as `v5`, `5.0`
or `05.0.0` fail in `setup-quality` and `check-pr-title`, and the reusable pnpm
workflow needs the tag form, such as `v5.0.0`. The report lists each input that
Quality 5 refuses.

When the running CLI differs from the pin, Quality 5 looks for the exact release
in the project's installed `@santi020k/quality` package and a per-version cache.
Set `QUALITY_PIN_RESOLUTION=cache` to skip the package lookup or `off` to disable
automatic resolution. Without a matching binary, a newer stable release of the
same major version can still run with a warning. See
[the local CLI notes](https://github.com/santi020k/quality/blob/main/docs/local-cli.md).

Update the pin before using other Quality 5 commands. Quality 4.5.1 rejects
`revision_file`, and Quality 4.7.0 rejects `external_revision`. After converting your
configuration, reinstall managed hooks once per clone with the Quality 5
binary. For a project that installs Quality with pnpm, run the following.

```bash
pnpm exec quality hooks install
pnpm exec quality hooks status
```

The new launchers look for the pinned release even if Quality 4 appears
first on `PATH`. See [Upgrading Git hooks](https://github.com/santi020k/quality/blob/main/docs/hook-upgrade.md)
for cache and standalone installs.

After you complete the applicable steps below, repeat the audit and run the full gate.

```bash
quality migrate --dry-run
quality doctor
quality check
```

## Check the pin format

Quality 5 reads `.quality-version` with the same parser as release versions.
Quality 4 accepted leading zeros, such as `05.0.0-rc.01`, and skipped numbers
too large to compare. Quality 5 refuses these pins everywhere, including in the Git
hooks and the `setup-quality` and `check-pr-title` Actions, which also refuse a `v`
prefix in the file:

```text
invalid version `05.0.0-rc.01` in .quality-version: `05.0.0-rc.01` is not a semantic version
Use MAJOR.MINOR.PATCH without a v prefix or leading zeros (for example, 5.0.0 or 5.0.0-rc.1).
Write `5.0.0-rc.1` instead: printf '%s\n' 5.0.0-rc.1 > .quality-version
```

When the only problem is a `v` prefix or leading zeros, the error shows the
corrected pin and the command that writes it. Leading zeros in build metadata,
such as `+build.01`, are valid and stay as they are. A number too large for an
unsigned 64-bit integer has no automatic correction. Write the release you
actually use.

## Declare who writes the revision

Every deploy target with `check.revision_url` must set `revision_file`, or set
`external_revision: true` when the platform or a custom command serves the
marker. Preview the conversion, apply it, and review the result:

```bash
quality deploy migrate
quality deploy migrate --write
git diff -- quality.yml
```

Follow [Migrate revision checks to Quality 5](/deployments/#migrate-revision-checks-to-quality-5)
for the steps the migration cannot convert.

## Upgrade Knip

The Knip adapter now always requests Knip's GitHub Actions reporter and no longer
reads the installed version first. Install Knip 5.64.0 or later before you
upgrade. Custom `check_args` still replace the defaults. See
[Knip](/adapters/).

## Move incremental CI to the CLI

`quality ci incremental plan`, `gate` and `test` replace the planner and gate
scripts that repositories copied or imported. They need Node.js 20 or later.
Replace direct imports of those scripts with the CLI or the pinned Actions.

`.github/incremental-ci.json` is stricter:

- Each job declares nonempty `paths`, maps to impact graph nodes with inputs
  through `node` or `nodes`, or sets `fresh: true`.
- Each job and matrix lane has a unique display name that matches the workflow.
- Job IDs, lane IDs, step IDs and matrix keys must be unique within their
  group even when you ignore case. Rename `Test` and `test` to distinct IDs
  such as `unit` and `integration`. Update workflow references and `needs`.
  Quality reserves `plan` for the planning job and `lane` for the matrix key,
  including capitalization variants.
- The gate rejects empty or malformed selections instead of passing them.

For workflows that used a custom planner, move each lane’s display name and
paths into its entry in `lanes`. Keep job-wide inputs on the job. If a job has
no declared inputs, use `fresh: true` until you know which files it reads.

If your old planner required specific steps to pass, keep that requirement in
the workflow gate. A successful job alone cannot prove that a step ran. Use
`fresh: true` while migrating those jobs and test a skipped step before enabling reuse.

Replace `INCREMENTAL_CI_FULL=true` with `quality ci incremental plan --full`
or set the Action’s `full` input to `true`. The Action now accepts only `true`
or `false` for `full`, and the migration report flags other values. The plan summary reports reuse,
reasons for rerunning checks and estimated runner time saved. Parallel jobs
can save more runner time than the elapsed time of the workflow.

Run the built-in examples first. Then pass your own scenarios to test your workflow.

```bash
quality ci incremental test
quality ci incremental test --fixtures ci/scenarios.json
```

Follow [Migrate to Quality 5](/github-actions/#migrate-to-quality-5) in the
GitHub Actions guide for an example configuration, matrix lanes and steps.

## Review worker limits

Concurrent checks, and other Quality runs on the same machine, now share one pool
of worker slots. Nested tools receive the smallest limit that applies. If a machine
ran several gates at full width before, set `QUALITY_MACHINE_JOBS` for the shared
pool or `QUALITY_JOB_BUDGET` for a single run. See
[Control diagnostics and worker counts](/configuration/#control-diagnostics-and-worker-counts).

Release validation now records command timeouts, and flaky reports include
infrastructure and classification fields. Read those fields before you retry a
failure.

## Roll back

Restore the previous `.quality-version`, `quality.yml`, Action pin and workflow
files from Git, then reinstall Quality 4. Remove `external_revision` and restore the
revision settings and deploy steps supported by the previous version. Restore any planner
scripts that your Quality 4 workflows imported. Run `quality hooks install`
with Quality 4 in each clone that uses managed hooks.
