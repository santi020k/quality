# Audit a Quality upgrade

`quality migrate` checks a repository offline before you upgrade it. Run the
Quality 6 binary from the repository root while `.quality-version` still names
5.x. `quality migrate` and `quality deploy audit` run before the pin moves. Wait until the pin moves
before using Quality 6 to install hooks or run checks. Follow the
[upgrade guide](../apps/site/src/content/docs/upgrading-to-quality-6.md) for
hooks, deployment checks and rollback. For a 4.x repository, start with
[Quality 5](#upgrading-from-quality-4-to-5).

The default run is a preview and leaves every file untouched. `--dry-run` asks
for the same preview explicitly. Review the findings before using `--write`.

```bash
quality migrate
quality migrate --format json
quality migrate --write
git diff -- quality.yml
```

The audit exits with 0 when nothing blocks the upgrade, 1 while any `action`
remains, and 2 when the audit itself fails. A refused `--write` adds a `config`
action and also exits with 1. The JSON report has `schema_version`, `ok`,
`dry_run`, `target_major`, `ready`, `written` and `findings`. Each finding has
`area`, `status`, `message` and, unless it is `ready`, `fix`.

| Status   | Meaning                                                |
| -------- | ------------------------------------------------------ |
| `ready`  | Nothing to do in this area.                            |
| `review` | Nonblocking advice. Read the suggested next step.      |
| `action` | Change this before upgrading. The `fix` line says how. |

## Prepare for Quality 6

Quality 6 rejects `custom`, the older Way aliases and exceptions without a
reason. `quality migrate` still reads all of them. `--write` plans every
conversion together, checks that the result loads in Quality 6 with the same
configuration, and writes `quality.yml` once. If any conversion needs a manual
edit, the whole file stays unchanged. Resolve those findings and run the command
again. A second run on a converted file writes nothing. `--write` never edits the
pin, workflows, scripts, hooks or `package.json`.

| Quality 5                                                   | Quality 6                        | How to move                                                                 |
| ----------------------------------------------------------- | -------------------------------- | --------------------------------------------------------------------------- |
| `custom` adapters                                           | `tasks`                          | `quality migrate --write`                                                   |
| `extends: santi020k`, `santi020k@1` or `npm:@santi020k/way` | `extends: "@santi020k/way@1"`    | `quality migrate --write`                                                   |
| Shell step that writes the deploy revision marker           | `revision_file`                  | `quality migrate --write` for recognized steps. Convert the others by hand. |
| `enabled: false`, `required: false` or `check: false`       | The same key with a `reason`     | Write the reason by hand.                                                   |
| `profile: minimal`                                          | `profile_reason` beside it       | Write the reason by hand.                                                   |
| `quality deploy migrate`                                    | `quality migrate`                | Removed in Quality 6. Update scripts, hooks, tasks and workflows.           |
| `cargo install quality-cli`                                 | `cargo install quality --locked` | The alias is deprecated and still installs Quality. Update install scripts. |
| `baseFromRunName` in incremental CI                         | `baseFromPlanStep`               | Preferred in 6. `baseFromRunName` keeps working and is deprecated.          |

### What the audit checks

| Area             | Check                                                                                                                           |
| ---------------- | ------------------------------------------------------------------------------------------------------------------------------- |
| `pin`            | `.quality-version` parses and names Quality 6. An older pin stays an `action` until you update it.                              |
| `config`         | `quality.yml` loads after the planned conversions. A refused `--write` is reported here.                                        |
| `custom`         | A `custom` section, even an empty one, must move to `tasks`.                                                                    |
| `extends`        | A removed Way alias must become `"@santi020k/way@1"`.                                                                           |
| `defaults`       | Exceptions that lack a reason, and the automatic checks the recommended profile adds. The audit lists commands and runs none.   |
| `deploy`         | Each shell step that writes the revision marker becomes `revision_file`, or needs a manual edit.                                |
| `knip`           | The default Knip adapter needs Knip 5.64.0 or later.                                                                            |
| `incremental-ci` | The bundled planner accepts `.github/incremental-ci.json`, and no workflow runs a copied planner or sets `INCREMENTAL_CI_FULL`. |
| `hooks`          | No managed Git hook launcher was written by an older Quality.                                                                   |
| `workflows`      | Check for older Quality tags, removed inputs and invalid version strings. Review SHA pins with older release comments.          |
| `workflow-names` | Advisory. Action steps without a `name` can show a full commit ID in the run log.                                               |
| `package`        | `@santi020k/quality` in `package.json` is not older than Quality 6, and no npm script runs a copied planner.                    |
| `cli`            | Literal Quality commands use no removed flag and no `quality deploy migrate`.                                                   |

The `cli` check reads root npm scripts, workflow `run` steps and direct Quality
commands in tasks and hooks. Review shell scripts and commands assembled from
variables by hand. Only `quality.yml` is eligible for automatic edits.

### Write the missing reasons

Quality 6 requires a nonempty `reason` for each task or built-in tool with
`enabled: false` or `required: false`, and for each built-in tool with
`check: false`. Tasks have no `check` key. The `off` and `reported` shorthands
cannot carry a reason, so replace them with a mapping unless a preset supplies
the reason through `extends`.

```yaml
version: 1
tools:
  eslint: { enabled: false, reason: "Pawl lints this repository." }
```

`--write` never fills in a reason. A `custom` adapter keeps its `reason` when it
moves to `tasks`. If a disabled or optional adapter has none, `--write` refuses
the whole conversion until you add the reason under `custom`.

### Preview the recommended checks

Quality 6 uses the recommended profile when a repository has no `quality.yml`
or leaves `profile` unset or null without inheriting one. The `defaults` finding lists each
automatic check with its command. For example, a `test` script in `package.json`
adds `auto-test`. Keep them, turn one off with a reason, or opt out of all of
them with `profile: minimal` and a nonempty `profile_reason`.

```yaml
version: 1
profile: minimal
profile_reason: "CI runs the full checks for this repository."
```

### Update the pin and finish

An old pin keeps the audit at exit code 1 even after a successful conversion.
Update `.quality-version` to `6.0.0` together with the `@santi020k/quality`
dependency, lockfile, install commands and workflow pins. If you call
`reusable-deploy.yml`, [pass the validated SHA from required CI](quality-6.md#run-source-checks-once).
Reinstall managed hooks in each clone, then verify the upgrade.

```bash
quality hooks install
quality hooks status
quality migrate
quality deploy audit
quality doctor
quality check
```

### What changes in Quality 6

- Normal commands reject the `custom` section and the aliases `santi020k`,
  `santi020k@1` and `npm:@santi020k/way`. `"@santi020k/way"` and
  `"@santi020k/way@1"` keep working.
- `quality deploy migrate` is removed. It now fails with guidance and changes
  nothing. Use `quality migrate`. Run `quality deploy audit` to find source
  checks repeated in deployment jobs. See the [deployment guide](quality-6.md).
- Hook launchers from older releases that rely on `GIT_EXEC_PATH` need a
  reinstall. See
  [Upgrading Git hooks](hook-upgrade.md#reinstall-launchers-before-quality-6).
- Local CI history writes new private run files with schema version 2 and reads
  versions 1 and 2. `quality ci history` and `quality ci compare` output stays
  the same.
- `quality impact run` reuses clean passes with unchanged inputs by default.
  Use `--no-cache` to run fresh checks. Runs with `--results` still require
  `--cache` for reuse.
- The root Action requires Quality CLI 5.0.0 or later.
- For incremental CI, follow
  [Readable run names](incremental-ci.md#readable-run-names) to move from
  `baseFromRunName` to `baseFromPlanStep` and add the matching `Record PR base`
  step.

## Upgrading from Quality 4 to 5

The following sections describe the Quality 5 audit. Use a Quality 5 binary for
this step before continuing to Quality 6.

The `severity` review never blocks an upgrade. Quality 5 shows and
fails on warnings by default, even when the analyzer exits with 0. After the
upgrade, run `quality check`. Use `--fail-level error` to allow warnings or
`--strict` to include informational diagnostics.

### What it checks

| Area             | Check                                                                                                                                                                   |
| ---------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `pin`            | `.quality-version` parses as a release version. Leading zeros and a `v` prefix are refused, with the corrected pin when one exists. A Quality 4 pin requires an update. |
| `config`         | `quality.yml` passes Quality 5 validation after the conversions of `--write`. In Quality 5, the deploy conversion comes from `quality deploy migrate --write`.          |
| `deploy`         | Each target with `check.revision_url` declares `revision_file` or `external_revision: true`. Uses the same conversion as `quality deploy migrate`.                      |
| `knip`           | When the default Knip adapter is in use, the installed Knip, or the range in `package.json`, is 5.64.0 or later. Custom `check_args` skip this check.                   |
| `incremental-ci` | `.github/incremental-ci.json` passes the bundled planner's validation, and no workflow runs a copied planner script.                                                    |
| `hooks`          | No managed Git hook launcher configured in `quality.yml` was written by an older Quality. Reported only when one needs updating.                                        |
| `package`        | The root `package.json` has no direct Quality 4 dependency or npm script that runs a copied planner, gate or test script.                                               |
| `workflows`      | Quality Actions and reusable workflows use current tags and valid version inputs. The incremental CI plan accepts only `true` or `false` for `full`.                    |

The incremental CI check runs the planner that ships with Quality under Node.js
20 or later, from a temporary folder outside the checkout. The checkout supplies
data only. Without Node.js, this check reports `review`.

### Fix what it reports

| Finding                                    | Fix                                                                                                                       |
| ------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------- |
| Invalid pin                                | Write the corrected pin it shows, for example `printf '%s\n' 5.0.0-rc.1 > .quality-version`.                              |
| Quality 4 pin                              | Update the pin, the Action `version` input and install commands in one change.                                            |
| Shell step writes the revision marker      | Run `quality migrate --write` with Quality 6, or `quality deploy migrate --write` with Quality 5. Review the diff.        |
| `custom` adapter                           | Run `quality migrate --write` to move it to `tasks`, then review `git diff -- quality.yml`.                               |
| Target the deploy migration cannot convert | Set `revision_file` to the file served at `check.revision_url`, or `external_revision: true` when the platform serves it. |
| Knip older than 5.64.0                     | Upgrade Knip, for example `npm install --save-dev knip@^5.64.0`.                                                          |
| Job without inputs                         | Add `paths`, map the job to impact nodes with inputs through `node` or `nodes`, or set `fresh: true`.                     |
| Keys that differ only by case              | Rename them, for example `Test` and `test` to `unit` and `integration`. Update workflow references.                       |
| Reserved `plan` or `lane` key              | Rename the job, lane or matrix key.                                                                                       |
| Duplicate display name                     | Give each job and matrix lane a unique `name` that matches the workflow.                                                  |
| Workflow runs a copied planner script      | Use `quality ci incremental plan` and `gate`, or the pinned Actions.                                                      |
| Workflow sets `INCREMENTAL_CI_FULL`        | Use `quality ci incremental plan --full`, or the incremental CI Action's `full: true` input.                              |
| Outdated managed hook launcher             | Run `quality hooks install` with the Quality 5 binary, then `quality hooks status`.                                       |
| Workflow pins a Quality 4 tag or version   | Move the `uses` ref to the Quality 5 tag or its commit, and match `version` inputs to `.quality-version` or remove them.  |
| Commit commented with a Quality 4 release  | `review`: the audit cannot resolve commits offline. Confirm the commit, then pin the Quality 5 commit and comment.        |
| Version input Quality 5 refuses            | Write one exact release, such as `5.0.0`, or remove the input to read `.quality-version`.                                 |
| `quality-version` input                    | Rename it to `version`, or remove it and let `version-file` read `.quality-version`.                                      |
| `full` input other than `true` or `false`  | Set the incremental CI Action's `full` input to `true`, `false` or an expression that evaluates to one of them.           |

For npm projects, update `@santi020k/quality` in `dependencies` or
`devDependencies` to match the pin and regenerate the lockfile. The audit
recognizes simple versions and ranges such as `4`, `4.x`, `~4.7.0` and `^4.7.0`.
Check workspace catalogs, complex ranges and shell install commands by hand.
Replace `node scripts/incremental-ci.mjs plan` and `gate` in npm scripts with
`quality ci incremental plan` and `quality ci incremental gate`. Move tests to
`quality ci incremental test --fixtures <file>`.

The version check reads only `uses` entries for `santi020k/quality` itself. It
ignores other repositories, commented-out lines, branches such as `main`, and
expressions such as `${{ inputs.version }}`. A commit pin is reported only when
its trailing comment, such as `# v4.5.1`, names an older release. The `version`
and legacy `quality-version` inputs are checked on references that install Quality.
The fix names the release of the running binary, or `v5.0.0` when it is older.

Quality 5 Actions and reusable workflows that install the CLI share two inputs:
`version`, one exact release with an optional `v`, and `version-file`, which
usually defaults to `.quality-version`. In the reusable pnpm workflow, set
`version-file: .quality-version` explicitly. Leaving both inputs empty skips
installation. Replace `quality-range` in reusable PR title calls with an exact
`version` or a pin. Without either, the workflow uses its own release
from Quality 6. Quality 5 workflows use the latest Quality 5 release. The version inputs `latest`, `v5`, `5.0`
and `05.0.0` fail. When `version` is empty and the default file is absent, the
root Action installs its own release. Empty values and expressions are not
reported.

#### Update command flags

The audit checks literal CLI invocations in root npm scripts, GitHub workflow
steps and direct Quality commands in tasks and hooks. Replace `--report` with `--sarif` for `check`, `format` and `fix`, or
`--json` for `ci local`. Use `quality doctor --format json` for setup reports.
Review shell scripts and commands assembled from variables separately.
The audit leaves these files untouched.

#### Convert `custom` adapters

Quality 5 supports the deprecated `custom` section throughout the 5.x series.
Quality 6 removes it. `quality migrate --write` rewrites each `custom` entry as a task with the same ID.
`check_args` becomes `args`, and `name`, `command`, `working_directory`,
`enabled`, `required`, `reason`, `extensions`, `config_files`, `file_mode`, `parser`,
`format_args`, `fix_args`, `timeout_seconds` and `max_output_bytes` keep their
names. The conversion makes the old default explicit with `file_mode: append`.
Tasks without `file_mode` use project task selection. Review any entry the report marks
`review` and move it by hand.

```yaml
# Quality 4
custom:
  acme-lint:
    command: ./tools/acme-lint
    extensions: [swift, kt]
    check_args: [scan]
    fix_args: [fix]

# Quality 5
tasks:
  acme-lint:
    command: ./tools/acme-lint
    args: [scan]
    extensions: [swift, kt]
    file_mode: append
    fix_args: [fix]
```

Reinstall outdated hook launchers with the Quality 5 binary after resolving
configuration issues. The Knip check also reads ranges from pnpm catalogs, and
the incremental CI check also validates `scripts/incremental-*.json` files that
declare a workflow and jobs. When the planner rejects `requiredSteps`,
`workspaceStep` or a job that sets both `name` and `lanes`, the fix line explains
how to replace them. For old lane and step
fields, follow the [upgrade guide](../apps/site/src/content/docs/upgrading-to-quality-5.md).

Update the pin before running other Quality 5 commands. After fixing the
configuration, [reinstall the hooks](hook-upgrade.md) and rerun the audit. Then run
`quality doctor` and `quality check`. Test incremental CI decisions with
`quality ci incremental test --fixtures <file>`.
