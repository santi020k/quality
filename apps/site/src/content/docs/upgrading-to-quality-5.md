---

title: Upgrade to Quality 5
description: Upgrade from Quality 4 to 5. Preview the migration, update your configuration and CI workflows, check reports, and roll back if needed.
---

Run the Quality 5 binary from the repository root before you change the pin.
`quality migrate` previews what the upgrade needs and leaves project files
untouched.

```bash
quality migrate
```

Resolve each `action` and check each `review` item by hand. The audit exits
with code `1` when actions remain and `2` if the audit fails. A report with
only `ready` and `review` items exits with code `0`. When you are ready, apply
the conversions the audit can make and review them:

```bash
quality migrate --write
git diff -- quality.yml
```

Use the report to decide which steps apply to your repository.

- [Check the format of `.quality-version`](#check-the-pin-format).
- [Update Action and workflow version inputs](#update-action-and-workflow-version-inputs).
- [Rename report flags](#rename-report-flags) in scripts, hooks and workflows.
- [Review the new severity defaults](#review-the-new-severity-defaults).
- [Move `custom` adapters to tasks](#move-custom-adapters-to-tasks).
- [Update JSON and SARIF consumers](#update-json-and-sarif-consumers).
- [Declare who writes the revision](#declare-who-writes-the-revision) for deploy
  targets with `check.revision_url`.
- [Upgrade Knip](#upgrade-knip) if you use the default adapter.
- [Move incremental CI to the CLI](#move-incremental-ci-to-the-cli) if your
  workflows import planner scripts.
- [Review worker limits](#review-worker-limits) on shared machines.

With Quality 5.4 or later, the same audit also lists what Quality 6 removes.
See [Prepare for Quality 6](/commands/#prepare-for-quality-6).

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
quality migrate
quality doctor
quality check
```

## Check the pin format

Quality 5 reads `.quality-version` with the same parser as release versions.
Quality 4 accepted leading zeros, such as `05.0.0-rc.01`, and skipped numbers
too large to compare. Quality 5 refuses these pins everywhere, including in the Git
hooks and in every Action that reads a version file, which also refuse a `v`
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

## Update Action and workflow version inputs

The root Action, `setup-quality`, `check-pr-title` and the reusable pnpm and PR
title workflows accept the same two inputs.

| Input          | Value                                                                                |
| -------------- | ------------------------------------------------------------------------------------ |
| `version`      | One exact release, such as `5.0.0` or `v5.0.0-rc.1`. Takes precedence over the file. |
| `version-file` | Path to the pin, relative to the working directory or the PR base checkout.          |

Rename `quality-version` to `version`. The reusable pnpm workflow skips the
installation when both inputs are empty. Set `version-file: .quality-version`
there to use the project pin. The other integrations read this file by default.
For the reusable PR title workflow, replace `quality-range` with an exact
`version` or a pin. Without either, the workflow uses its own release from
5.4 onward. Earlier 5.x workflows use the latest Quality 5 release.

For example, a repository with a pin can simplify its title check.

```yaml
# Quality 4
- uses: santi020k/quality/actions/check-pr-title@<full-commit-sha> # v4.7.0
  with:
    quality-version: 4.7.0

# Quality 5
- uses: santi020k/quality/actions/check-pr-title@<full-commit-sha> # v5.0.0
```

The root Action no longer accepts `latest`, and `v5`, `5.0` or `05.0.0` still
fail. Leave `version` empty to install the release in `.quality-version` from the
Action's `working-directory`. When that default file is absent, the Action
installs its own release, so `santi020k/quality@v5.0.0` installs Quality 5.0.0.
A `version-file` you set explicitly must exist.

```yaml
- uses: santi020k/quality@v5.0.0
  with:
    working-directory: apps/mobile # reads apps/mobile/.quality-version
```

## Rename report flags

`--report` used to mean two different files. Quality 5 names each flag after the
format it writes:

| Quality 4                                         | Quality 5                                       |
| ------------------------------------------------- | ----------------------------------------------- |
| `quality check --report quality.sarif`            | `quality check --sarif quality.sarif`           |
| `quality format --check --report quality.sarif`   | `quality format --check --sarif quality.sarif`  |
| `quality fix --report quality.sarif`              | `quality fix --sarif quality.sarif`             |
| `quality ci local --report reports/local-ci.json` | `quality ci local --json reports/local-ci.json` |

Search scripts, `package.json`, `quality.yml` hook steps and workflows for
`--report ` and update each one. `--report-level` is unchanged. The root Action's
`sarif` input and output keep their names.

`quality doctor` no longer accepts `--format sarif`, because it reports setup
rather than code findings. Use `--format json` instead. A check preview now
accepts `--format pretty` explicitly, as well as `--format json`:

```bash
quality check --dry-run --format pretty
quality check --dry-run --format json
```

## Review the new severity defaults

`quality migrate` always reports this change for review under `severity`.
This reminder does not block the upgrade.

`quality check` now defaults to `--report-level warning` and
`--fail-level warning`, and so does the root Action. Information diagnostics are
hidden and never fail a run unless you ask for them.

A diagnostic at or above `--fail-level` now fails the run even when its analyzer
exits successfully. Quality 4 could pass a tool that printed a warning and exited
with `0`. Expect new failures from such tools after the upgrade, and fix them or
set the threshold you intend.

`--strict` includes information diagnostics. It fails on every diagnostic, a
missing analyzer or a truncated result.

| Goal                                         | Flags                 | Action inputs        |
| -------------------------------------------- | --------------------- | -------------------- |
| Default: show and fail on warnings or errors | none                  | none                 |
| Show warnings, fail only on errors           | `--fail-level error`  | `fail-level: error`  |
| Show and fail on everything                  | `--strict`            | `strict: true`       |
| Show information, fail on warnings           | `--report-level info` | `report-level: info` |

## Move `custom` adapters to tasks

The `custom` section is deprecated. All Quality 5 releases will read it.
Quality 6 will remove it. Run `quality migrate --write` to move to `tasks`. Tasks now accept the
fields that only external adapters had: `enabled`, `file_mode`, `format_args` and
`fix_args`. `quality migrate --write` converts each `custom` entry to a task with
the same ID. `check_args` becomes `args`, and the conversion writes `file_mode`
explicitly to preserve the old default of `append`. Quality 5 also translates
legacy entries in memory until you migrate the file. Quality 5.4 warns about
them, and Quality 6 rejects them outside `quality migrate`.

```yaml
# Quality 4
custom:
  acme-lint:
    name: ACME Lint
    command: ./tools/acme-lint
    extensions: [swift, kt]
    check_args: [scan]
    format_args: [format]
    fix_args: [fix]

# Quality 5
tasks:
  acme-lint:
    name: ACME Lint
    command: ./tools/acme-lint
    args: [scan]
    extensions: [swift, kt]
    file_mode: append
    format_args: [format]
    fix_args: [fix]
```

Review the result with `git diff -- quality.yml`, and move by hand any entry the
report marks `review`. Selection by ID with `--only` and `--exclude` and existing
baseline entries keep working because the ID is unchanged. See
[Repository tasks](/configuration/#repository-tasks).

## Update JSON and SARIF consumers

Update readers before switching producers. The [version 2 reports](/compatibility/#stable-contracts)
now require `schema_version: 2` and a boolean `ok`. Read `ok` for success.
For archived Quality 4 output, keep the [Quality 4.7 schemas](https://github.com/santi020k/quality/tree/v4.7.0/apps/site/public)
and the existing version 1 outcome logic. A missing `ok` in a version 1 report
does not indicate failure. Other reports, including check previews, use version 1.

These commands gain `--format json`:

- `quality hooks status`
- `quality preset list`, `quality preset show` and `quality preset diff`
- `quality tasks import`
- `quality release init`, `quality release version`, `quality release sync` and `quality release notes`
- `quality deploy build`, `quality deploy run` and `quality deploy record`
- `quality stack update`

Quality validates a SARIF log only when it contains a `runs` array. Quality's own
logs always have one. A hand-written or merged file passed to the review Action's
`sarif` input without `runs` is rejected. See
[Compatibility](/compatibility/#stable-contracts) for the published schemas.

## Declare who writes the revision

Every deploy target with `check.revision_url` must set `revision_file`, or set
`external_revision: true` when the platform or a custom command serves the
marker. Preview the conversion, apply it, and review the result:

```bash
quality deploy migrate
quality deploy migrate --write
git diff -- quality.yml
```

With Quality 5.4 or later, `quality migrate --write` converts the same steps.
`quality deploy migrate` is deprecated in 5.4 and removed in Quality 6.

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
files from Git, then reinstall Quality 4. Restore the `custom` section and the
`--report` flags, and the `quality-version` inputs your workflows passed. Remove
`external_revision` and restore the revision settings and deploy steps supported
by the previous version. Restore any planner scripts that your Quality 4
workflows imported. Run `quality hooks install` with Quality 4 in each clone that
uses managed hooks.
