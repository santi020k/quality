---

title: Upgrade to Quality 6
description: Upgrade from Quality 5 to 6. Preview the migration, convert legacy configuration, audit deployments, update CI and hooks, and roll back if needed.
---

Install the Quality 6 binary and run it from the repository root while
`.quality-version` still names a 5.x release. `quality migrate` and
`quality deploy audit` work before the pin moves. Wait until you update the pin
to install hooks or run checks with Quality 6. The audit is a preview and changes no files.

```bash
quality migrate
quality migrate --format json
```

Quality 6 rejects the `custom` section, the old Way aliases and exceptions
without a reason, so each appears as an `action` finding. The audit exits with
code `1` while actions remain and `2` if it cannot run. Check each `review` item
by hand. See [Audit a Quality upgrade](https://github.com/santi020k/quality/blob/main/docs/migrate.md)
for every area the audit reports.

Quality 6 turns on recommended checks by default. Automatic checks run the
repository's own scripts and build tools. Review the commands the audit lists
before you upgrade, and only upgrade repositories you trust.

## Convert the configuration

Apply the safe conversions and review the diff.

```bash
quality migrate --write
git diff -- quality.yml
```

`--write` converts `custom` adapters to `tasks`, the aliases `santi020k`,
`santi020k@1` and `npm:@santi020k/way` to `"@santi020k/way@1"`, and recognized
deploy marker shell steps to `revision_file`.

```yaml
# Quality 5
version: 1
extends: santi020k@1
custom:
  acme-lint:
    command: ./tools/acme-lint
    extensions: [swift, kt]
    check_args: [scan]
```

```yaml
# Quality 6
version: 1
extends: "@santi020k/way@1"
tasks:
  acme-lint:
    file_mode: append
    command: ./tools/acme-lint
    extensions: [swift, kt]
    args: [scan]
```

The command checks that the combined result loads in Quality 6 with the same
configuration and writes `quality.yml` once. If any conversion needs a manual
edit, the whole file stays unchanged and the report shows `No changes written`.
Make that edit and run the command again. A second run on a converted file
changes nothing. An older pin still causes exit code 1 even after a successful
conversion. `--write` never touches the pin, workflows, scripts, hooks or
`package.json`.

The marker conversion recognizes standalone `printf` or `echo` commands that
write the revision JSON. Convert custom scripts, computed paths and commands
joined with `&&` by hand. Set `revision_file` to the file served at
`check.revision_url`, or `external_revision: true` when the platform serves it.
See [Migrate revision checks](/deployments/#migrate-revision-checks-to-quality-5).

## Review the new defaults

An omitted or null `profile` uses the inherited profile or defaults to
`recommended`. A repository without `quality.yml` also uses `recommended`. The audit lists the
[automatic checks](/configuration/#profiles-and-automatic-checks) this adds,
with each command, and runs none of them. Keep them, turn one off with a reason,
or add `profile: minimal` with a `profile_reason` to keep the Quality 5 behavior.

```yaml
version: 1
tasks:
  auto-build:
    enabled: false
    reason: The deploy job builds the site.
```

Every task or tool set to `enabled: false` or `required: false`, and every
built-in tool set to `check: false`, needs a `reason` that is not blank. Tasks
have no `check` key. `profile: minimal` needs a `profile_reason`. Use `off` and
`reported` only when a preset supplies the reason through `extends`.
The audit names each exception that lacks one. `--write` never writes a reason,
because only you know why a check is off. A `custom` adapter keeps its `reason`
when it becomes a task. If a disabled or optional adapter has none, `--write`
changes nothing until you add one.

```yaml
profile: minimal
profile_reason: CI runs the repository checks.
tools:
  biome:
    check: false
    reason: The format script checks it.
```

The default hooks are `pre-commit` and `pre-push`.
If you already list hooks without a `profile`, Quality keeps that event list. See
[default hooks](/configuration/#default-hooks).

## Replace removed commands and flags

Quality 6 removes `quality deploy migrate`. It now fails with guidance and
changes nothing. Replace it with `quality migrate` in npm scripts, tasks, hook
steps and workflows. The audit reports each literal call as a `cli` action,
together with any removed `--report` flag. Use `--sarif` for `check`, `format`
and `fix`, `--json` for `ci local`, and `quality doctor --format json` for setup
reports. Review shell scripts and computed commands by hand.

Then audit the deployment configuration.

```bash
quality deploy audit
```

The audit reads the checkout without running project scripts. It flags source
checks repeated in deploy steps, deploy scripts and publishing jobs. Move those
checks into required CI before you remove the duplicates.

## Update the pin, CI and hooks

Update `.quality-version` to `6.0.0`, the `@santi020k/quality` dependency and
lockfile, install commands, the Action pin and its `version` inputs in one
change. Move each `santi020k/quality` reference to the `v6.0.0` tag, or its full
commit with a `# v6.0.0` comment. A `version` input takes one exact release, or
remove it to read `.quality-version`. The root Action requires Quality CLI 5.0.0
or later. Replace `cargo install quality-cli` with
`cargo install quality --locked`. See
[Install the pinned Quality](/github-actions/#install-the-pinned-quality).

If you call [the shared deployment workflow](/deployments/#share-planning-and-verify-a-static-site),
pass the commit that required CI validated. For a job named `ci` that calls
`reusable-pnpm-ci.yml`, add `needs: ci` to the deploy job and include
`validated-sha: ${{ needs.ci.outputs.validated-sha }}` under `with`.
The build stops if this value differs from the workflow commit.

The audit also checks that the default Knip adapter has Knip 5.64.0 or later. It
suggests a `name` for unnamed Action steps, which never blocks the upgrade.

Reinstall managed hooks in each clone after the pin moves. Launchers from older
releases that rely on `GIT_EXEC_PATH` need this step.

```bash
quality hooks install
quality hooks status
```

If incremental CI uses `baseFromRunName`, switch to `baseFromPlanStep` and add
the matching `Record PR base` workflow step. The older option still works in
Quality 6 but is deprecated. See
[Readable run names](https://github.com/santi020k/quality/blob/main/docs/incremental-ci.md#readable-run-names).

## Local history and caches

Local CI history now writes run files with schema version 2 and still reads
versions 1 and 2. `quality ci history` and `quality ci compare` output stays the
same. See [Reports and privacy](/local-ci/#reports-and-privacy).

`quality impact run` now reuses clean passes with unchanged inputs by default.
Use `--no-cache` for a fresh run. Runs with `--results` still need `--cache` for
reuse. Mark live checks with `always: true`. Declare required files in a node's
`outputs` so each selected run builds them and verifies they exist.
See [`quality cache`](/commands/#quality-cache) to inspect or clear stored results.

## Verify

Repeat the audit until it exits with code `0`, then run the full gate.

```bash
quality migrate
quality deploy audit
quality doctor
quality check
```

Confirm that `quality check` passes and its report shows
`Coverage: complete`. A partial report names the next command to run.

## Roll back

Restore `.quality-version`, `quality.yml`, the Action pin, workflows and scripts
from Git, then reinstall the previous Quality 5 release. Restore the matching
dependency and lockfile if you install through npm. Run `quality hooks install`
in each clone that uses managed hooks, then rerun the full gate.
