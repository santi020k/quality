# Audit a Quality upgrade

`quality migrate` lists what a repository needs before it moves to Quality 5.
From Quality 5.4, it also prepares a repository for Quality 6. See
[Prepare for Quality 6](#prepare-for-quality-6).

The default preview runs offline and leaves repository files untouched. Add
`--write` to apply the safe conversions. Quality 5 converts `custom`
adapters to `tasks`. Quality 5.4 also rewrites old Way aliases and recognized
deploy marker shell steps. The JSON report includes
`written`, an array of changed files and descriptions. A second run on the
converted configuration leaves the file untouched.

```bash
quality migrate
quality migrate --format json
quality migrate --write
git diff -- quality.yml
```

Like `quality deploy migrate` and `quality baseline migrate`, a migration
previews unless you pass `--write`. Commands that write by default, such as
`quality init` or `quality preset apply`, keep `--dry-run` for a preview.

The command runs even when `.quality-version` is invalid or names Quality 4,
so you can run it before you change the pin. It exits with 0 when nothing blocks
the upgrade, 1 while any action remains, and 2 when the audit itself fails.

Each finding has one status:

| Status   | Meaning                                                |
| -------- | ------------------------------------------------------ |
| `ready`  | Nothing to do in this area.                            |
| `review` | Nonblocking advice. Read the suggested next step.      |
| `action` | Change this before upgrading. The `fix` line says how. |

The `severity` review never blocks an upgrade. Quality 5 shows and
fails on warnings by default, even when the analyzer exits with 0. After the
upgrade, run `quality check`. Use `--fail-level error` to allow warnings or
`--strict` to include informational diagnostics.

## What it checks

| Area             | Check                                                                                                                                                                   |
| ---------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `pin`            | `.quality-version` parses as a release version. Leading zeros and a `v` prefix are refused, with the corrected pin when one exists. A Quality 4 pin requires an update. |
| `config`         | `quality.yml` passes Quality 5 validation after the conversions of `--write`. Before 5.4, the deploy conversion comes from `quality deploy migrate --write`.            |
| `deploy`         | Each target with `check.revision_url` declares `revision_file` or `external_revision: true`. Uses the same conversion as `quality deploy migrate`.                      |
| `knip`           | When the default Knip adapter is in use, the installed Knip, or the range in `package.json`, is 5.64.0 or later. Custom `check_args` skip this check.                   |
| `incremental-ci` | `.github/incremental-ci.json` passes the bundled planner's validation, and no workflow runs a copied planner script.                                                    |
| `hooks`          | No managed Git hook launcher configured in `quality.yml` was written by an older Quality. Reported only when one needs updating.                                        |
| `package`        | The root `package.json` has no direct Quality 4 dependency or npm script that runs a copied planner, gate or test script.                                               |
| `workflows`      | Quality Actions and reusable workflows use current tags and valid version inputs. The incremental CI plan accepts only `true` or `false` for `full`.                    |
| `workflow-names` | Action steps have display names. Missing names are suggestions for review.                                                                                              |

The incremental CI check runs the planner that ships with Quality under Node.js
20 or later, from a temporary folder outside the checkout. The checkout supplies
data only. Without Node.js, this check reports `review`.

## Fix what it reports

| Finding                                    | Fix                                                                                                                       |
| ------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------- |
| Invalid pin                                | Write the corrected pin it shows, for example `printf '%s\n' 5.0.0-rc.1 > .quality-version`.                              |
| Quality 4 pin                              | Update the pin, the Action `version` input and install commands in one change.                                            |
| Shell step writes the revision marker      | Run `quality migrate --write` with 5.4 or later, or `quality deploy migrate --write` with 5.0 to 5.3. Review the diff.    |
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

The audit suggests display names for unnamed action steps in any workflow.
For example, give `actions/checkout` the name `Check out the repository` and keep
its full commit pin. This suggestion is advisory. It leaves workflow files untouched.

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
from 5.4 onward. Earlier 5.x workflows use the latest Quality 5 release. The version inputs `latest`, `v5`, `5.0`
and `05.0.0` fail. When `version` is empty and the default file is absent, the
root Action installs its own release. Empty values and expressions are not
reported.

### Update command flags

The audit checks literal CLI invocations in root npm scripts, GitHub workflow
steps and direct Quality commands in tasks and hooks. Replace `--report` with `--sarif` for `check`, `format` and `fix`, or
`--json` for `ci local`. Use `quality doctor --format json` for setup reports.
Review shell scripts and commands assembled from variables separately.
The audit leaves these files untouched.

### Convert `custom` adapters

Quality 5 supports the deprecated `custom` section throughout the 5.x series.
Quality 6 will remove it. `quality migrate --write` rewrites each `custom` entry as a task with the same ID.
`check_args` becomes `args`, and `name`, `command`, `working_directory`,
`enabled`, `required`, `extensions`, `config_files`, `file_mode`, `parser`,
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

## Prepare for Quality 6

Quality 5.4 warns when a configuration uses `custom` or an older Way alias.
Run the audit before updating your pin.

```bash
quality migrate
quality migrate --write
git diff -- quality.yml
```

In 5.4, `custom` and the old Way aliases appear as `review` findings. The
Quality 6 audit marks them as `action`. In either mode, `--write` checks the
combined result and changes `quality.yml` in a single write. If one conversion
needs manual edits, the whole file stays unchanged. Follow the guidance in
the report, then run the command again. Update any scripts or workflow steps
that call `quality deploy migrate` separately. Preview the broader set of
changes before using `quality migrate --write` in automation.

| Quality 5                                                   | Quality 6                        | How to move                                                                 |
| ----------------------------------------------------------- | -------------------------------- | --------------------------------------------------------------------------- |
| `custom` adapters                                           | `tasks`                          | `quality migrate --write`                                                   |
| `extends: santi020k`, `santi020k@1` or `npm:@santi020k/way` | `extends: "@santi020k/way@1"`    | `quality migrate --write`                                                   |
| Shell step that writes the deploy revision marker           | `revision_file`                  | `quality migrate --write` for recognized steps. Convert the others by hand. |
| `quality deploy migrate`                                    | `quality migrate`                | Deprecated in 5.4 and removed in 6. Update scripts that call it.            |
| `cargo install quality-cli`                                 | `cargo install quality --locked` | The alias is deprecated and still installs Quality. Update install scripts. |
| `baseFromRunName` in incremental CI                         | `baseFromPlanStep`               | Preferred from 5.4. `baseFromRunName` keeps working and is deprecated in 6. |

### Preview the Quality 6 audit

Quality 5.4 can audit a repository against Quality 6 while the pin still names an
older release:

```bash
QUALITY_PREVIEW_V6=1 quality migrate --format json
```

The pin and `quality.yml` stay as they are. The preview also checks for
pre-6 pins in dependencies and workflows. An older pin can keep the audit
at exit code 1 even after the configuration has been converted. Update the
pin when the target release is available. Set the variable for individual
commands to try Quality 6 behavior. Quality 6 enables that behavior by default.

### What changes in Quality 6

Run `quality deploy audit` after converting your configuration. The
[deployment preview](quality-6.md) explains how to move repeated source checks
out of deployment jobs and reuse verified builds.

- Normal commands reject the `custom` section and the aliases `santi020k`,
  `santi020k@1` and `npm:@santi020k/way`. `quality migrate` still reads them, so
  you can convert a repository after the upgrade. `"@santi020k/way"` and
  `"@santi020k/way@1"` keep working.
- Hook launchers from older releases that rely on `GIT_EXEC_PATH` need a
  reinstall. Run `quality hooks install`, then `quality hooks status`. See
  [Upgrading Git hooks](hook-upgrade.md#reinstall-launchers-before-quality-6).
- Local CI history writes new private run files with schema version 2 and reads
  versions 1 and 2. `quality ci history` and `quality ci compare` output stays
  the same.
- `quality impact run` reuses clean passes with unchanged inputs by default.
  Use `--no-cache` to run fresh checks. Runs with `--results` still require
  `--cache` for reuse.
- The root Action requires Quality CLI 5.0.0 or later. Update `version` inputs
  and pins that name Quality 4.
- For incremental CI, follow
  [Readable run names](incremental-ci.md#readable-run-names) to move from
  `baseFromRunName` to `baseFromPlanStep`.
