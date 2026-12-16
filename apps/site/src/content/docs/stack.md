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

| Use in            | Tool                                                             | Version              | Job                                               |
| ----------------- | ---------------------------------------------------------------- | -------------------- | ------------------------------------------------- |
| Every project     | [Quality](https://quality.santi020k.com)                         | The one that you run | Runs every check, hook, and release the same way  |
| JavaScript        | [Pawl](https://pawl.santi020k.com)                               | 1.0.0                | Lints and formats code, styles, and documentation |
| JavaScript        | [Commitprompt](https://commitprompt.santi020k.com)               | 1.1.0                | Writes and validates commit messages              |
| Astro             | [Astro Doctor](https://github.com/santi020k/astro-doctor#readme) | 2.0.0                | Finds Astro mistakes that a type check misses     |
| Astro             | [OG](https://og.santi020k.com)                                   | 1.2.2                | Generates and checks social images                |
| Where you want it | [Tilde](https://github.com/santi020k/tilde#readme)               | 0.1.0                | Checks spelling in code and documentation         |
| Where you want it | [Lumen UI](https://lumen.santi020k.com)                          | 6.1.0                | Components for the web                            |
| Where you want it | [Lumen UI for React Native](https://lumen.santi020k.com)         | 6.0.0                | Components for mobile apps                        |
| Where you want it | [Theme](https://theme.santi020k.com)                             | 5.0.1                | Design tokens and brand assets                    |
| Where you want it | [Auth](https://auth.santi020k.com)                               | 0.8.0                | Email code and passkey sign-in                    |

Pawl replaces [ESLint Config](https://eslint.santi020k.com), so the check reports
every `@santi020k/eslint-config-*` package as deprecated. Run `pawl migrate` to carry
your rules over.

Print the same list in a terminal, or as JSON for a script:

```bash
quality stack list
quality stack list --format json
```

## What the check reads

The check compares each tool's version with the recommended one. It reads:

- `package.json` files, with the installed version from `pnpm-lock.yaml` or
  `package-lock.json`. Without one of those lockfiles, it uses the declared version.
- `.quality-version`.
- Actions, reusable workflows, and installers in `.github/workflows`. An Action pinned
  to a commit takes its version from the comment beside it, such as `# v4.0.0`.

It then checks the setup in `quality.yml`:

- A required task runs Pawl, and Biome is the exact version that Pawl needs.
- The `commit-msg` hook runs Commitprompt.
- A task, hook, or workflow runs Astro Doctor.
- The `santi-og` check is on, or something else runs it.

The check follows package scripts to find these commands. It cannot see inside a script
file such as `node scripts/check.mjs`, so it reports nothing about a command that runs one.

The check is offline and changes no files. The recommended versions are part of the
Quality binary, so a newer release on npm does not change the result. It also works
where `.quality-version` pins another version, and reports that pin.

## Results

| Status         | Meaning                                                        | Fails |
| -------------- | -------------------------------------------------------------- | ----- |
| `current`      | The recommended version                                        | No    |
| `newer`        | Newer than the recommended version                             | No    |
| `unknown`      | A branch, an open range, or a commit without a version comment | No    |
| `missing`      | The tool fits this project, but the project does not use it    | No    |
| `outdated`     | Older than the recommended version                             | Yes   |
| `incompatible` | Too old to work with this Quality release                      | Yes   |
| `deprecated`   | Another tool in the stack replaces it                          | Yes   |

A setup problem also fails, whatever the version. The command exits with 1 when
something needs attention and 0 otherwise. `--format json` follows a
[published schema](/quality-stack.schema.json).

The stack check is separate from `quality check`, so a new recommendation never breaks
an existing gate.
