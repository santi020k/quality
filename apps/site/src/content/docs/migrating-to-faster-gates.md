---

title: Migrate to parallel, cached gates
description: Move a repository pinned to Quality 2.0 or 2.1 to ordered tasks, the result cache, and cached CI.
---

This guide moves a repository that runs its gate as one `repository-check` task
to a gate that runs in parallel and reuses unchanged work. Each step is safe to
stop after; nothing changes meaning until you choose to relax the order.

## 1. Upgrade the pin first

Quality 2.0 and 2.1 reject configuration keys they do not know, so they fail on
`depends_on`, `inputs`, `cache`, and the `quality tasks`, `quality cache`, and
`quality impact run` commands. **Upgrade every place that runs Quality before
you commit a configuration that uses them**, in one change:

- `.quality-version` in the repository root. Quality refuses to run when the
  file names a different version than the binary, and the managed Git hooks
  call the `quality` on `PATH`. Once the pin changes, every contributor's
  `commit-msg` and `pre-push` hooks fail with install instructions until they
  install that version. Share the [Windows steps](/getting-started/#windows-x86-64)
  and the macOS and Linux installer command with your team.

  ```bash
  curl --proto '=https' --tlsv1.2 -fsSL \
    https://raw.githubusercontent.com/santi020k/quality/v5.2.0/install.sh \
    | sh -s -- santi020k/quality v5.2.0
  ```

- The Action reference and its `version` input (`santi020k/quality@v5.2.0`).
  Without `version`, the Action reads `.quality-version`.
- If the reusable pnpm workflow installs Quality, update its commit SHA and set
  `version-file: .quality-version`, or set `version` to the same exact CLI release.
- If you use `setup-pnpm` directly, update its commit SHA and upgrade the
  separate step that installs Quality, such as `actions/setup-quality`.
- Any install command in CI, container images, or onboarding scripts.

Run `quality doctor && quality check` on the new version before changing the
configuration. The result must match the old version's.

## 2. Preview the split

```bash
quality tasks import --dry-run
```

The plan lists one task per step of the gate script and the task each one
waits for. By default every step depends on the previous one, which is exactly
what `a && b` does. If the command refuses the script, its error explains what
blocks the split. Keep the gate as one task if direct commands depend on its
package-script environment, such as `npm_lifecycle_event`.

## 3. Write it and confirm nothing changed

```bash
quality tasks import
git diff -- quality.yml
quality check --dry-run --explain
quality check
```

Review the diff before committing. For layouts such as inline YAML, the importer
may rewrite the file and preserve only leading comments. The run should execute the
same commands in the same order as before, now with a time per step. Commit
this on its own so the behavior-neutral change is easy to review.

## 4. Relax the order deliberately

```bash
quality tasks import --dry-run --independent-known --force
```

This frees only read-only lint, type, format, spell, and unused-code checks.
Read the plan: a type check that needs declaration files from an earlier build
must keep its `depends_on`. Use `--independent ID` for steps you know are
independent, or edit `depends_on` by hand. If the preview has the right order,
apply it and compare the wall time in the last line of the output.

```bash
quality tasks import --independent-known --force
git diff -- quality.yml
quality check
```

## 5. Declare inputs

Add `inputs` to each task whose result depends only on files you can name:

```yaml
tasks:
  lint:
    command: pnpm
    args: [run, lint]
    inputs: [src/, eslint.config.js]
```

Run `quality check` twice; the second run reports the task as `cached`. Leave
`inputs` off tasks that read the network, the clock, or anything outside the
repository: a task without `inputs` is never cached. Lockfiles, `package.json`,
and runtime pin files are part of every key automatically. With
`quality check --changed`, Quality also considers configuration changes
and task dependencies. Tasks outside the [selected set](/configuration/#order-inputs-and-the-result-cache)
appear as `unchanged`, even when `cache: false` disables reuse.

Leave ESLint's own file cache off (`tools.eslint.cache`) when the configuration
uses type-aware rules.

## 6. Enable the caches in CI

With the reusable workflow:

```yaml
jobs:
  ci:
    uses: santi020k/quality/.github/workflows/reusable-pnpm-ci.yml@<reviewed-release-commit-sha>
    with:
      fetch-depth: 0
      version-file: .quality-version
      command: quality check --require-checks
      pull-request-command: quality check --changed "$QUALITY_BASE_REF" --require-checks
      quality-cache: true
      task-cache-path: .turbo/cache
      task-cache-save: default-branch
```

With the composite action, set `quality-cache: "true"` on
`santi020k/quality/actions/setup-pnpm` and add a final
`run: quality cache prune` step guarded by `if: always()`. With the Quality
Action, restore `.quality/cache` with `actions/cache` and set
`cache-directory: .quality/cache` and `prune-cache: true`. The
[GitHub Actions guide](/github-actions/) explains each input and the
recommended keys.

## Roll back

If you want to clear the cache, run `quality cache clear` while Quality 3
is still installed. It preserves unknown files and legacy unmarked adapter
caches. Review the cache directory's `.gitignore` if Quality created it.
Then [restore the previous configuration and pins](/upgrading-to-quality-3/#roll-back).
