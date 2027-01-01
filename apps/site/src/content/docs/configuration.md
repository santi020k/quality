---

title: Configuration
description: Configure built-in and external quality analyzers.
---

Configuration lives in `quality.yml` at the repository root.

`quality init --expanded` adds a YAML language-server comment that points compatible
editors to the published [`quality.yml` JSON Schema](/quality.schema.json).

```yaml
version: 1
output: pretty
baseline: .quality-baseline.json
tools:
  swiftlint:
    enabled: true
    required: true
  eslint:
    enabled: true
    required: true
```

`output` accepts `pretty`, `agent`, `editor`, `json`, `sarif`, or `github`.
Use `agent` for compact Markdown, `editor` for one diagnostic per line, and
`json` or `sarif` for complete machine-readable reports.

## Shared configuration

Use `extends` to load a trusted base policy before applying repository settings.
A profile controls automatic discovery independently.

```yaml
version: 1
extends: "@santi020k/way"
profile: recommended
```

Quality includes the [Way preset](https://github.com/santi020k/quality/blob/main/crates/quality-cli/templates/santi020k-v1.yml)
for the seven-tool stack. This name always uses the policy compiled into Quality,
even if the Way agent installer is present in `node_modules`. Quote the name because YAML reserves the leading `@`.
Use `"@santi020k/way@1"` to pin version 1. The aliases `santi020k`,
`santi020k@1` and `npm:@santi020k/way` still work in Quality 5. Quality 6
rejects them. Run `quality migrate --write` to
replace them with `"@santi020k/way@1"`. See
[Upgrade to Quality 6](/upgrading-to-quality-6/).
It requires Actionlint and Tilde, adds the Pawl task, validates commit messages
and checks whitespace before a pull. It leaves build order, release gates and
deployments to each repository. Use `quality stack check` to check required tools.

For your own policy, commit a YAML file such as `quality-presets/team.yml`
and use `extends: team` or `extends: ./quality-presets/team.yml`. Review the
file as executable code. Quality loads one base locally and rejects nested
inheritance. Local keys override matching keys recursively. Lists such as
`steps`, `args` and `stack.required` replace the entire inherited list.
An empty mapping keeps inherited keys.

### Share a preset through an npm package

A team can put a `quality.yml` at the root of a package. For example, the
package manifest can include only the policy in its published files.

```json
{
  "name": "@team/quality-preset",
  "version": "1.0.0",
  "files": ["quality.yml"]
}
```

Start with a standalone policy. Leave `extends` out of the package and keep
`deploy` in the consuming repository so Git can compare deployment settings
at each revision.

```yaml
version: 1
tools:
  eslint:
    enabled: true
    required: true
```

Review the package's commands and hooks before adopting it. Replace the example
name with your own, install it at the repository root and commit the lockfile.

```sh
pnpm add -D @team/quality-preset
```

In the consuming repository's `quality.yml`, choose that package as the base.

```yaml
version: 1
extends: "@team/quality-preset"
```

Quote scoped names in YAML. Both `"@team/quality-preset"` and
`"npm:@team/quality-preset"` read `node_modules/@team/quality-preset/quality.yml`.
Quality reserves `@santi020k/way` for its bundled policy, even with the prefix.
The prefixed form `npm:@santi020k/way` is one of the old aliases that Quality 6
rejects.

Use `npm:team-preset` for an unscoped package. A bare `team-preset` selects
`quality-presets/team-preset.yml` in the repository. Paths ending in `.yml`
or `.yaml` stay local, so keep `npm:` for packages with those endings.

Use the package manager to select the version. Quality never downloads a preset or imports JavaScript.
Install locked dependencies before running Quality in CI. Missing packages fail
the check. A pnpm package link must resolve inside the root `node_modules`,
and the YAML file itself must be a regular file of at most 1 MiB.

Run `quality config show --format json` to inspect `extends.source` and the
merged settings. Quality includes the installed file in task cache keys and
reconsiders filtered checks when root files such as `package.json`, lockfiles or
toolchain version files change.

### Preview a migration

```sh
quality config show
quality config simplify --extends @santi020k/way@1
```

Run these commands against the original file. The second prints a proposed
`quality.yml` only if the resulting policy is equivalent. It never edits your
file. Review comments and formatting separately, then compare `quality config show`
and `quality check --full --dry-run` before and after applying the preview.
Run `quality config simplify` again to remove redundant overrides.
Changing the profile can add or remove automatic checks, so review that change separately.

## Compact workflows

Run `quality config simplify --compact` to preview shorter YAML. Add
`--extends @santi020k/way@1` to try the shared policy in the same preview.
Quality expands the result and compares it with your current policy before
printing anything to standard output. The command never edits the file.
Compact output keeps header comments only. Copy over any explanations you need.

```yaml
version: 1
tools:
  actionlint: required
  astro-check: { check: false, reason: The verify task runs it. }
tasks:
  verify: [pnpm, run, verify]
  auto-cargo-test: { enabled: false, reason: CI runs the Rust tests. }
hooks:
  pre-commit:
    - uses: pawl-changed
  commit-msg:
    - uses: commit-check
  pre-pull:
    - uses: whitespace-check
  pre-push:
    - uses: frozen-lockfile
    - [pnpm, run, verify]
release:
  packages:
    web:
      version: package.json
      sync: [apps/web/package.json]
  after_version:
    - [pnpm, install, --lockfile-only]
deploy:
  targets:
    web:
      package: "@example/web"
      worker: apps/web
      revision_file: apps/web/dist/release.json
      revision_url: https://example.com/release.json
      check: [/, /docs/]
```

- Write a task or a hook, release or deployment step as a list of strings.
  The first word names the executable. Quality passes the remaining strings
  literally, without a shell. Quote numbers and booleans. Each step needs its
  own list, even for a single command like `- [make]`.
- Use `run: [pnpm, run, verify]` alongside settings like `env`, `parser` or
  `working_directory`. The expanded `command` and `args` form also works.
  Both list forms replace inherited arguments, even when the list contains
  only the executable.
- Disable a task with `{ enabled: false, reason: … }`. This keeps other
  settings inherited from a preset. The `off` shorthand needs a reason from the preset.
- `required` enables a tool and requires it. The `reported` shorthand for `check: false`
  also needs a reason from the preset.
- `pawl-changed` runs Pawl on changed files and reads its JSON diagnostics.
  `commit-check` passes Git’s message file to `quality commit check`.
  `whitespace-check` runs `git diff --check HEAD --` before a pull.
  Set `name`, `working_directory` or other overrides beside `uses`.
- A hook may list its steps directly. Keep the `steps` key when the hook
  has other settings, such as `expose_push_range`.
- A version or sync path means `{file: path}`. Consecutive sync entries can
  share a rule, as in `{files: [README.md, guide.md], replace_all: "v{version}"}`.
- Group related paths on one line in release package `paths`, deploy `shared`
  and `ignore`, or target `inputs`. Quality reads each group in order. Use one
  level of nonempty groups and keep individual paths wherever useful.
- `worker` runs `wrangler deploy`. `open_next` runs
  `pnpm exec opennextjs-cloudflare build` followed by
  `pnpm exec opennextjs-cloudflare deploy`. Set either to `true` for the
  repository root or give it a directory. Use explicit `steps` for custom
  commands, arguments or environment variables.
- A target-level `revision_url` checks the revision marker. Add `check: [/, /docs/]`
  to check paths on the same host. Use a full HTTPS URL with a path for the marker.
- In a `check` mapping, `origin` prefixes every check path, including `revision_url`. Use full HTTPS URLs
  without an origin when checks span multiple hosts.

## Profiles and automatic checks

The root `profile` key turns on defaults that Quality resolves in memory each
run. It accepts `minimal`, `recommended`, or `strict`.

```yaml
version: 1
profile: recommended
```

- Without a `profile`, Quality uses `recommended`. This includes an existing
  `quality.yml` without the key, and `profile: null`, which also replaces a
  profile inherited through `extends`. Run `quality migrate` to preview what an older
  file gains, and `quality init --upgrade --write` to record the profile.
- `recommended` and `strict` add automatic checks. Set `profile: minimal` to
  opt out of all of them, with a `profile_reason` that says why. Quality
  rejects `profile: minimal` without one and `profile_reason` with another
  profile. `quality init --profile minimal` writes a reason you can edit.
- When Pawl manages the JavaScript, every profile adds a `pawl` task unless a
  configured task already runs Pawl.

Automatic checks run code from the repository. Use them only in repositories
you trust, and preview them first with `quality check --dry-run`.

### What Quality discovers

| Source                                                                                   | Task IDs                                                               | Command                                              |
| ---------------------------------------------------------------------------------------- | ---------------------------------------------------------------------- | ---------------------------------------------------- |
| Root `package.json` scripts                                                              | `auto-check`, `auto-typecheck`, `auto-lint`, `auto-test`, `auto-build` | `<manager> run <script>`                             |
| Workspace package scripts, when the root lacks that script                               | `auto-test-packages-app` and similar                                   | the same command in the package directory            |
| `Cargo.toml`                                                                             | `auto-cargo-test`, `auto-cargo-build`                                  | `cargo test --workspace`, `cargo build --workspace`  |
| TypeScript and a root `tsconfig.json` without a type-check script in a non-Astro project | `auto-typecheck`                                                       | local `tsc --noEmit`                                 |
| `@santi020k/astro-doctor` dependency                                                     | `astro-doctor`                                                         | local Astro Doctor                                   |
| `pytest.ini` or pytest configuration in `pyproject.toml`                                 | `auto-pytest`                                                          | `python3 -m pytest` (`python` on Windows)            |
| `go.mod`                                                                                 | `auto-go-vet`, `auto-go-test`, `auto-go-build`                         | `go vet ./...`, `go test ./...`, `go build ./...`    |
| `Package.swift`                                                                          | `auto-swift-build`, `auto-swift-test`                                  | `swift build`, and `swift test` when `Tests/` exists |
| A `stack` section in `quality.yml`                                                       | `auto-stack`                                                           | `quality stack check`                                |
| A `release` section in `quality.yml`                                                     | `auto-release`                                                         | `quality release sync --check`                       |

With no configured tasks, Quality looks for `verify:quality`, `verify`, `validate`, or `check` first.
Script names are `typecheck`, `type-check`, `check:types`, or `types:check` for
type checks, `lint` for linting, `test`, `test:unit`, or `tests` for tests, and
`build` for builds. The package manager comes from `packageManager` or the
lockfile, with npm as the fallback. Test tasks run with `CI=true` so runners
such as Vitest and Jest exit after one run. On a `release/*` branch,
`auto-release` runs `quality release check` instead.

Quality skips a script if it meets one of these conditions.

- It only prints a placeholder, such as npm's `no test specified`
- It watches for changes, starts a server, or uses a recognized fix, publish, or deploy command.
- It runs Quality itself, directly or through other scripts
- It lints with a tool that Quality already checks through an adapter, such as
  ESLint, Biome, or Prettier
- It repeats a command that an enabled task already runs

A task ID that `quality.yml` already names keeps its settings. Override a
discovered check by declaring its ID, or turn it off with a reason as shown below.

```yaml
tasks:
  auto-build:
    enabled: false
    reason: The deploy job builds the site.
```

Every task or tool with `enabled: false` or `required: false`, and every
built-in tool with `check: false`, needs a `reason` that is not blank. Tasks
have no `check` key. A `reason` without one of these exceptions is an error.
The `off` and `reported` shorthands work only when the policy inherits
a reason through `extends`. The CLI checks the merged policy.
Check reports list each disabled check with its reason.

### Scope

Browser tests and audits are conditional when the root `package.json` declares these scripts.
Quality uses the first available script in each group.

- `auto-browser` runs `test:browser`, `test:site`, or `test:e2e` after discovered builds.
  It watches common UI files, components, public assets, browser tests, framework
  configuration and web sources in `src/` and `apps/*/src/`.
- `auto-audit` runs `check:security` or `audit:deps` for JavaScript manifests,
  lockfiles, dependency patches and package manager settings.
- `auto-cargo-audit` runs `check:rust-security` or `audit:rust` for Cargo manifests,
  lockfiles and Cargo configuration.

These scripts can require a local browser or network access. Quality includes staged,
unstaged, deleted and untracked files. It uses an explicit `--changed` base, the
local task branch's recorded start commit or the feature branch comparison below.
Otherwise it compares with `HEAD`. In CI without an explicit base, with missing
history or with `--full`, all three run. Use `--quick` to skip them or
`--only auto-browser` to force browser tests and their builds.

Other discovered tasks always run in changed-file mode.
With the `recommended` profile, `quality check` uses the following scope rules.

- On a feature branch, it compares with the local `origin/HEAD` ref. Quality
  never fetches or guesses a branch name.
- It checks the full project in CI, on `release/*` branches, on the default
  branch, without an `origin/HEAD` ref, or when the comparison finds no changed
  files.
- `--quick` checks uncommitted changes against `HEAD` and skips discovered
  tasks.
- `--full` checks the entire project.

`strict` checks the full project unless `--quick` or `--changed` is given.
`--quick` and `profile: minimal` skip discovery entirely.

When the repository has [`quality-impact.json`](https://github.com/santi020k/quality/blob/main/docs/impact-pipelines.md), a regular
`quality check` also plans which CI nodes your change affects, including
uncommitted edits. The plan appears in the report. Quality runs none of its
commands.

### Default hooks

By default, `quality hooks install` adds these two hooks for a `quality.yml`.
An existing policy that lists its own hooks and omits `profile` keeps exactly
those events. Quality installs hooks only when you run that command or
`quality init --setup`.

```yaml
hooks:
  pre-commit:
    steps:
      - command: quality
        args: [check, --quick]
  pre-push:
    steps:
      - command: quality
        args: [check, --full]
```

The default pre-commit hook selects staged paths and reads their working-tree contents. On the first commit, it falls back to the full quick check.

Quality also adds the hooks it detects, such as a `commit-msg` check for
commitlint or Commitprompt and a Pawl `pre-commit` step. A detected hook takes
the place of the default for its event. A repository without `quality.yml` gets
default hooks only if it has `.github/workflows/quality.yml`.

### Limits

- Rust, Go, and Swift packages are found only at the repository root.
- Workspace discovery reads pnpm or package.json patterns. Root scripts take precedence over member scripts of the same kind.
- Script detection is heuristic. Review wrappers and lifecycle scripts before running them.

## Tool settings

Each built-in adapter accepts:

- `enabled`: include or exclude the tool
- `reason`: why the tool is off, unchecked or optional, required with
  `enabled: false`, `check: false` or `required: false`
- `check`: participate in `quality check`; set false to retain format and fix operations
- `required`: fail if its executable is unavailable
- `command`: override executable resolution
- `working_directory`: run from a repository-relative workspace directory
- `check_args`: replace arguments for checks
- `format_args`: replace formatting arguments
- `fix_args`: replace fix arguments
- `timeout_seconds`: stop an invocation that exceeds this duration

Set `required: false`, with a `reason`, when a tool is useful locally but should not make every environment fail.

## Repository-local commands

Relative commands resolve from the adapter's working directory:

```yaml
tools:
  detekt:
    enabled: true
    required: true
    working_directory: apps/android
    command: ./gradlew
    check_args: [detekt]
```

JavaScript adapters and Tilde automatically prefer executables under `node_modules/.bin`. Android Lint locates nested Gradle wrappers automatically.

## Repository tasks

Use `tasks` for canonical project gates that should participate in `quality
check` without pretending to be a file-oriented formatter:

```yaml
tasks:
  typecheck:
    name: TypeScript
    command: pnpm
    args: [run, typecheck]
    extensions: [ts, tsx, astro]
    config_files: [package.json, tsconfig.json, pnpm-lock.yaml]
```

Tasks run concurrently with built-in adapters. Set
`working_directory` for a workspace-specific command. In changed-file mode,
`extensions`, `config_files`, and `inputs` each give Quality a reason to select
the task. A task with none of these filters stays selected on every run.

Tasks also replace the Quality 4 `custom` section for external analyzers. Run
`quality migrate --write` to convert existing entries. Quality 5 still reads
`custom`, and Quality 6 rejects it. Besides `args` for
`quality check`, a task accepts:

- `enabled`: set to `false` with a `reason` to keep the task in `quality.yml`
  without running it. `required: false` also needs a `reason`.
- `file_mode`: `project` runs the command as configured. `append`
  adds the selected source paths to the arguments, so a changed-file run passes
  only the files that changed. Both modes require a matching source extension when
  `extensions` is set. Omit `file_mode` for a project task that also runs when
  there are no matching files on a full check.
- `format_args`: arguments for `quality format`. Without them, the task does not
  format.
- `format_check_args` supplies the arguments for `quality format --check`.
- `fix_args` supplies the arguments for `quality fix`. When omitted, the task uses
  `format_args` if available.

```yaml
tasks:
  acme-lint:
    name: ACME Lint
    command: ./tools/acme-lint
    args: [scan]
    extensions: [swift, kt]
    config_files: [.acme-lint.yml]
    file_mode: append
    format_args: [format]
    fix_args: [fix]
    parser: generic
```

Tasks also accept `timeout_seconds`. In noninteractive Unix
runs, a timeout stops the analyzer and descendants in its isolated process group.
On Windows, timeout cleanup stops the process tree. Deliberately detached
processes are outside these boundaries. Unix analyzers that inherit terminal
input keep the caller's group so prompts remain usable; their timeout stops the
direct child only. Output collection is bounded even when another process keeps
an inherited pipe open. If tree cleanup fails, the report includes recovery
guidance and the check remains failed.

Each analyzer keeps at most `--max-output-bytes` of output, 1 MiB by default. A
structured report cut short cannot be parsed, so a task whose
report grows with the repository can set `max_output_bytes` to the bytes it
needs. Quality keeps the larger of that and `--max-output-bytes`. The setting
needs Quality 4.1 or later. As a guide, `santi-og audit --json` prints about 1 to
2 KB per page, so 1 MiB covers several hundred pages, and `--compact` makes the
report much smaller:

```yaml
tasks:
  og-audit:
    command: pnpm
    args: [--silent, exec, santi-og, audit, --json]
    parser: santi-og-json
    max_output_bytes: 4194304 # 4 MiB
```

Set `env` to give a task's command environment variables, instead of running it through
`env` or `sh -c`. Values are used as written, without expanding other variables. Quality
runs tasks with `NO_COLOR=1`; a task can override it, for example where `turbo.json` lists
`NO_COLOR` in `globalEnv` and the hash would otherwise differ from a run outside Quality.
Environment values are part of the task's cache key.

```yaml
tasks:
  brew-style:
    command: brew
    args: [style, Casks]
    env:
      HOMEBREW_DEVELOPER: "1"
      HOMEBREW_NO_AUTO_UPDATE: "1"
```

### Order, inputs, and the result cache

A gate split into several tasks runs them in parallel. Declare `depends_on` when
one task needs another's output, and `inputs` to let an unchanged task reuse its
last pass:

```yaml
tasks:
  lint:
    command: pnpm
    args: [run, lint]
    inputs: [src/, eslint.config.js]
  build:
    command: pnpm
    args: [run, build]
    inputs: [src/, tsconfig.json]
  test:
    command: pnpm
    args: [run, test]
    depends_on: [build]
    inputs: [src/, tests/]
cache:
  directory: .quality/cache
```

- `depends_on` lists other tasks. A task starts only after each of them passed.
  When one fails, is missing, or was itself skipped, the dependent is reported as
  skipped and the run fails: a gate that did not run cannot pass. A failure whose
  findings the baseline suppresses counts as passed. Cycles, unknown
  IDs, and self-references are rejected when the configuration loads. `--only`
  and `--exclude` limit the tasks available for dependency ordering.
- A task ID cannot be a built-in adapter's ID, such as `knip`, unless
  `tools.<id>.enabled: false` turns the adapter off. The task then replaces it,
  which keeps `--only knip` and baseline entries working when a project runs the
  tool its own way.
- `inputs` are repository-relative files, directories, or glob patterns
  (`src/**/*.ts`), resolved from the repository root. Git lists them, so ignored
  build output never counts. Deleted and new files change the result.
- `quality check --changed` selects a task when a path matches any of its
  filters. A change to `quality.yml` selects all tasks. A change to a dependency
  or runtime pin listed below selects tasks with `inputs` that use that pin.
  Quality also selects tasks that depend on the affected tasks, then includes
  the prerequisites needed to run them. In the example, changing `tsconfig.json`
  selects both `build` and `test`.
- If a declared input, configuration file, or pin is a tracked symlink,
  `--changed` checks for edits to its target inside the project and for removed
  or replaced links. A directory link can select tasks reading files below it.
- Task `inputs` with `quality check --changed` are the way to skip unaffected
  checks, locally and in CI. Use `quality impact` only when CI must prove which
  commands ran for a commit, with a plan that `quality impact verify` checks; it
  reads its own `quality-impact.json`, so the two lists must agree. Most projects
  need only task `inputs`.
- A task **without `inputs` is never cached**. Set `cache: false` to run a task
  every time it is selected. Its changed-file filters still apply.
- A task whose `args` select files from Git state with `--changed`,
  `--changed=<base>`, `--since <ref>`, `--since=<ref>` or `--staged` is never
  cached, even with `cache: true`. Set `cache: false` when a package script or
  shell wrapper makes that choice internally.
- Reports distinguish `unchanged` (outside the selected changes), `cached`
  (a previous pass with identical inputs), and `skipped` (for example, a
  prerequisite failed).

The cache key combines the contents of `quality.yml` and the declared inputs, the task's command,
arguments, directory, and `config_files`, the keys of the tasks it depends on,
the Quality version, the operating system and architecture, and every
`package.json`, lockfile, and runtime pin (`.node-version`, `.nvmrc`,
`.tool-versions`, `rust-toolchain*`, `turbo.json`) at the repository root or in
the task's directory. Set `QUALITY_CACHE_SALT` for anything else that changes
results, such as a runtime version chosen by CI. Quality stores clean passes
with zero diagnostics and complete output. It reuses cached passes for tasks
linked by dependencies only when every task in the group has a hit. If one task
must run, the group runs so each check sees the files its dependencies produce.

Results are small JSON files under `.quality/cache`; `cache.directory` or the
`QUALITY_CACHE_DIR` environment variable moves it, and `cache.enabled: false`
or `quality check --no-cache` turns reuse off. Quality writes a `.gitignore`
when it creates the cache directory. For an existing directory, add the cache
path to the repository's `.gitignore` to keep cache files out of `git status`. Every
distinct combination of inputs adds one entry, so a long-lived directory grows:
`quality cache prune` removes results unused for 30 days and keeps at most the
5000 most recently used. `quality cache clear` removes recognized task records and
owned ESLint and Tilde cache files; legacy or unknown files remain untouched. The cache
requires a Git work tree; elsewhere tasks simply run. Tasks run without result
caching when their working directory goes through a symlink, or when inputs
are symlinks or fall under linked directories or submodules. Git does not
list the contents of those paths from the parent work
tree. Quality checks declared paths and directories around Git-listed inputs
for links. Leave caching off for tasks that depend on ignored files or links
inside ignored directories. Quality hashes inputs before and after each executing
task and saves a pass only when both hashes match.

### ESLint's file cache is opt-in

Quality does not pass cache flags to ESLint unless you ask for them:

```yaml
tools:
  eslint:
    cache: true
```

With that setting the adapter adds
`--cache --cache-location .quality/cache/eslint/ --cache-strategy content` to
checks and fixes. It stays off when `check_args` or `fix_args` are customized,
when `cache.enabled` is `false`, and for `quality check --no-cache`.

**Do not enable it with type-aware linting.** ESLint caches each file by that
file's own contents. A rule that reads other files can therefore report a stale
pass: change a type in `a.ts`, and an unchanged `b.ts` that now misuses it is
served from cache as clean. This applies to typescript-eslint's typed rules
(`projectService` or `parserOptions.project`, `strictTypeChecked`,
`recommendedTypeChecked`) and to cross-file rules such as `import/no-cycle` or
`import/no-unresolved`.

It is safe to enable only when every rule decides a file from that file alone,
for example a purely syntactic configuration with no typed rules and no import
resolution. When in doubt, leave it off: a slower correct lint beats a fast
stale one.

### Tilde's file cache is on

Quality runs [Tilde](/adapters/#tilde) with
`--cache-location .quality/cache/tilde/`, so a check reads again only the files
that changed since the last one. Unlike ESLint's, this cache cannot hide a
finding: Tilde keys each file by its text, `tilde.toml` and its word lists, and
its own release, and reports the same findings with or without it. It stays off
when `check_args` are customized, when `cache.enabled` is `false`, and for
`quality check --no-cache`. It needs Tilde 1.1 or later; with an older Tilde,
which does not know the option, turn it off:

```yaml
tools:
  tilde:
    cache: false
```

### Split an imported gate

`quality init` and presets split a serial gate when each step calls an existing
package script. Each task runs that script intact in its original order. Gates
with direct commands keep their package-script environment in one
`repository-check` task. Use `quality tasks import` to preview an explicit
split or relax the order of a gate that `init` already split:

```sh
quality tasks import --dry-run          # print the plan and the resulting tasks
quality tasks import --dry-run --format json # the same plan as JSON
quality tasks import verify             # write quality.yml
quality tasks import verify --independent-known
quality tasks import verify --independent docs,spell
```

It accepts a script that is a pure `&&` chain, or a `run-s`, `run-p`, or
`npm-run-all [-s|-p]` list, and follows `pnpm run <script>` steps into nested
chains. By default every step depends on the step before it, which is exactly
what `&&` does; `run-p` groups stay parallel. Nothing is reordered unless you
ask:

- `--independent ID` frees the named steps from the order.
- `--independent-known` frees only steps that resolve to a read-only check:
  ESLint, Oxlint, Biome, Stylelint, markdownlint, actionlint, or ShellCheck
  without a fix flag; `tsc`/`vue-tsc` with `--noEmit`; Prettier with `--check`;
  CSpell, codespell, typos, or tilde without a write flag; and Knip without `--fix`.
  Steps with output flags such as `--output-file` or `--reporter-file` keep
  their order so later steps can read the report. Builds, tests, and anything
  unrecognized also keep their order. A type check that
  needs declaration files produced by an earlier build still depends on it, so
  review the plan before using this flag.

Quality rejects imports that call back into the same `quality check` gate.
If a wrapper hides that call, Quality stops the task when it tries to run
itself again.

When you expand a nested script after `quality init`, review the replacements
with `--dry-run`. Use `--force` to replace the original wrapper with its steps
so they run only once. If you edited the generated chain or another task
depends on the wrapper, reconcile those tasks in `quality.yml` first.

Scripts that need a shell to mean the same thing (pipes, `||`, `;`, redirects,
globs, variables, `cd`, inline environment variables) are refused at the top
level and kept as one task when nested. A script with `pre`/`post` lifecycle
scripts is never inlined. Bare commands run through `pnpm exec` or `yarn exec`
so `node_modules/.bin` still resolves. Keep the gate whole if direct commands
rely on variables supplied by the package script, such as `npm_lifecycle_event`.
The import replaces the matching `repository-check` task, leaves `inputs` for
you to declare, and edits only the `tasks` block of `quality.yml`: replaced entries
are removed and the new tasks appended, so comments, key order, and formatting
everywhere else are kept. The edit is applied only when the result parses to
exactly the intended configuration. Layouts it cannot edit as text (a
flow-style `tasks: {...}`, quoted keys, tab indentation) are rewritten from the
parsed form instead, keeping the leading comment block, and the command says
so.

During initialization, a canonical root package script is imported when
available: as ordered tasks when it is a pure serial chain, otherwise as one
`repository-check` task. Detected analyzers receive `check: false`, with a
generated `reason`, so that script remains the source of truth without sacrificing `quality
format` or `quality fix`. If no composite script exists, `typecheck` or
`type-check` is imported separately and analyzers continue to check normally.

## Git hook steps

Hook behavior stays in version-controlled configuration:

```yaml
hooks:
  pre-push:
    steps:
      - name: Run local validation
        command: pnpm
        args: [run, pre-push]
        pass_hook_args: false
        covers: [pnpm run ci]
        parser: generic
```

`pass_hook_args` forwards arguments supplied by Git. `env` sets environment variables for the
step, as it does for tasks, such as `DEVELOPER_DIR` for a Swift build. `covers` lists exact
GitHub Actions `run:` commands that a broader wrapper intentionally includes;
it changes `quality ci plan` coverage only and never changes what is executed.
`parser` normalizes failed output with the same `generic`, `codespell`,
`eslint-json`, `github-annotations`, `swiftlint-json`, `ktlint-json`,
`santi-og-json`, `pawl-json`, `typos-json`, and `tilde-json` parsers available to repository tasks. The
command must emit the format selected by the parser. Commands under `covers` must be non-empty single lines. See
[Local CI and PR gates](/local-ci/) for execution and reporting behavior.

## Commit messages

[`quality commit check`](/commands/#quality-commit-check) starts from the rules of
`@commitlint/config-conventional`. The optional `commit` section changes them, in
[Commitlint's rule format](https://commitlint.js.org/reference/rules.html):

```yaml
commit:
  rules:
    type-enum: [2, always, [feat, fix, docs, chore, release]]
    scope-empty: [2, never]
    body-max-line-length: [0]
```

The first value is `0` to disable the rule, `1` to warn, or `2` to fail. Rules you
leave out keep their conventional setting.

Without a `commit` section, Quality reads the repository's Commitlint
configuration from `package.json`, `package.yaml`, `.commitlintrc`,
`.commitlintrc.json`, `.commitlintrc.yaml`, or `.commitlintrc.yml`. Keep the rules
there when Commitprompt or Commitlint also uses them, because those tools do not
read `quality.yml`. Setting rules in both places is an error.

Quality does not run JavaScript. A `commitlint.config.js` file, `plugins`,
`parserPreset`, `ignores`, the `references-empty` and `trailer-exists` rules, and
`extends` entries other than `@commitlint/config-conventional` stop the command
with exit code `2`, so a rule is never skipped silently. Move plain rules to
`.commitlintrc.json`, or validate with
[Commitprompt](https://commitprompt.santi020k.com).

## Releases

The optional `release` section configures [`quality release`](/releases/).
`quality release init` writes a first version of it.

```yaml
release:
  repository: owner/name
  checks: [ci.yml]
  packages:
    cli:
      version: packages/cli/package.json
      paths:
        - [packages/cli, crates/cli]
        - install.sh
      sync:
        - cargo_version: [Cargo.toml]
        - { files: [README.md, guide.md], replace_all: "cli@v{version}" }
      changelog: CHANGELOG.md
      tag: { name: "v{version}", title: "CLI {version}", major: true }
      npm: [packages/cli]
    site:
      version: apps/site/package.json
      changelog: apps/site/CHANGELOG.md
  after_version:
    - [pnpm, install, --lockfile-only]
```

| Setting          | Meaning                                                                                                |
| ---------------- | ------------------------------------------------------------------------------------------------------ |
| `workspace`      | Finds the packages of an npm or pnpm workspace. See [workspace packages](#workspace-packages).         |
| `packages`       | Names that change files use, each with the settings below. Required without `workspace`.               |
| `repository`     | GitHub `owner/name`. Links changelog entries to pull requests, and is the fallback publishing target.  |
| `changes`        | Directory for change files. Defaults to `.changeset`.                                                  |
| `fixed`          | Lists of packages that always release together with one version. Accepts globs such as `@scope/*`.     |
| `linked`         | Lists of packages that share one version when they are released. Accepts globs.                        |
| `checks`         | Workflow files to [start on the release branch](/releases/#run-checks-on-the-release-pull-request).    |
| `after_version`  | Commands that refresh lockfiles and generated files after versions change.                             |
| `before_publish` | Commands that run once before publishing, such as a build. Skipped when nothing needs to be published. |

Each package accepts:

| Setting          | Meaning                                                                                       |
| ---------------- | --------------------------------------------------------------------------------------------- |
| `version`        | The only source of the version. Required unless `workspace` finds the package.                |
| `sync`           | Other places that must carry the same version.                                                |
| `paths`          | Files and directories it owns for `status --since`. Defaults to the version file's directory. |
| `changelog`      | File that receives each version's notes. Required for a GitHub Release.                       |
| `tag`            | Git tag, ending in `{version}`. Without it, the package only gets a version.                  |
| `github_release` | Set to `false` to create only the tag.                                                        |
| `title`          | GitHub Release title. Defaults to the tag.                                                    |
| `major_tag`      | Set to `true` to keep a tag such as `v5` on the newest stable release.                        |
| `latest`         | Whether its releases become GitHub's latest. On by default when there is only one tag.        |
| `npm`            | Directories to publish to npm.                                                                |

Packages in one `fixed` list can use the same `tag`. They then share one GitHub
Release, so `title`, `github_release`, `major_tag`, and `latest` must match. Each
package keeps its own `changelog`.

### Workspace packages

`workspace: true` finds every public package with a name and a version. It reads
`pnpm-workspace.yaml` or the `workspaces` field, or uses the root `package.json` in
a repository with a single package. A pattern that starts with `!` excludes
packages. In `package.json`, a later entry can name an excluded package to include
it again. To change a default for all of them, use a mapping:

```yaml
release:
  workspace:
    ignore: ["@scope/playground"]
    tag: "{directory}-v{version}"
  packages:
    "@scope/cli":
      major_tag: true
    "@scope/internal":
      tag: false
      npm: []
```

| Setting          | Meaning                                                                                                               |
| ---------------- | --------------------------------------------------------------------------------------------------------------------- |
| `ignore`         | Names or globs of packages to leave alone.                                                                            |
| `private`        | Set to `true` to version private packages too. They never go to npm.                                                  |
| `tag`            | Tag for every package, or `false`. Accepts `{name}` and `{directory}`. Public packages default to `{name}@{version}`. |
| `title`          | GitHub Release title. Accepts the same placeholders.                                                                  |
| `changelog`      | Set to `false` to write no changelogs. GitHub Releases need them, so turn off `tag` or `github_release` too.          |
| `github_release` | Set to `false` to create only tags.                                                                                   |
| `major_tag`      | Set to `true` to keep a major tag for every package.                                                                  |

An entry in `packages` changes one package. Use `tag: false`, `changelog: false`, or
`npm: []` to turn a default off. Naming a private package includes it, and an entry
with its own `version` adds something that is not a workspace package.

With `workspace`, `after_version` defaults to updating the lockfile and
`before_publish` to the root `build` script. Set either one to replace its default,
or to `[]` for none.

When `npm` names a directory that the build creates, `before_publish` runs before
Quality reads it. A dry run never builds, so build first to preview such a package.

`version` and `sync` entries read a JSON `pointer`, `/version` by default, or a
regular expression in `pattern` for other files. Write `{version}`, or one
capture group, where the version is. A pattern must match once unless `every` is
set, and `^` and `$` match at line boundaries. Only the version's own characters
change, so formatting is kept.

A package can group its tag settings under `tag`. Use `name` for the tag template
and optionally include `title` and `major`. With this form, omit the package-level
`title` and `major_tag`.

In `sync`, `files: [package.json, apps/web/package.json]` updates both JSON versions.
Use `cargo_version` for files with exactly one line matching `^version = "{version}"$`.
Keep an explicit pattern for other formats or multiple version lines.

In `sync`, `replace_all` combines `pattern` and `every: true`. Each file must
have a match. Use it with either `file` or `files`, and leave out `pointer`,
`pattern` and `every`.

Quality 3 rejects this section as an unknown key. Update `.quality-version`, CI,
and local installations before you add it.

## Deployments

The optional `deploy` section configures [`quality deploy`](/deployments/).

```yaml
deploy:
  shared: [brand]
  ignore:
    - ["**/*.test.ts", "**/*.spec.ts"]
    - docs
  targets:
    api:
      package: "@app/api"
      worker: apps/api
    web:
      package: "@app/web"
      inputs: [content]
      after: [api]
```

| Setting   | Meaning                                                                              |
| --------- | ------------------------------------------------------------------------------------ |
| `targets` | Everything that can be deployed on its own, by ID.                                   |
| `shared`  | Paths that affect every target, beyond the manifests, lockfiles, and Turbo settings. |
| `ignore`  | Paths that never cause a deployment, even inside a package or when Turbo lists them. |

A target needs a `package`, or `inputs` and `steps`:

| Target setting         | Meaning                                                                                                               |
| ---------------------- | --------------------------------------------------------------------------------------------------------------------- |
| `package`              | Workspace package to deploy. Its files and those of the workspace packages it depends on are inputs.                  |
| `inputs`               | More paths that the target is made from.                                                                              |
| `after`                | Targets that go first when both are deployed in one run. It does not select them.                                     |
| `build`                | Turbo task that builds the package. Defaults to `build` when `turbo.json` defines it. Use `false` if the steps build. |
| `steps`                | Commands to run in order. Defaults to the package's `deploy` script.                                                  |
| `revision_file`        | Repository-relative JSON file that receives the deployed commit before publishing. Its folder must already exist.     |
| `external_revision`    | Set to `true` when a platform or custom command supplies the checked revision instead of `revision_file`.             |
| `revision_before_step` | One-based step that `revision_file` is written before. Defaults to `1`, right after the shared build.                 |
| `check`                | `urls` that must respond in production, and a `revision_url` that must show the deployed commit. Use either or both.  |

A revision URL in either form requires either `revision_file` or `external_revision: true`.
Use [the migration guide](/deployments/#migrate-revision-checks-to-quality-5) to convert old shell steps.

Paths are repository-relative files, directories, or glob patterns. A step has a
`command`, and optionally `args`, a `name`, and a `working_directory`. It runs without a
shell and finds tools in `node_modules/.bin` first.

Quality 3 rejects this section as an unknown key. Update `.quality-version`, CI,
and local installations before you add it.

## Validation

Unknown keys are rejected instead of silently ignored. Common typos include a suggestion so configuration mistakes fail early and clearly.

## Check generated files after a build

Declare exact paths from the repository root. Quality matches each `requires_files`
entry to the task that declares it in `outputs` and adds the dependency. A built-in
tool can also name a task directly with `depends_on`.

```yaml
tasks:
  build:
    command: pnpm
    args: [run, build]
    outputs: [apps/docs/dist/index.html, apps/docs/.og-cache.json]
tools:
  santi-og:
    working_directory: apps/docs
    depends_on: [build]
    requires_files: [apps/docs/.og-cache.json]
```

Run `quality check --dry-run --format json` to see the graph and any
`missing_files` before the build. A missing file invalidates a cached pass.
Quality checks each output after the build and each requirement before the
consumer starts. Use `inputs` to track content changes. A file's presence alone
does not establish freshness. With `--only`, explicitly include the build or
prepare its outputs first. Formatting and fixes do not start build tasks.

## Control diagnostics and worker counts

`check`, `format` and `fix` show and fail on warnings and errors by default:
`--report-level` and `--fail-level` both default to `warning`. A diagnostic at or
above `--fail-level` fails the run even when its analyzer exits successfully.
Set `--fail-level error` to show warnings without failing on them.

`quality check --strict --require-checks` also includes information
diagnostics, and fails for visible warnings, hints, missing analyzers, skipped
checks and truncated output. The summary separates baselined findings from
unchanged tasks. Use a structured parser for tools that otherwise print prose.

Quality 5 shares worker slots between concurrent checks and other Quality
runs on the same machine. The default budget comes from available processors.
Use `QUALITY_MACHINE_JOBS` to set the pool size and `QUALITY_JOB_BUDGET` to
cap one run. Nested checks inherit their parent's share. If every slot is
busy, a check can start with one worker to avoid blocking another check.

`quality check --jobs 2 --job-budget 6` allows two analyzers and gives each up
to three workers through `CARGO_BUILD_JOBS`, `TURBO_CONCURRENCY` and
`VITEST_MAX_WORKERS`. Stricter caller and task limits win. These are requests
to nested tools. Their own command-line overrides and other process pools may
still consume additional resources. The GitHub Action accepts `strict: "true"`
and `job-budget: "6"`. Strict mode replaces the Action's severity thresholds.

## Generate a readiness policy

Run `quality ci readiness --workflow .github/workflows/ci.yml` to preview a
policy. Review the notes for conditional jobs and names that depend on runtime
values. Add `--write` to save the policy to `quality-readiness.json`.
See [readiness generation](https://github.com/santi020k/quality/blob/main/docs/readiness-generation.md)
for multiple workflows and the limits of static analysis.

## Diagnose intermittent failures

Run `quality ci flaky --history history.json` on the samples from release
validation. A test reporter can include `cause` in its JSON lines to identify
an assertion failure, timeout or resource shortage. Quality records its own
command timeouts automatically. An infrastructure failure still fails validation.
See [worker budgets and failure causes](https://github.com/santi020k/quality/blob/main/docs/resource-budgets.md)
for examples.
