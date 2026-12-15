---

title: Upgrade to Quality 3
description: Move a repository from Quality 2.x to 3.0, with what changed, what to edit, and how to roll back.
---

Most repositories upgrade by changing the version pin. Quality 3 keeps the
`quality.yml` format, the report `schema_version`, built-in adapter IDs, exit
codes, and the GitHub Action inputs from 2.x. Three things can need an edit:
scripts that generate workflows, a Pawl task, and scripts that read the
terminal output inside a coding-agent session.

## Before you start

Upgrade every place that runs Quality in one change, and announce it to the
people who work in the repository:

- `.quality-version` in the repository root. Quality refuses to run when it
  names a different version than the binary, and the managed Git hooks call the
  `quality` on `PATH`. Once the pin changes, each contributor's hooks fail with
  install instructions until they install the new version. Follow the
  [Windows instructions](/getting-started/#windows-x86-64) or run this on macOS or Linux.

  ```bash
  curl --proto '=https' --tlsv1.2 -fsSL \
    https://raw.githubusercontent.com/santi020k/quality/v3.0.0/install.sh \
    | sh -s -- santi020k/quality v3.0.0
  ```

- The Action reference and its `version` input:
  `uses: santi020k/quality@v3.0.0` with `version: v3.0.0`.
- If the reusable pnpm workflow installs Quality, update its commit SHA and set
  `quality-version` to `v3.0.0`.
- If you use `setup-pnpm` directly, update its commit SHA and upgrade the
  separate step that installs Quality. Only the reusable workflow accepts
  `quality-version`.
- Install commands in CI images, containers, and onboarding scripts.

Then run the full gate on the new version and compare it with the last 2.x run:

```bash
quality doctor
quality check
```

## Generate workflows with `quality ci github`

Workflow generation moved under its own subcommand, next to `ci plan`,
`ci local`, and the run history. Move `--install`, `--shared-ref`, `--command`,
and `--force` after `github`:

```bash
# Quality 2.x
quality ci --install '<install command>' --force

# Quality 3
quality ci github --install '<install command>' --force
```

The old form now fails with `unexpected argument`. Workflow files that were
already generated keep working and need no change.

## Read Pawl's findings with `pawl-json`

Quality 3 reads Pawl 1's JSON report, so Pawl findings appear in Quality's own
report with their file and line, Pawl setup failures are reported as setup
failures, and a Pawl run over its warning budget fails with the count and the
limit. Upgrade Pawl to 1.x, then change the task:

```yaml
tasks:
  pawl:
    name: Pawl
    command: pnpm
    args: [--silent, exec, pawl, check, --ci, --format, json]
    parser: pawl-json
    required: true
```

Pawl keeps its own baseline, so `quality baseline create` no longer records
the findings a `pawl-json` task reports. A 2.x task with `parser: generic` still
runs, but Quality then only sees whether Pawl passed. Keep that form until every machine runs Quality 3, because
Quality 2.x does not know the `pawl-json` parser. The
[Pawl integration](/adapters/#pawl-integration) section covers baselines and
pull-request checks.

## Output in terminals and agent sessions

`check`, `format`, `fix`, and `doctor` show a live list of tools in a terminal,
then each tool's result and time, and each finding with its line of code. Pipes,
CI logs, and redirected output keep the plain report, so CI parsing is
unaffected.

Inside a coding-agent session (Claude Code, Cursor, Codex, Gemini CLI, and the
others listed in [AI coding agents](/ai-agents/)), Quality now prints
`--format agent` unless `--format` is passed. `check`, `format`, and `fix` also
keep a machine-readable `output` set in `quality.yml`; `quality doctor` does not
read that setting. A script that reads the pretty report while an agent runs it
should ask for a format:

```bash
quality check --format pretty
QUALITY_AGENT=0 quality check
```

For complete, versioned results, use `--format json` or `--report` with SARIF.
JSON reports keep `schema_version: 1` and add optional fields, such as the run's
wall time, a `cached: true` flag on each reused entry in `results`, and the
`skipped` and `unchanged` task lists. Readers that tolerate new fields need no
change.

## New commands

- `quality pull` runs the configured `pre-pull` hook, then pulls. Without a
  `hooks.pre-pull` entry it stops and suggests `git pull`.
- `quality tasks import`, `quality cache`, and `quality impact run` are new.
  Commit configuration that uses `depends_on`, `inputs`, or `cache` only after
  every machine runs Quality 3, because Quality 2.x rejects those keys. The
  [faster gates guide](/migrating-to-faster-gates/) walks through that change.
- `quality impact` plans must be verified by the version that made them.
  Regenerate stored plans after upgrading.

## Roll back

Restore the last working 2.x `quality.yml` from Git together with
`.quality-version`, the Action tag and `version` input, and any reusable workflow
SHA and `quality-version` input. Restore scripts that used `quality ci --install`
and reinstall the matching CLI on developer machines and in CI.

Quality 2.x rejects `output: editor`, `hooks.pre-pull`, `expose_push_range`,
`parser: pawl-json`, and the new `depends_on`, `inputs`, and `cache` settings.
Restoring the entire configuration covers all of these. Run `quality doctor`
and `quality check`, then regenerate any stored impact plans with the restored CLI.

See the [3.0.0 release notes](https://github.com/santi020k/quality/releases/tag/v3.0.0)
for everything else in this release.
