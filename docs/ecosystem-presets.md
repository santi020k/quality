# Ecosystem presets

A task or hook step in `quality.yml` can name a shared preset with `uses`. The preset fills in
only the fields that the entry leaves out, so every field written beside `uses` wins. Presets
are opt-in. Existing entries keep their current behavior.

```yaml
tasks:
  pawl:
    uses: pawl
  astro-doctor:
    uses: astro-doctor
    working_directory: apps/site
    extensions: [astro]
  og-audit:
    uses: og-audit
hooks:
  pre-commit:
    - uses: pawl-changed
  commit-msg:
    - uses: commit-check
  pre-pull:
    - uses: whitespace-check
  pre-push:
    steps:
      - uses: stack-check
      - uses: frozen-lockfile
      - uses: actionlint
```

## Task presets

Each task preset is required (`required: true`) and runs through pnpm, as the santi020k
projects do. Write `command` and `args` beside `uses` for another package manager.

| `uses`         | `name`           | `command` and `args`                                                                               | `parser`             |
| -------------- | ---------------- | -------------------------------------------------------------------------------------------------- | -------------------- |
| `pawl`         | Pawl             | `pnpm --silent exec pawl check --ci --format json`                                                 | `pawl-json`          |
| `astro-doctor` | Astro Doctor     | `pnpm --silent exec astro-doctor --require-files --format github --no-telemetry --fail-on warning` | `github-annotations` |
| `og-audit`     | Open Graph audit | `pnpm --silent exec santi-og audit --json`                                                         | `santi-og-json`      |

## Hook step presets

| `uses`             | `name`                                  | `command` and `args`                                              |
| ------------------ | --------------------------------------- | ----------------------------------------------------------------- |
| `frozen-lockfile`  | Verify the frozen lockfile              | `pnpm install --frozen-lockfile --lockfile-only --ignore-scripts` |
| `stack-check`      | Check tool versions                     | `quality stack check`                                             |
| `actionlint`       | Check GitHub Actions workflows          | `quality check --only actionlint --require-checks`                |
| `pawl-changed`     | Check changed files with Pawl           | `pnpm --silent exec pawl check --changed --ci --format json`      |
| `commit-check`     | Validate commit message                 | `quality commit check`                                            |
| `whitespace-check` | Check local edits for whitespace errors | `git diff --check HEAD --`                                        |

`pawl-changed` sets `parser: pawl-json`. `commit-check` sets `pass_hook_args: true`
so Git supplies the message file. The other hook presets use the generic parser
and omit Git’s arguments.

## Overrides

A field written beside `uses` replaces the preset's value in full. For
example, `args` replaces all of the preset's arguments, and `required: false` makes a task
optional. Fields that a preset does not set, such as `working_directory`, `extensions`,
`config_files`, `inputs`, `env`, or `covers`, keep their usual defaults.

An unknown preset name stops the configuration from loading, and so does a task preset
named in a hook step or a hook step preset named in a task. The error lists the presets
that fit.

When Quality rewrites `quality.yml`, for example in `quality preset update` or
`quality tasks import`, an entry that named a preset keeps `uses` and only its overrides,
so it goes on following the preset.

## Adopting presets

`quality doctor` (pretty, agent and JSON formats) lists tasks and hook steps that already run
exactly what a preset runs. A task matches when its `command`, `args`, and `parser` are the
same as the preset. A hook step matches on `command` and `args`. Quality also checks for
`parser: pawl-json` before suggesting `pawl-changed` and `pass_hook_args: true`
before suggesting `commit-check`. Other differences, such as a custom
`name`, stay as overrides and do not prevent a match.

```sh
quality tasks presets                 # List matching entries without writing
quality tasks presets --format json   # The same, for scripts and cross-repository adoption
quality tasks presets --write         # Rewrite the matching entries in quality.yml
```

`--write` is conservative. It edits only the matching entries, in place, and keeps comments
and formatting elsewhere. It removes only fields equal to the preset's values and puts
`uses` first. It leaves an entry unchanged, and lists it as skipped, when a removed field has
a comment, the layout is not a plain block mapping, or the edited file would not load to the
same configuration.

The JSON report has `adopted` (entries that already name a preset), `suggestions` (entries
that could), and, with `--write`, `applied` and `skipped`. Each entry has `kind` (`task` or
`hook-step`), `location` (such as `tasks.pawl` or `hooks.pre-push.steps[2]`, counting steps
from 1), and `preset`. Suggestions also list `overrides`, the fields that stay beside `uses`.
Migration writes `name: null` for an unnamed entry to preserve its original label behavior.

`quality stack check` treats the commands that a preset fills in like written ones, so a
`uses: pawl` task counts as a required task that runs Pawl.
