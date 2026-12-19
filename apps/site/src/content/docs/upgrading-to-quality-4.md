---

title: Upgrade to Quality 4
description: Move a repository from Quality 3 to 4, adopt releases and Tilde when you want them, and roll back.
---

Most repositories upgrade by changing the version pin. Quality 4 keeps the
`quality.yml` format, commands, adapter IDs, exit codes, report schemas, and
GitHub Action inputs from 3.x. It adds five things you can adopt when you are
ready: [releases](/releases/), [deployments](/deployments/),
[commit message checks](/overview/#commit-messages), the
[Tilde spell checker](/adapters/#tilde), and the [stack check](/stack/).

One thing changes: [JavaScript presets now use Pawl](#move-javascript-presets-to-pawl).
It matters only if the repository has a `.quality-preset.json` that covers
JavaScript.

## Change the version

Upgrade every place that runs Quality in one change. Use 4.0.1 or later: in
4.0.0, a hook step in a linked worktree could change the repository of the hook.

- `.quality-version` in the repository root. Quality refuses to run when this
  file names a newer version or another major version, so tell contributors to
  upgrade too. From Quality 4.2, a newer CLI runs with a warning while the pin
  names an older release of its major version, and hooks run under any newer
  CLI, so you can merge and commit before the pin moves. On macOS or Linux, run:

  ```bash
  curl --proto '=https' --tlsv1.2 -fsSL \
    https://raw.githubusercontent.com/santi020k/quality/v4.0.1/install.sh \
    | sh -s -- santi020k/quality v4.0.1
  ```

  On Windows, follow the [installation steps](/getting-started/#windows-x86-64).
  In a JavaScript project, Quality 4 can also be a development dependency, so
  `pnpm install` gives everyone the same version:
  `pnpm add -D --save-exact @santi020k/quality@4.0.1`.

  pnpm 11 and later refuse a package published less than a day ago
  (`minimumReleaseAge`). To take a Quality release on its first day, list it, and
  the platform package that pnpm names in the error, under
  `minimumReleaseAgeExclude` in `pnpm-workspace.yaml`, then remove the entries once
  the release is a day old:

  ```yaml
  minimumReleaseAgeExclude:
    # Reviewed stable release; remove after a day.
    - "@santi020k/quality@4.2.0"
  ```

- Jobs that only need `quality` on the PATH can use
  `santi020k/quality/actions/setup-quality`, which reads `.quality-version`. See
  [Install the pinned Quality](/github-actions/#install-the-pinned-quality).

- The Action: `uses: santi020k/quality@v4.0.1` with `version: v4.0.1`.
- The reusable pnpm workflow: its commit SHA and `quality-version: v4.0.1`.
- Install commands in CI images, containers, and onboarding scripts.

Then run the full gate:

```bash
quality doctor
quality check
```

Regenerate stored `quality impact` plans, because a plan must be verified by the
version that made it.

If you still run 2.x, follow [Upgrade to Quality 3](/upgrading-to-quality-3/)
first. Its changes to workflow generation, Pawl, and agent output still apply.

## Move JavaScript presets to Pawl

Presets generated an ESLint configuration from `@santi020k/eslint-config-basic`
and a Prettier configuration. Both are replaced by [Pawl](https://pawl.santi020k.com),
and that package is no longer used. Nothing changes until you update the preset:

```bash
quality preset update --dry-run
quality preset update --install
```

The update removes the generated `eslint.config.mjs` and `prettier.config.mjs`, adds
`pawl.config.json` and a `pawl` task, and installs Pawl and Biome. It stops first if
you edited a generated file. To keep those edits, run `npx @santi020k/pawl migrate`
first, which carries ESLint rules and formatting over, review the result, and then
add `--force` to the update.

The update does not edit your package scripts. It lists the ones that still run
`eslint` or `prettier`, which would fail without the removed configuration. Change
them to `pawl check`.

Pawl formats with its own standard style, so expect one large formatting change. Run
`pawl fix` and commit it separately. Then uninstall `eslint`, `prettier`, and the
`@santi020k/eslint-config-*` packages if nothing else uses them.

## Release with Quality

Quality can now version, tag, and publish packages. If the repository uses
Changesets, your pending change files keep working:

```bash
quality release init
quality release status
```

Follow [Move from Changesets](/releases/#move-from-changesets) for the complete
change. Commit the `release` section only after every machine runs Quality 4,
because Quality 3 rejects it as an unknown key.

## Deploy only what changed

`quality deploy` can replace scripts that map changed files to apps, and the `paths`
filters of deployment workflows. Start with a preview, which changes nothing:

```bash
quality deploy plan --base main~5
```

Without a `deploy` section, it prints one to start from when workspace packages
have a `deploy` script; otherwise, write the targets by hand. Follow
[Deployments](/deployments/) for the rest. The section has the same limit as `release`:
every machine must run Quality 4 first.

## Check commit messages without Node.js

`quality commit check` enforces Conventional Commits from the Quality binary. If
the repository installs Commitlint or Commitprompt only for its `commit-msg`
hook, replace that hook step:

```yaml
hooks:
  commit-msg:
    steps:
      - name: Validate commit message
        command: quality
        args: [commit, check]
        pass_hook_args: true
```

Rules in `.commitlintrc.json` or another [data file](/configuration/#commit-messages)
keep working. Convert a `commitlint.config.js` file that only sets rules to
`.commitlintrc.json`, then run `quality commit check --since HEAD~20` to try the
rules on recent commits. Keep
[Commitprompt](https://commitprompt.santi020k.com) if you use its prompt, its
editor and AI setup, or Commitlint plugins.

Make this change only after every contributor runs Quality 4, because Quality 3
does not have the command.

## Check spelling with Tilde

[Tilde](https://github.com/santi020k/tilde) is a spell checker for code and
documentation. Quality detects `tilde.toml` and reports its findings like any
other adapter. It checks the 9,310 files of the Lumen repository in 0.34 seconds,
where CSpell takes 15.2 seconds; see [Tilde](/adapters/#tilde) for how that was
measured. To move from CSpell:

```bash
tilde import cspell.config.yaml
tilde check
```

Then remove the CSpell configuration and dependency, and replace `cspell` with
`tilde` in `quality.yml`. Tilde has binaries for macOS, Linux, and Windows, and
an npm package, `@santi020k/tilde`. CSpell, Codespell, and Typos remain
supported. Presets now choose Tilde, but a repository keeps the spell checker it
already runs, so `quality preset update` changes nothing until the repository has
a `tilde.toml`. Then it removes the spelling configuration that a preset generated
and turns its adapter off. See the [spelling policy](/presets/#spelling-policy).

## Check the santi020k tools

See which santi020k tools in the repository are out of date or not set up:

```bash
quality stack check
```

It changes no files and is not part of `quality check`. See
[the santi020k stack](/stack/) for the recommended versions and what each result means.

## Roll back

Restore the previous `quality.yml`, `.quality-version`, Action pin, and workflow
files from Git, then reinstall Quality 3. Quality 3 rejects the `release`,
`deploy`, and `commit` sections and the `tilde` adapter, and a `commit-msg` hook that runs
`quality commit check` fails. Tags, GitHub Releases, and npm packages that
Quality 4 created stay valid, and Changesets can read the remaining change files.
