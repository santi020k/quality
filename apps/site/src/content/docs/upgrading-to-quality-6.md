---

title: Upgrade to Quality 6
description: Upgrade from Quality 5 to 6. Preview the migration, convert legacy configuration, audit deployments, update CI and hooks, and roll back if needed.
---

Install the Quality 6 binary and run it from the repository root while
`.quality-version` still names a 5.x release. The audit previews the upgrade and
changes no files.

```bash
quality migrate
quality migrate --format json
```

Quality 6 rejects the `custom` section and the old Way aliases, so both appear
as `action` findings. The audit exits with code `1` while actions remain and `2`
if it cannot run. Check each `review` item by hand.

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

The command checks the combined result and writes `quality.yml` once. If any
conversion needs a manual edit, the whole file stays unchanged. Make that edit
and run the command again. A second run on a converted file changes nothing.
An older pin still causes exit code 1 even after a successful conversion.
`--write` never touches the pin, workflows, scripts or `package.json`.

The marker conversion recognizes standalone `printf` or `echo` commands that
write the revision JSON. Convert custom scripts, computed paths and commands
joined with `&&` by hand. Set `revision_file` to the file served at
`check.revision_url`, or `external_revision: true` when the platform serves it.
See [Migrate revision checks](/deployments/#migrate-revision-checks-to-quality-5).

## Replace `quality deploy migrate`

Quality 6 removes `quality deploy migrate`. Replace it with `quality migrate`
in scripts, hook steps and workflows. Then audit the converted deployment
configuration.

```bash
quality deploy audit
```

The audit reads the checkout without running project scripts. It flags source
checks repeated in deploy steps, deploy scripts and publishing jobs. Move those
checks into required CI before you remove the duplicates.

## Update the pin, CI and hooks

Update `.quality-version` to `6.0.0`, the `@santi020k/quality` dependency,
install commands, the Action pin and its `version` inputs in one change. The
root Action requires Quality CLI 5.0.0 or later. Replace
`cargo install quality-cli` with `cargo install quality --locked`. See
[Install the pinned Quality](/github-actions/#install-the-pinned-quality).

Reinstall managed hooks in each clone. Launchers from older releases that rely on
`GIT_EXEC_PATH` need this step.

```bash
quality hooks install
quality hooks status
```

If incremental CI uses `baseFromRunName`, switch to `baseFromPlanStep`.
The older option still works in Quality 6 but is deprecated.

## Local history and caches

Local CI history now writes run files with schema version 2 and still reads
versions 1 and 2. `quality ci history` and `quality ci compare` output stays the
same. See [Reports and privacy](/local-ci/#reports-and-privacy).

`quality impact run` now reuses clean passes with unchanged inputs by default.
Use `--no-cache` for a fresh run. Runs with `--results` still need `--cache` for
reuse. Mark live checks and tasks that must produce files with `always: true`.
See [`quality cache`](/commands/#quality-cache) to inspect or clear stored results.

## Verify

Repeat the audit until it exits with code `0`, then run the full gate.

```bash
quality migrate
quality deploy audit
quality doctor
quality check
```

## Roll back

Restore `.quality-version`, `quality.yml`, the Action pin, workflows and scripts
from Git, then reinstall the previous Quality 5 release. Restore the matching
dependency and lockfile if you install through npm. Run `quality hooks install`
in each clone that uses managed hooks, then rerun the full gate.
