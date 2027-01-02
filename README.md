<h1 align="center">
  <a href="https://quality.santi020k.com/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/hero-dark.svg">
      <img src="docs/assets/readme/hero-light.svg" alt="Quality by santi020k" width="536">
    </picture>
  </a>
</h1>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="license"></a>
  <a href="https://github.com/santi020k/quality/actions/workflows/ci.yml"><img src="https://github.com/santi020k/quality/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/santi020k/quality/actions/workflows/codeql.yml"><img src="https://github.com/santi020k/quality/actions/workflows/codeql.yml/badge.svg" alt="CodeQL"></a>
  <a href="https://github.com/santi020k/quality/releases/latest"><img src="https://img.shields.io/github/v/release/santi020k/quality" alt="GitHub release"></a>
  <a href="https://www.npmjs.com/package/@santi020k/quality"><img src="https://img.shields.io/npm/v/@santi020k/quality" alt="npm version"></a>
  <a href="https://crates.io/crates/quality"><img src="https://img.shields.io/crates/v/quality" alt="crates.io version"></a>
</p>

`quality` is one fast, predictable code-quality workflow for repositories that
contain Rust, Swift, Android/Kotlin, Python, JavaScript, and Astro projects. It does not replace the
ecosystem's best analyzers. It detects, runs, and explains them through one CLI.
In a trusted project, `quality check` discovers type checks, tests and builds
unless `quality.yml` sets `profile: minimal`. Preview the commands with
`quality check --dry-run`. Preview the full setup with `quality init --dry-run`
and apply it with `quality init --setup`. People and coding agents run the same
policy, and `quality check` before handoff reports whether the validation was
complete. [Pawl](https://pawl.santi020k.com) is the linting and
formatting companion that the JavaScript presets set up, and it replaces the earlier
ESLint Config packages ([migrate](https://pawl.santi020k.com/guide/migrate/)). Quality
also works with your existing tools.

[Documentation](https://quality.santi020k.com) ·
[Install](#install) ·
[Compatibility](https://quality.santi020k.com/compatibility/) ·
[Releases](https://github.com/santi020k/quality/releases) ·
[Changelog](CHANGELOG.md) ·
[Issues](https://github.com/santi020k/quality/issues) ·
[Contributing](CONTRIBUTING.md)

> This branch documents Quality 6. Before using a versioned example, check
> [published releases](https://github.com/santi020k/quality/releases) for the
> matching tag. For an earlier version, open the README at that release’s tag.

[GitHub Action](#github-action) · [The developer experience](#the-developer-experience) · [Supported adapters](#supported-adapters) · [Language-aware presets](#language-aware-presets) · [Try features in the playground](#try-features-in-the-playground)

## Upgrading from Quality 5

Run `quality migrate` with the Quality 6 binary before updating your pin.
A `quality.yml` without `profile` now runs as `recommended`, so the audit lists
the automatic checks it gains without running them. Review those commands and
upgrade only repositories you trust. Add `profile: minimal` with a
`profile_reason` to opt out. Every `enabled: false` and `required: false` on a
task or tool, and every `check: false` on a tool, now needs a `reason`, and the
audit flags each one that lacks it. Use `quality migrate --write` to convert `custom` adapters, old Way aliases
and supported deployment markers together. It never writes a reason. Review
`git diff -- quality.yml`, then run `quality deploy audit` to identify repeated
checks in deployment jobs.

Follow the [Quality 6 upgrade guide](apps/site/src/content/docs/upgrading-to-quality-6.md)
to update pins, workflows and managed hooks. [Run checks once](docs/quality-6.md)
explains when CI takes over and how deployments reuse verified output.

## Upgrading from Quality 4

Before changing `.quality-version`, run `quality migrate` with the Quality 5
binary from your repository root. The [migration audit](docs/migrate.md) previews
the changes without writing them; `quality migrate --write` applies the
conversions it can make, such as moving `custom` adapters to `tasks`. Follow the
[Quality 5 upgrade guide](apps/site/src/content/docs/upgrading-to-quality-5.md)
to update your configuration, report flags, workflow pins and Git hooks.

## GitHub Action

```yaml
- uses: actions/checkout@v7
  with:
    fetch-depth: 0

- uses: santi020k/quality@v6.1.0
  with:
    changed-only: true
    fail-fast: true
```

The Action installs the exact release in `.quality-version` from its
`working-directory`, or its own release when that file is absent. Set `version`
to an exact release, such as `6.0.0`, or `version-file` to read another file.
The Quality 6 Action requires CLI 5.0.0 or later.
It verifies the downloaded release checksum, adds pull-request annotations, writes a job summary, and produces SARIF for GitHub code scanning.
Warnings and errors are shown and fail the job by default.

Reusable pnpm projects can also call
`.github/workflows/reusable-pnpm-ci.yml` for frozen installs, build or test commands,
optional task-output and Playwright browser caching, and failure artifacts. Individual jobs can use
`santi020k/quality/actions/setup-pnpm@<full-commit-sha>` to share setup while keeping deployment
credentials, migrations and smoke checks project-owned. Pin shared automation to a
reviewed full commit SHA. For a monorepo job that only builds one package, set
`install-filter: "@scope/site..."` on the reusable workflow or setup action. A job that runs
`quality` can use `santi020k/quality/actions/setup-quality@<full-commit-sha>`, which installs
the checksum-verified release that `.quality-version` pins. Every Action and reusable
workflow that installs Quality accepts the same `version` and `version-file` inputs.
The frozen install includes the selected package and its workspace dependencies.
Use the full install for jobs that also need tools from the workspace root.
After a deploy, `santi020k/quality/actions/inspect-metadata@<full-commit-sha>` checks
the live pages' social and search metadata with `@santi020k/og` and fails the job on
problems. See [Inspect production metadata](apps/site/src/content/docs/github-actions.md#inspect-production-metadata).

## The developer experience

```console
$ quality init
Created quality.yml
Run `quality check`. Preview additional analyzers with `quality preset apply recommended --dry-run`.
Optional: `quality init --dry-run` previews the pin, agent instructions and Git hooks; `quality init --setup` applies them.

$ quality doctor
Project: /work/mobile-app
Config:  quality.yml

  ✓ SwiftLint      swiftlint
  ✓ SwiftFormat    swiftformat
  ✓ Android Lint   /work/mobile-app/gradlew
  ✓ detekt         detekt
  ✓ ktlint         ktlint

$ quality check
  ✓ SwiftLint      0.42s
  ✓ SwiftFormat    0.18s
  ✓ Android Lint   5.31s
  ✓ detekt         1.24s
  ✓ ktlint         0.39s

Quality checks passed (5 tools).
```

Checks run concurrently by default. Use `quality check --fail-fast --jobs 4`
to run up to four checks at once. After a failure reaches `--fail-level`,
active checks finish and queued checks are reported as skipped. Projects with
a baseline run all selected checks so suppressed findings cannot stop the gate.
Set `fail-fast: true` under the GitHub Action’s `with` inputs to opt in.

Bound resource use with `--jobs`, configure per-adapter `timeout_seconds`, or
override all timeouts with `--timeout-seconds`. Each analyzer retains at most
1 MiB of combined output by default; change it with `--max-output-bytes`, or
raise it for one task with `max_output_bytes`.
CI can use `--require-checks` to prevent an empty policy from passing while
changed-file runs may still skip every configured adapter when no input applies.

## Install

In a JavaScript project, add it to the development dependencies, so that everyone
on the project and CI run the same version:

```bash
pnpm add -D @santi020k/quality
```

npm installs only the binary for your platform, from an optional dependency, and
runs no install script.

Anywhere else, the installer downloads the binary for macOS or Linux, verifies its
SHA-256 checksum, and puts it in `~/.local/bin`:

```bash
curl -fsSL https://quality.santi020k.com/install.sh | sh
```

In PowerShell on Windows, it puts it in `%LOCALAPPDATA%\Quality\bin` and adds that
to your `PATH`:

```powershell
irm https://quality.santi020k.com/install.ps1 | iex
```

Both install the latest release. To install a version, pass it to the script, like
`sh -s -- v6.1.0`, or set `$env:QUALITY_VERSION = "v6.1.0"` before PowerShell runs
it. Set `QUALITY_INSTALL_DIR` to use another directory. Native binaries are
published for Intel and Apple Silicon macOS, x86-64 and ARM64 Linux with glibc, and
x86-64 Windows. See [Getting started](https://quality.santi020k.com/getting-started/)
for more options.

Install the `quality` crate from crates.io. The `quality-cli` alias is deprecated
in 6.0 and still provides the same binary.

```bash
cargo install quality --locked
```

`cargo binstall quality` downloads the release binary instead of building it.

When developing the CLI itself, install it from a local checkout:

```bash
cargo install --path crates/quality-cli
```

Then run these commands from any repository:

```bash
quality init            # Write quality.yml with the existing gates
quality init --dry-run  # Preview the policy, pin, AGENTS.md section and hooks
quality init --setup    # Apply them all, or leave parts out with --skip
quality init --gate fast # Prefer the repository's fast local gate
quality init --gate full # Prefer the repository's complete gate
quality preset list      # Compare built-in setup profiles
quality preset apply recommended --dry-run # Preview language configs and dependencies
quality preset apply recommended # Generate configs without overwriting existing files
quality preset apply strict --install # Generate strict configs and install pinned JS tools
quality migrate         # Preview upgrade findings and conversions
quality migrate --write # Apply the conversions the audit can make
quality doctor          # Explain what is enabled, installed, or missing
quality stack check     # Compare santi020k tools and versions with the recommended stack
quality stack update --dry-run # Preview raising outdated tools to the recommended versions
quality stack update    # Write those versions to manifests, catalogs, and workflows
quality check           # Run applicable analyzers and repository checks
quality check --quick   # Fast feedback while editing
quality check --full    # Verify the entire project
quality check --format agent # Emit compact Markdown for an AI coding agent
quality --root ~/Projects repositories audit # Audit a folder of repositories
quality --root ~/Projects repositories audit --fail-on invalid,missing-configuration # Enforce audit findings in CI
quality --root ~/Projects repositories apply # Configure missing repositories
quality format          # Run applicable formatters
quality format --check  # Check formatting without modifying files
quality fix             # Apply fixes supported by the configured tools
quality baseline create # Record existing findings and block new regressions
quality completions zsh # Generate native shell completions
quality instructions --format agents # Preview the recommended Markdown
quality instructions --write         # Create or update the managed section of AGENTS.md
quality ci github --install '…' # Generate a runnable GitHub Actions workflow
quality ci plan        # Compare PR workflow steps with the local pre-push gate
quality ci local       # Run and time the local pre-push gate
quality ci history     # Inspect retained metadata-only runs
quality ci compare     # Compare recent runs with matching executed steps
quality ci incremental test # Test incremental CI rules offline (Node.js 20+)
quality ci readiness   # Preview a readiness policy from your workflows
quality hooks install   # Install the Git hooks declared in quality.yml
quality hooks status    # Verify that every configured hook is installed
quality commit check --since origin/main # Check commit messages without Node.js
quality pull -- --ff-only # Run the configured pre-pull gate, then pull
```

`quality commit check` enforces Conventional Commits in a hook or in CI. For a guided
prompt, AI and editor setup, or Commitlint plugins, use
[Commitprompt](https://commitprompt.santi020k.com).
[Compare them](https://quality.santi020k.com/overview/#commit-messages).

For quick local feedback, scope checks, formatting, or fixes to Git changes:

```bash
quality check --changed                 # Staged, unstaged, and untracked files
quality check --changed origin/main     # Branch changes plus local changes
quality format --changed
quality fix --changed
```

Quality includes a staged path even when an unstaged edit restores its original
contents. Tools read the current files on disk. With partial staging, those
contents can differ from what you commit.

File-capable tools receive only relevant changed files. Project analyzers such
as Android Lint still run at project scope when Android files change. Changing
a rules or configuration file—including deleting one—triggers the corresponding
full check. This includes changes to the targets of tracked configuration
symlinks inside the project. When formatting rules change, `format --changed`
and `fix --changed` can rewrite the entire affected workspace.
Deleted source paths can trigger project-wide checks but are never passed
to file-scoped tools.

Preview check commands without executing analyzers:

```bash
quality check --dry-run
quality check --dry-run --explain --changed origin/main
```

The text preview shows each executable, argument list, and working directory.
`--explain` also lists changed inputs and explains why checks run or skip. It
uses the same invocation builder as execution, including workspace scope,
configuration changes, and tasks. A preview does not verify
installed tools or prove that checks pass; use `quality doctor` and a real run.
A preview defaults to text. Use `--dry-run --format pretty` explicitly or
`--dry-run --format json` for a machine-readable plan. Use `--dry-run --github-output`
to write the selection to `GITHUB_OUTPUT`. A preview cannot write `--sarif`.
`--explain` implies `--dry-run` and conflicts with `--format`.

Select adapters by ID for focused local or CI runs. Flags can be repeated or
receive comma-separated IDs, and work with `check`, `format`, and `fix`:

```bash
quality check --only eslint,astro-check
quality check --exclude cargo-clippy
quality fix --changed --only eslint
```

Selection details are retained in JSON and SARIF reports.

Every command accepts `--root PATH`. Check results support `pretty`, `agent`,
`editor`, `json`, `sarif`, and `github` output. Use `editor` for one diagnostic
per line in an editor's problem matcher. The `agent` format emits compact, bounded
Markdown with file-grouped findings, environment failures, and focused rerun
commands. The GitHub format emits native workflow commands
that become inline annotations on pull requests:

```bash
quality doctor --format agent
quality check --format agent
quality check --format editor
quality check --format github
```

Write SARIF while keeping readable terminal or GitHub output with `--sarif`:

```bash
quality check --sarif quality.sarif
quality check --format github --sarif artifacts/quality.sarif
```

`quality check` shows and fails on warnings and errors by default. A
diagnostic at or above `--fail-level` fails the run even when its analyzer exits
successfully. Use `--report-level` and `--fail-level` to change the thresholds,
or `--strict` to include information diagnostics.

Check reports use `schema_version: 2` and include `ok`. Check previews use version 1.
See [compatibility](https://quality.santi020k.com/compatibility/) for the
commands and their published schemas.

## Reuse task and hook commands

Use [task and hook presets](docs/ecosystem-presets.md) to share commands while keeping
working directories, dependencies and other project settings in `quality.yml`.
Run `quality doctor` to find matching commands. For a folder of projects, run
`quality --root ~/Projects repositories audit --format json`. Each entry can list
`adopted_presets` and `config_improvements`. The summary counts repositories with
suggestions in `with_improvements`. Suggestions are advisory and leave files untouched.

[Incremental CI](docs/incremental-ci.md) can also share the file and dependency graph
from `quality-impact.json` with the local CLI.

## Faster gates

A gate imported as one `pnpm run verify` task is a single process: nothing in it
runs in parallel or is cached. Split it, then declare what each task reads:

```bash
quality tasks import --dry-run   # one task per step, original order kept
quality tasks import
quality check                    # independent tasks run in parallel
```

Tasks accept `depends_on` for ordering and `inputs` for the content-addressed
result cache under `.quality/cache`. Quality skips caching for tasks without
`inputs` and for commands that select files with `--changed`, `--since` or
`--staged`. Use `--no-cache` to disable reuse for a run. Reports show each
task's wall time, and GitHub Actions runs get a timing table in the job summary. `quality impact run`
executes an impact plan through the same pool. See the
[configuration guide](https://quality.santi020k.com/configuration) and the
[recommended CI workflow](https://quality.santi020k.com/github-actions).

## Release readiness

[Continuous validation](docs/continuous-validation.md) repeats release checks and identifies flaky tests on the same commit.

Run `quality ci parity` to compare local tools with CI, `quality release doctor --pr NUMBER`
to check a candidate, and `quality ci diagnose --pr NUMBER` to find what to rerun.
See [release readiness](docs/release-readiness.md) for the policy and offline reports.

## Impact planning

`quality impact plan` and `quality impact verify` work on committed-source
validation graphs. Plans explain affected tasks, prerequisites, and parallel batches;
verification requires a successful result for every selected task. Turbo and native
tools retain execution and caching. See [Impact pipelines](docs/impact-pipelines.md)
for configuration, result contracts, adoption, and release boundaries.

For GitHub Actions, [incremental CI](docs/incremental-ci.md) can reuse successful
jobs across pushes to the same pull request, including release pull requests.
Keep the final release validation fresh.

## Supported adapters

| Ecosystem             | Analyzer        | Check | Format/fix |
| --------------------- | --------------- | ----: | ---------: |
| Rust                  | Cargo fmt       |   yes |        yes |
| Rust                  | Clippy          |   yes |          — |
| Swift                 | SwiftLint       |   yes |        fix |
| Swift                 | SwiftFormat     |   yes |        yes |
| Android               | Android Lint    |   yes |          — |
| Kotlin                | detekt          |   yes |          — |
| Kotlin                | ktlint          |   yes |        yes |
| JavaScript/TypeScript | ESLint          |   yes |        fix |
| JavaScript/TypeScript | Biome           |   yes |        yes |
| JavaScript/TypeScript | Oxlint          |   yes |        fix |
| Astro                 | Astro Check     |   yes |          — |
| JavaScript/TypeScript | Prettier        |   yes |        yes |
| Content               | Tilde           |   yes |          — |
| Content               | CSpell          |   yes |          — |
| Content               | Codespell       |   yes |        fix |
| Content               | Typos           |   yes |        fix |
| JavaScript/TypeScript | Knip            |   yes |          — |
| GitHub Actions        | Actionlint      |   yes |          — |
| Web metadata          | `@santi020k/og` |   yes |          — |

**Pawl integration.** Configure Pawl as a required task with the `pawl-json`
parser to report findings and enforce its baseline and warning budget.
Pawl detection disables automatic Biome, Oxlint, ESLint and Prettier checks
across the repository. [Configure the task](https://quality.santi020k.com/adapters/#pawl-integration).

## Language-aware presets

Presets can bootstrap the analyzer configuration that `quality` runs. They are
explicit generators: the resulting files and pinned dependency command remain
visible in the repository, and no preset logic participates in the checking
path.

```bash
quality preset list
quality preset show recommended
quality preset apply recommended --dry-run
quality preset apply recommended
quality preset diff
quality preset update --dry-run
quality preset setup
```

`minimal` installs the essential ecosystem checks, `recommended` adds balanced
spelling, and unused-code policy, and `strict` tightens thresholds
and promotes warnings where the underlying analyzer supports it. JavaScript
presets use [Pawl](https://pawl.santi020k.com), which lints and formats with one
standard. Strict extends `@santi020k/pawl-policy`.

Generation supports JavaScript/TypeScript/Astro, Python, Rust, Swift,
Kotlin/Android, and GitHub Actions. Limit an application with `--only`, preview
all proposed contents with `--dry-run`, or explicitly replace differing
generated targets with `--force`:

```bash
quality preset apply strict --only rust,github-actions
quality preset apply minimal --only javascript
```

JavaScript dependencies are pinned in the displayed install command. Pass
`--install` to run that command with the package manager declared by the root
project and let Pawl write the configuration for the frameworks it finds.

Each application records its catalog version, profile, ecosystems, managed
file fingerprints, and dependency pins in `.quality-preset.json`. Use
`quality preset diff` to detect catalog updates, dependency drift, or edited
files, then `quality preset update --dry-run` and `quality preset update` to
refresh untouched generated output. `quality doctor` reports current,
update-available, and incompatible preset states.

Preset updates merge tool policy into `quality.yml` without removing existing
tasks or hooks. Kotlin rules use a marked managed block in
`.editorconfig`, leaving unrelated editor settings intact. Whole generated
files are replaced only while their recorded fingerprint proves they were not
edited, unless `--force` is explicitly supplied.

Run `quality preset setup` for platform-aware Python, Rust, Swift, Kotlin,
Android, spelling, and Actionlint setup guidance. Add `--install` to execute
supported commands.

Presets select one spelling adapter, [Tilde](https://github.com/santi020k/tilde),
which checks a large repository in under a second. They write a starting
`tilde.toml` that the repository owns from then on, and JavaScript repositories
get `@santi020k/tilde` as a pinned development dependency. A repository that
already runs CSpell, Codespell, or Typos keeps it. To move to Tilde, run
`tilde import cspell.config.yaml` or add a `tilde.toml`, then
`quality preset update`. Explicit `quality.yml` configuration can enable a
different combination.

The adapters use repository-local executables where that is conventional:
`./gradlew` for Android and `node_modules/.bin` for JavaScript and Tilde. Other tools are
resolved from `PATH` or can be overridden in `quality.yml`.

## External adapters

Add an organization-specific or emerging analyzer as a task, without changing `quality`:

```yaml
version: 1
output: pretty
baseline: .quality-baseline.json
tools: {}
tasks:
  acme-lint:
    name: ACME Lint
    command: ./tools/acme-lint
    args: [scan]
    extensions: [swift, kt]
    config_files: [.acme-lint.yml]
    format_args: [format]
    fix_args: [fix]
    file_mode: append
    parser: generic
```

Quality 5 replaces the `custom` section with tasks; `quality migrate --write`
converts existing entries. With `file_mode: append`, changed source paths are
appended to the configured arguments. Set `file_mode: project` to run the command
against the whole project. `format_args` and `fix_args` let `quality format` and
`quality fix` run the task, and `enabled: false` with a `reason` turns it off
without removing it.
Supported parsers are `generic`, `codespell`, `eslint-json`, `pawl-json`,
`github-annotations`, `swiftlint-json`, `ktlint-json`, `santi-og-json`,
`typos-json`, and `tilde-json`. Generic diagnostics use the familiar format:

```text
path/to/file:line:column: warning: Message (rule-id)
```

Tasks participate in `doctor`, concurrent execution, changed-file
filtering, JSON/SARIF reports, GitHub annotations, and baselines. Commands are
executed directly without a shell, so arguments remain explicit and portable.

When a JavaScript workspace declares `@santi020k/og`, the built-in `santi-og`
adapter runs its deterministic `check --json` command. Missing or stale social
images become normalized diagnostics; generation remains an explicit
`santi-og generate` operation that never runs as part of `quality check`.
Run only this adapter with:

```bash
quality check --only santi-og
```

To report built-site audits and deployed-page inspections, add repository tasks
that run `santi-og audit --json` or `santi-og inspect --json` with the
`santi-og-json` parser; see [built-in adapters](https://quality.santi020k.com/adapters/).
See the [`@santi020k/og` package guide](https://og.santi020k.com/docs/) for
generation, caching, and built-site auditing.

## Configuration

`quality init` enables a tool only when the repository shows intent to use it,
such as an analyzer configuration, dependency, or package script. Merely
containing JavaScript or Swift files does not opt a repository into ESLint,
Prettier, SwiftLint, or SwiftFormat.

Use `quality init --dry-run` to review the generated policy and the rest of the
setup before writing anything. `quality init --setup` writes `quality.yml`, the
`.quality-version` pin and the managed `AGENTS.md` section, and installs the Git
hooks. Leave parts out with `--skip policy,pin,instructions,hooks`. Setup preserves
unmanaged hooks and instructions and keeps the existing policy by default.

When the root package defines `verify:quality`, `verify`, `validate`, `check`,
`pre-push`, or `prepush`, initialization imports the first matching script as
the repository gate. A pure serial chain (`a && b`) becomes one task per step
with `depends_on` preserving its order; a script that needs a shell is kept as
a single `repository-check` task, shown below. Direct analyzer checks are
disabled to avoid running the same work twice, while their format and fix
operations remain available:

```yaml
version: 1
output: pretty
tools:
  swiftlint:
    enabled: true
    check: false
    required: true
tasks:
  repository-check:
    name: Repository check (verify)
    command: pnpm
    args: [run, verify]
    required: true
```

If no composite gate exists, a root `typecheck` or `type-check` script is
imported as a change-aware `typecheck` task. This preserves Turborepo and
workspace-specific TypeScript semantics instead of replacing them with a raw
root `tsc` invocation.

Set `check: false` to keep an adapter available to `quality format` and
`quality fix` without also running it during `quality check`. Each adapter also
accepts `command`, `check_args`, `format_args`, and `fix_args`. Set
`working_directory` when a tool belongs to one workspace in a monorepo. This
provides an escape hatch for Gradle tasks, monorepo wrappers, and teams that pin
tools in a custom directory:

```yaml
version: 1
output: pretty
tools:
  detekt:
    enabled: true
    required: true
    working_directory: apps/android
    command: ./gradlew
    check_args: [detekt]
  ktlint:
    enabled: false
    reason: detekt runs the Kotlin style rules.
```

Tasks and tools need a `reason` for `enabled: false` or `required: false`.
Built-in tools also need a `reason` for `check: false`. Set `required: false`
to keep a locally optional tool from failing the run.

Repository-defined `tasks` preserve canonical gates such as type-checking,
package validation, tests, or builds. Tasks run during `quality check`, support
workspace directories, and can be skipped in changed-file mode when their
configured extensions and files are unaffected:

```yaml
tasks:
  typecheck:
    name: TypeScript
    command: pnpm
    args: [run, typecheck]
    extensions: [ts, tsx, astro]
    config_files: [package.json, tsconfig.json, pnpm-lock.yaml]
```

## Release packages

`quality release` replaces Changesets and the workflow scripts around it. It
turns change files into versions, changelogs, tags, GitHub Releases, and npm
packages, and reruns safely:

```sh
quality release init                    # Configure it, converting Changesets
quality release workflow                # Create the GitHub workflow
quality release add                     # Describe a change
quality release status                  # Preview the next versions
```

In a workspace, `release: { workspace: true }` can be the whole configuration.

This repository releases itself the same way. See the
[releases guide](https://quality.santi020k.com/releases/).

### Deployments

`quality deploy` deploys the parts of a monorepo that changed since each one was last
deployed. It follows the workspace and Turborepo graph, builds the selected apps in one
Turbo run, and then runs your own deploy commands in order:

```bash
quality deploy audit  # Find checks or builds repeated during deployment
quality deploy plan   # Show what needs a deployment, and why
quality deploy run    # Build, deploy, and record it
```

[Quality 6](docs/quality-6.md) enforces the audit by default. Run `quality ci github`
to generate CI without flags. pnpm projects get the shared workflow unless they need a
native runner or setup. Pre-push leaves matching source checks to CI only for pushes to
github.com that the workflow checks out, and deployment can reuse a verified site build.

Set `revision_file: apps/site/dist/release.json` on a deploy target to write the planned
commit as `{"revision":"<commit>"}` after the shared build, just before step 1. If a custom
step builds the site, set `revision_before_step: 2` to write it before the second step.
The output directory must already exist inside the repository. Pair the file with
`check.revision_url` to verify the published commit.

In Quality 5, each `check.revision_url` needs a `revision_file` or an explicit
`external_revision: true` for a marker served by your platform. Preview old shell
steps with `quality migrate`, then run `quality migrate --write` to
convert recognized steps in Quality 6. [Migrate custom steps by hand](apps/site/src/content/docs/deployments.md#migrate-revision-checks-to-quality-5).

A failed target stays pending until it succeeds. See the
[deployments guide](https://quality.santi020k.com/deployments/).

## Adopt incrementally with a baseline

For an existing repository with many findings, record the current state once:

```bash
quality baseline create
git add .quality-baseline.json quality.yml
```

After that, `quality check` suppresses matching existing findings and fails for
new ones. Fingerprints deliberately exclude line and column numbers, so moving
code does not create noise. Duplicate occurrences are counted, meaning a new
copy of an existing violation is still reported. Missing tools, crashes, and
unstructured execution failures can never be baselined.

Refresh intentionally after paying down findings:

```bash
quality baseline create --force
```

## Shell completions

Generate completions for Bash, Zsh, Fish, PowerShell, or Elvish. For example:

```bash
mkdir -p ~/.config/fish/completions
quality completions fish > ~/.config/fish/completions/quality.fish
```

The release workflow builds native archives for Linux, Apple Silicon and Intel
macOS, and Windows after a prepared version change is merged into `main`. It
installs them from their npm packages on each platform and publishes those to npm.
Then GitHub Actions creates the version tag and release; see
[Releasing](RELEASING.md) for the complete process.

Workflow generation requires an explicit installation command, preventing the
generated CI from assuming a crate or repository that does not exist. It
selects macOS for Swift repositories and Linux otherwise, then derives package
manager setup, dependency installation, and relevant native toolchain setup
from repository files, including Actionlint when its use is detected:

```bash
quality ci github --install \
  'cargo install --git https://github.com/santi020k/quality --tag v6.1.0 --locked'
```

Run the configured `pre-push` gate before spending a GitHub-hosted runner:

```bash
quality ci plan
quality ci plan --strict
quality ci local
quality ci local --step 2
quality ci local --hook pre-commit
quality ci history --hook pre-push
quality ci show latest --hook pre-push
quality ci compare --hook pre-push
```

`ci plan` inventories pull-request workflows and marks exact local-command
matches as covered, `uses:` actions and GitHub expressions as GitHub-only, and
plain `run:` commands missing from the selected hook as uncovered. `ci local`
runs hook steps in order, reports wall time for every step, retains bounded
failure output, normalizes configured diagnostics, and prints a focused rerun
command. Git hooks use the same timed runner automatically. `quality init` and presets import existing `pre-commit`,
`precommit`, `pre-push`, or `prepush` package scripts without replacing a hook
already present in `quality.yml`. Wrapper steps can declare exact workflow
commands under `covers` so the planner records intentional equivalence without
guessing from script names.

The latest 20 metadata-only runs per hook are retained in the Git directory at
`quality/local-ci/`, separately for linked worktrees. Output and diagnostics are
omitted from automatic history. Use `ci history`,
`ci show`, and `ci compare` to inspect timing regressions. Pass `--json PATH`
when a complete, versioned JSON report is needed. That explicit report can
contain command output and should not be committed when checks may print
sensitive data.

Quality enforces project pins. Write the version shown by
`quality --version` without the `quality ` prefix to `.quality-version` in the
selected project root.
By default, on a mismatch Quality looks for the pinned release in the project's
installed `@santi020k/quality` package and in the per-user cache at
`$QUALITY_HOME/versions/<pin>`. Set `QUALITY_PIN_RESOLUTION=cache` to use only the
cache, or `off` to disable this lookup. When no matching binary exists, a newer
release of the same major version runs with a warning. Hooks accept any newer
release with a warning. Other mismatches stop
before checks run and print the exact checksum-verified installation command on
macOS and Linux or the matching Windows release location, keeping hooks
reproducible across a team. See [the local CLI notes](docs/local-cli.md).

Local execution is an early feedback gate, not proof of the GitHub environment.
Hosted actions, secrets, permissions, services, deployments, releases, and the
authoritative check for the exact pushed commit remain in GitHub Actions.

## Design direction

The stable core is deliberately small:

1. detect project ecosystems;
2. resolve native tools reproducibly;
3. execute independent checks concurrently;
4. normalize diagnostics and exit behavior;
5. integrate with CI through SARIF.

Future adapters can implement a documented plugin protocol. AI integrations
can consume the same normalized diagnostics through `--format agent` to explain
or propose fixes, without putting AI inside the deterministic checking path.

See [AI coding agents](apps/site/src/content/docs/ai-agents.md) for agent
detection and managed instructions. Tools can read the
[documentation index](https://quality.santi020k.com/llms.txt) or the
[complete Markdown guide](https://quality.santi020k.com/llms-full.txt).

For pull requests, the opt-in `actions/review` Action sends the diff, the names
of the repository's files at the PR head, and optional Quality SARIF findings to
OpenAI, Anthropic, or Gemini. Select a model, or run several providers side by
side, set token limits, and read each one's suggestions and usage in the job
summary or on the PR.
[Set up PR reviews](apps/site/src/content/docs/ai-agents.md#review-pull-requests)

## Develop the monorepo

The repository keeps the Rust CLI and its website/documentation together:

```text
quality/
├── crates/quality-cli/       # The `quality` crate and binary
├── crates/quality-cli-alias/ # The `quality-cli` crate, which installs the same binary
├── apps/site/                # Astro website and documentation
├── Cargo.toml                # Cargo workspace
├── pnpm-workspace.yaml
└── turbo.json
```

Install workspace dependencies and use the shared commands:

```bash
pnpm install
pnpm dev    # Start the documentation site
pnpm check  # Rust and web checks
pnpm test   # Automated tests plus the disposable playground workflow
pnpm build  # Release CLI and production site
pnpm run ci # Affected-only pipeline used by GitHub Actions
```

Cargo remains available directly for Rust-only work. Turborepo coordinates
Cargo and Astro, caches deterministic tasks, and scopes CI to affected projects.

## Try features in the playground

The repository includes a disposable playground with mock analyzers, so CLI
features can be exercised without installing Swift, Android, or JavaScript
tooling. It requires the same Rust, Git, and POSIX shell tools used for local
development:

```bash
pnpm playground:setup
pnpm playground -- doctor
pnpm playground -- check
pnpm playground -- fix
pnpm playground -- format --check
pnpm playground -- format
```

The first `check` and `format --check` intentionally fail to demonstrate
diagnostics. The sandbox is a standalone Git repository, so changed-file mode,
baselines, JSON output, and SARIF reports work as they would in a real project.
See [`playground/README.md`](playground/README.md) for the complete walkthrough.

Run `pnpm playground:verify` to create a temporary sandbox and verify the whole
playground workflow automatically.

## Find your next step

| Resource                                                                      | Use it for                                              |
| ----------------------------------------------------------------------------- | ------------------------------------------------------- |
| [Upgrade to Quality 6](https://quality.santi020k.com/upgrading-to-quality-6/) | Moving a repository from Quality 5.x to 6.0.            |
| [Upgrade to Quality 5](https://quality.santi020k.com/upgrading-to-quality-5/) | Moving a repository from Quality 4.x to 5.0.            |
| [Upgrade to Quality 4](https://quality.santi020k.com/upgrading-to-quality-4/) | Moving a repository from Quality 3.x to 4.0.            |
| [Releases](https://quality.santi020k.com/releases/)                           | Versioning, tagging, and publishing packages.           |
| [Deployments](https://quality.santi020k.com/deployments/)                     | Deploying only the apps that changed.                   |
| [Contributing](CONTRIBUTING.md)                                               | Contributor setup and validation workflow.              |
| [Security policy](SECURITY.md)                                                | Private vulnerability reporting and support boundaries. |

## Generated social images

The site uses `@santi020k/og` 2 to generate route cards and a manifest before
Astro builds. Social metadata reads the manifest's content-versioned WebP URLs so
copy, asset, renderer, or generator updates invalidate preview caches. Run
`pnpm --filter @quality/site build` to regenerate cards and audit the built site;
`pnpm check` also verifies that generated images remain current.

## License

MIT. See [LICENSE](LICENSE).

### This repository's policy

`pnpm check` runs the required Pawl task alongside Rust, Astro, spelling, Action and workflow checks. `pnpm lint` runs the JavaScript and documentation policy directly; `pnpm lint:fix` applies safe fixes. Pawl uses Biome with `@santi020k/pawl-policy`, zero warnings and no baseline. The task declares no inputs, so Quality runs it on every check, including changed-file runs, and never caches its result. See [the lint boundaries](docs/lint-policy.md) for the framework and generated-file contracts.
