# Audit a Quality 4 to 5 upgrade

`quality migrate --dry-run` lists what a repository needs before it moves to
Quality 5. It reads files only. It never writes to the repository or uses the
network.

```bash
quality migrate --dry-run
quality migrate --dry-run --format json
```

The command runs even when `.quality-version` is invalid or names Quality 4,
so you can run it before you change the pin. It exits with 0 when nothing blocks
the upgrade, 1 while any action remains, and 2 when the audit itself fails.

Each finding has one status:

| Status   | Meaning                                                |
| -------- | ------------------------------------------------------ |
| `ready`  | Nothing to do in this area.                            |
| `review` | The audit could not decide. Confirm by hand.           |
| `action` | Change this before upgrading. The `fix` line says how. |

## What it checks

| Area             | Check                                                                                                                                                                   |
| ---------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `pin`            | `.quality-version` parses as a release version. Leading zeros and a `v` prefix are refused, with the corrected pin when one exists. A Quality 4 pin requires an update. |
| `config`         | `quality.yml` passes Quality 5 validation, after the deploy conversion that `quality deploy migrate --write` would make.                                                |
| `deploy`         | Each target with `check.revision_url` declares `revision_file` or `external_revision: true`. Uses the same conversion as `quality deploy migrate`.                      |
| `knip`           | When the default Knip adapter is in use, the installed Knip, or the range in `package.json`, is 5.64.0 or later. Custom `check_args` skip this check.                   |
| `incremental-ci` | `.github/incremental-ci.json` passes the bundled planner's validation, and no workflow runs a copied planner script.                                                    |
| `hooks`          | No managed Git hook launcher configured in `quality.yml` was written by an older Quality. Reported only when one needs updating.                                        |
| `workflows`      | No `santi020k/quality` Action or reusable workflow is pinned to a Quality 4 tag, and no `version` or `quality-version` input names Quality 4.                           |

The incremental CI check runs the planner that ships with Quality under Node.js
20 or later, from a temporary folder outside the checkout. The checkout supplies
data only. Without Node.js, this check reports `review`.

## Fix what it reports

| Finding                                    | Fix                                                                                                                       |
| ------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------- |
| Invalid pin                                | Write the corrected pin it shows, for example `printf '%s\n' 5.0.0-rc.1 > .quality-version`.                              |
| Quality 4 pin                              | Update the pin, the Action `version` input and install commands in one change.                                            |
| Shell step writes the revision marker      | Run `quality deploy migrate --write`, then review `git diff -- quality.yml`.                                              |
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

The workflow check reads only `uses` entries for `santi020k/quality` itself. It
ignores other repositories, commented-out lines, branches such as `main`, and
expressions such as `${{ inputs.version }}`. A commit pin is reported only when
its trailing comment, such as `# v4.5.1`, names an older release. The `version`
input is checked on the root Action and `actions/setup-quality`, and
`quality-version` on every `santi020k/quality` reference. The fix names the
release of the running binary, or `v5.0.0` when it is older.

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
