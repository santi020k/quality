---

title: The santi020k stack
description: See which santi020k tools fit a project, which versions are recommended, and whether a repository follows them.
---

Each tool in the stack does one job, and Quality runs them together. Every Quality
release records one recommended version of each tool.

Check a repository against that list:

```bash
quality stack check
```

## Which tools to use

| Use in        | Tool                                                             | Version              | Job                                               |
| ------------- | ---------------------------------------------------------------- | -------------------- | ------------------------------------------------- |
| Every project | [Quality](https://quality.santi020k.com)                         | The one that you run | Runs every check, hook, and release the same way  |
| Every project | [Pawl](https://pawl.santi020k.com)                               | 1.2.0                | Lints and formats code, styles, and documentation |
| Every project | [Commitprompt](https://commitprompt.santi020k.com)               | 2.1.0                | Writes and validates commit messages              |
| Every project | [Tilde](https://github.com/santi020k/tilde#readme)               | 1.1.0                | Checks spelling in code and documentation         |
| Every project | [OG](https://og.santi020k.com)                                   | 2.0.1                | Generates and checks social images                |
| Every project | [Lumen UI](https://lumen.santi020k.com)                          | 7.2.0                | Components for the web                            |
| Astro         | [Astro Doctor](https://github.com/santi020k/astro-doctor#readme) | 2.0.0                | Finds Astro mistakes that a type check misses     |

Pawl and Commitprompt need Node.js. A repository without it can check commit messages
with [`quality commit check`](/commands/#quality-commit-check) instead, and the check accepts that.

Pawl replaces [ESLint Config](https://eslint.santi020k.com), so the check reports
every `@santi020k/eslint-config-*` package as deprecated. Run `npx @santi020k/pawl migrate`
to carry your rules over; the [migration guide](https://pawl.santi020k.com/guide/migrate/)
explains the result.

Print the same list in a terminal, or as JSON for a script:

```bash
quality stack list
quality stack list --format json
```

## What the check reads

The check compares each tool's version with the recommended one. It reads:

- `package.json` files, with the installed version from `pnpm-lock.yaml` or
  `package-lock.json`. Without one of those lockfiles, it uses the declared version.
- `.quality-version` and the local `@santi020k/quality` dependency, when present.
  Both count, so a current pin cannot hide an older installed CLI.
- Exact Quality versions in `quality-readiness.json`. Quality checks each policy in
  the file, including repositories with separate policies for several workflows.
- Actions, reusable workflows, and installers in `.github/workflows`. An Action pinned
  to a commit takes its version from the comment beside it, such as `# v6.0.0`.

Tilde's version comes from the `@santi020k/tilde` package, or from its Action or installer
in a workflow. Where only
`tilde.toml` or `quality.yml` shows that a repository uses it, its version is `unknown`.

It then checks the setup in `quality.yml`:

- A required task runs Pawl, and Biome is the exact version that Pawl needs.
- The `commit-msg` hook runs Commitprompt or `quality commit check`.
- A task, hook, or workflow runs Astro Doctor.
- The `santi-og` check is on, or something else runs it.

A tool with no version to compare is still listed, with a `note` that says why it
counts as `current`:

- In the tool's own source repository: `source repository; not checked`.
- When a manifest takes it from the workspace, such as `workspace:*`: `built in this
  workspace`.
- When the `commit-msg` hook runs `quality commit check` and Commitprompt is not
  installed: `covered by quality commit check`.

A task or hook that runs `pawl`, `commitprompt`, `santi-og`, or `astro-doctor` with no
package that installs it counts as a use with an `unknown` version. Pawl, Commitprompt, OG,
and Lumen UI are Node.js packages, so a repository without a `package.json` does not list
them.

The check follows package scripts to find these commands. It cannot see inside a script
file such as `node scripts/check.mjs`, so it reports nothing about a command that runs one.

The check is offline and changes no files. The recommended versions are part of the
Quality binary, so a newer release on npm does not change the result. It also works
where `.quality-version` pins another version, and reports that pin.

## Results

| Status         | Meaning                                                     | Fails |
| -------------- | ----------------------------------------------------------- | ----- |
| `current`      | The recommended version                                     | No    |
| `newer`        | Newer than the recommended version                          | No    |
| `unknown`      | No version to compare, such as a branch or a local Tilde    | No    |
| `missing`      | The tool fits this project, but the project does not use it | No    |
| `outdated`     | Older than the recommended version                          | Yes   |
| `incompatible` | Too old to work with this Quality release                   | Yes   |
| `deprecated`   | Another tool in the stack replaces it                       | Yes   |

A setup problem also fails, whatever the version. The command exits with 1 when
something needs attention and 0 otherwise. `--format json` follows a
[published schema](/quality-stack.schema.json).

The stack check is separate from `quality check`, so a new recommendation never breaks
an existing gate.

## Update the versions

Raise everything that the check calls `outdated` or `incompatible` to the recommended version:

```bash
quality stack update --dry-run
quality stack update
```

Name tools to update only those, such as `quality stack update pawl lumen`. The names are the
`id` values in `quality stack list --format json`. `quality stack update --format json`
reports the changes and what is left to do by hand, with `schema_version: 1` and `ok`.

The command uses the recommended versions of the Quality that runs it. Install the new
Quality release first, then run the command in each repository. It changes:

- Versions in `package.json` files and in the catalogs of `pnpm-workspace.yaml`. A range keeps
  its operator, so `^6.1.0` becomes `^7.0.0`. Biome moves to the exact version that Pawl needs.
- `minimumReleaseAgeExclude` entries for a version that it replaced.
- `.quality-version` and each `quality` tool with an explicit version and
  `"compare": "exact"` in `quality-readiness.json`. Other tools and comparisons stay
  unchanged in that file.
- Actions, reusable workflows, and their Quality version inputs in `.github/workflows` and
  `.github/actions`. An Action pinned to a commit gets the commit of the new release and a
  new comment. A moving tag such as `v5` stays a moving tag.

It keeps comments and formatting, never lowers a `newer` version, and leaves
[exceptions](#require-tools-and-preserve-a-frozen-application) alone. It does not install
packages, so run your package manager and then `quality stack check` afterwards. Read the
release notes of a major version before you commit it.

Git looks up the commit of a release tag on GitHub. Nothing else uses the network, and no file
changes when the lookup fails.

Some places need a person. The command lists them and exits with 1:

- An old version that comes from a range such as `>=6 <8`, or from a tag such as `latest`.
- A catalog entry that a frozen application shares with a current one.
- A deprecated package, such as `@santi020k/eslint-config-*`.
- An installer in a workflow, where the address and the version change together.
- An Action that follows a branch, beside a comment with an old version.

It does not install a `missing` tool, fix the setup in `quality.yml`, or change versions in
documentation.

## Require tools and preserve a frozen application

Declare the tools a project needs in `quality.yml`. A missing required tool fails
`quality stack check`. For an archived application, use the consuming manifest
even when the dependency comes from a shared catalog.

```yaml
stack:
  required: [quality, tilde, astro-doctor]
  exceptions:
    - path: apps/archive/package.json
      package: "@santi020k/lumen"
      version: 5.3.0
      reason: Preserve the published archive's rendering.
```

Only an exact outdated package qualifies. Specify a complete semantic version.
A range such as `^5.3.0` needs a lockfile that resolves it to the frozen version.
Incompatible releases and setup issues
still fail. Remove an exception when it no longer matches. JSON reports keep the
original finding and reason. In a directory of projects, run
`quality repositories duplicates --format json` to compare identical package
scripts, workflow files and scripts under `scripts/`. The report lists locations
and line counts. It omits command bodies, symlinks and files larger than 1 MiB.
