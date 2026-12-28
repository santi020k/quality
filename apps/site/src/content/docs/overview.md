---

title: Overview
description: Understand what Quality does and where it fits in your development workflow.
---

`quality` coordinates repository validation: linting, type checks, tests, builds, and other checks you configure. It combines native analyzers with your existing scripts across languages and toolchains.

It keeps each ecosystem's native analyzer as the source of truth. Instead of replacing Cargo, Clippy, SwiftLint, Android Lint, detekt, ktlint, ESLint, Astro Check, Prettier, Tilde, CSpell, Codespell, Typos, Knip, Actionlint, or `@santi020k/og`, it gives them a shared workflow:

1. Detect the ecosystems present in a repository.
2. Resolve repository-local tools before global installations.
3. Run independent checks concurrently and respect configured task dependencies.
4. Normalize findings, failures, and exit behavior.
5. Report results for terminals, automation, and code review.

## Why use it?

Mixed repositories often accumulate several scripts, output formats, installation conventions, and CI steps. Developers must remember which command applies to which directory, while reviewers receive inconsistent feedback.

With `quality`, the common workflow is stable:

```bash
quality doctor
quality check
quality format --check
```

## Linting policy and repository validation

Quality coordinates the checks; each tool keeps its own rules and behavior. Use
[repository tasks](/configuration/#repository-tasks) to include your type-check,
test, and build scripts. These commands must be configured; Quality does not
invent a test suite or build pipeline for your project.

[Pawl](https://pawl.santi020k.com) is the companion for linting and formatting
that the [JavaScript presets](/presets/) set up, with a baseline that accepts existing
findings and blocks new ones. It replaces the earlier
[ESLint Config](https://eslint.santi020k.com).
Its role is the linting policy, even when it runs tools for several languages.
Quality's role is the broader repository gate.

| What you need                                                        | Where it belongs                                                    |
| -------------------------------------------------------------------- | ------------------------------------------------------------------- |
| Lint and format policy, with a baseline for existing findings        | Pawl, or the linting setup that you already have                    |
| Coordinate linting with type checks, tests, builds, and other checks | Quality                                                             |
| Both                                                                 | Run Pawl as one Quality task alongside your other configured checks |

Neither tool requires the other. If you combine them, give each check one owner
so an analyzer does not run twice. See [Pawl integration](/adapters/#pawl-integration)
for the configuration and current integration limits.

## Deterministic by design

The checking path is intentionally deterministic. AI integrations can consume
normalized diagnostics through `quality check --format agent` to explain
findings or propose changes, but analyzer execution and pass/fail behavior do
not depend on an AI service.

## Releases

Quality can also [version, tag, and publish](/releases/) the repository it
checks. It turns change files into changelogs, GitHub Releases, and npm packages.
This is optional and separate from `quality check`.

## Deployments

In a monorepo, Quality can [deploy only the apps that changed](/deployments/) since each
one was last deployed. It follows the workspace and Turborepo graph, builds the selected
apps together, and runs your own deploy commands.

## Native Git hooks

`quality` provides an optional, package-manager-independent Git hook runner. A
small managed hook delegates to `quality`, while the version-controlled behavior
remains in `quality.yml`:

```yaml
hooks:
  pre-commit:
    steps:
      - name: Check staged code
        command: pnpm
        args: [exec, lint-staged]

  commit-msg:
    steps:
      - name: Validate commit message
        command: quality
        args: [commit, check]
        pass_hook_args: true

  pre-push:
    steps:
      - name: Run repository checks
        command: pnpm
        args: [run, validate]
```

When the pre-push validation includes `quality check`, detected
`@santi020k/og` workspaces are checked for missing or stale generated assets.
Keep `santi-og generate` explicit instead of placing it in a hook: verification
should block on stale output without silently modifying tracked files.

This design lets teams add repository-specific steps without editing generated
hook files or depending on Node.js. Steps run sequentially and stop at the
first failure. Every managed hook run also reports per-step and total wall time,
retains metadata-only history under the Git directory, and provides a focused
rerun command after a failure. The lifecycle is `quality hooks install`,
`quality hooks status`, and `quality hooks uninstall`; changing steps will not
require reinstalling the managed hooks.

### Commit messages

[`quality commit check`](/commands/#quality-commit-check) enforces Conventional
Commits by itself. It needs no Node.js or package, so it suits Rust, Swift,
Kotlin, and other repositories without a `package.json`. It also reads
[Commitlint rules written as JSON or YAML](/configuration/#commit-messages).

[Commitprompt](https://commitprompt.santi020k.com) goes further, and needs
Node.js:

| What you need                                                                | Use                                          |
| ---------------------------------------------------------------------------- | -------------------------------------------- |
| Check messages in a hook, in CI, or from a pull request title                | Quality                                      |
| Change Commitlint's built-in rules, such as types, scopes, or length limits  | Quality                                      |
| Answer questions to write each message                                       | Commitprompt                                 |
| Set up commit messages for AI agents, Zed, or VS Code                        | Commitprompt                                 |
| Use Commitlint plugins, custom parsers, shared packages, or JavaScript files | Commitprompt                                 |
| Write with Commitprompt and check without Node.js                            | Both, with the rules in `.commitlintrc.json` |

`quality init` and the language-aware presets add the `commit-msg` step when the
repository has Commitlint rules that Quality can read. If
`@santi020k/commitprompt` is installed, they add its validation instead. An
existing `commit-msg` configuration is always preserved.

Installation is explicit and conflict-safe. `quality` does not overwrite
hooks owned by Husky, Lefthook, or another manager. Remove the previous
manager's `core.hooksPath` setting before installing, including settings inherited
from global or conditional Git configuration, or invoke
`quality hooks run <event>` from that manager manually. Removing Husky leaves
`core.hooksPath` pointing at a folder that no longer exists, so Git runs no hooks
at all; `git config --unset core.hooksPath` clears it, and the error from
`quality hooks install` names that command. Local hooks remain an
early feedback mechanism; protected CI checks remain the authoritative quality
gate.

Use `quality ci plan` to compare pull-request workflow commands with the
configured `pre-push` gate, and `quality ci local` to run that gate explicitly.
See [Local CI and PR gates](/local-ci/) for the coverage boundary and reporting
contract.

## Supported output

- `pretty` for local development
- `agent` for compact, file-grouped feedback to coding agents
- `editor` for one diagnostic per line in an editor's problem matcher
- `json` for automation
- `sarif` for code-scanning platforms
- `github` for native workflow annotations

Use `--sarif quality.sarif` to write a SARIF artifact while retaining readable terminal output.
`quality doctor` reports setup, not findings, so it offers JSON but not SARIF.
