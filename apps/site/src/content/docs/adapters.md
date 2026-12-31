---

title: Built-in and custom adapters
description: Supported analyzers and the extension model for additional tools.
---

## Built-in adapters

| Ecosystem             | Analyzer        | Check | Format or fix  |
| --------------------- | --------------- | :---: | :------------: |
| Rust                  | Cargo fmt       |   ✓   |     format     |
| Rust                  | Clippy          |   ✓   |       —        |
| Swift                 | SwiftLint       |   ✓   |      fix       |
| Swift                 | SwiftFormat     |   ✓   |     format     |
| Android               | Android Lint    |   ✓   |       —        |
| Kotlin                | detekt          |   ✓   |       —        |
| Kotlin                | ktlint          |   ✓   |     format     |
| JavaScript/TypeScript | ESLint          |   ✓   |      fix       |
| JavaScript/TypeScript | Biome           |   ✓   | format and fix |
| JavaScript/TypeScript | Oxlint          |   ✓   |      fix       |
| Astro                 | Astro Check     |   ✓   |       —        |
| JavaScript/TypeScript | Prettier        |   ✓   |     format     |
| Content               | Tilde           |   ✓   |       —        |
| Content               | CSpell          |   ✓   |       —        |
| Content               | Codespell       |   ✓   |      fix       |
| Content               | Typos           |   ✓   |      fix       |
| JavaScript/TypeScript | Knip            |   ✓   |       —        |
| GitHub Actions        | Actionlint      |   ✓   |       —        |
| Web metadata          | `@santi020k/og` |   ✓   |       —        |

Cargo workspaces, Astro applications, Swift packages, Xcode projects, and
Android Gradle wrappers are located independently. In a monorepo, each adapter
runs from the workspace it belongs to and diagnostics remain relative to the
repository root.

The default Knip adapter requires **Knip 5.64.0 or later**. It runs
`knip --reporter github-actions --no-progress` so Quality can read each finding's file,
position, severity, and issue type, such as `knip/unused-dependencies`, for baselines.

Quality 5 stops checking `node_modules` for older Knip versions. If you relied on Quality 4
running plain `knip`, upgrade Knip before switching to Quality 5. Custom `check_args` under
`tools.knip` still replace the default arguments. Setting `check_args: []` runs plain
`knip` but loses the structured findings needed for baselines.

Actionlint runs in every repository with a workflow in `.github/workflows`. Found that way,
it is optional: it checks the workflows where actionlint is installed, and a machine without it
shows it as missing without failing. An actionlint configuration file, or a workflow that runs
actionlint, makes it required, as does `required: true` under `tools.actionlint`.

The `santi-og` adapter is enabled when a workspace declares
`@santi020k/og` and configures it: with `og.config.mjs`, `og.config.js`,
`og.config.ts`, `scripts/og.config.mjs`, `scripts/generate-og-images.mjs`, or a
`santi-og` key in `package.json`. A workspace that only imports the library, for
example its Astro integration with inline options, is left alone. For a
configuration under another name, enable the adapter and pass its path:
`tools.santi-og: { enabled: true, working_directory: apps/web, check_args: [check,
--config, og.cards.mjs, --json] }`. It runs `santi-og check --json`, converts every missing or
stale generated asset into a normalized diagnostic, and leaves regeneration to
the explicit `santi-og generate` command. In changed-file mode, any change in
that workspace triggers the package's fast, content-aware integrity check. Run
only this adapter with `quality check --only santi-og`; see the
[`@santi020k/og` package guide](https://og.santi020k.com/docs/) for generation,
caching, and built-site auditing.

`santi-og audit` checks the built site, so it is not part of the adapter. To include its
findings in a Quality report, add a task that uses the `santi-og-json` parser:

```yaml
version: 1
tasks:
  og-audit:
    name: Social image and metadata audit
    command: pnpm
    args: [--silent, exec, santi-og, audit, --config, og.audit.config.mjs, --json]
    required: true
    parser: santi-og-json
```

Each finding keeps its severity and audit code, and names the route. Build the site first,
then run `quality check --only og-audit`. Use `quality check --exclude og-audit` for checks
that run before the build.

The JSON report lists every page, so a large site can print more than the 1 MiB of output
that Quality keeps by default; a report cut short cannot be read. A site of about 1,000 pages
prints around 1.7 MB. Set `max_output_bytes` on the task, such as `4194304` for 4 MiB.

`santi-og inspect` fetches deployed pages, so its results depend on the network and the live
site. The same parser reads it:

```yaml
version: 1
tasks:
  og-inspect:
    name: Deployed metadata inspection
    command: pnpm
    args: [--silent, exec, santi-og, inspect, https://example.com, --sitemap, --json]
    required: true
    parser: santi-og-json
```

Each check that does not pass becomes a finding with its inspection code, prefixed with the page
URL. With `--sitemap`, checks that compare pages, such as repeated titles, are reported too, and a
page that could not be fetched is an `inspection-failed` error. A deployed page is not a repository
file, so baselines do not record these findings. Run `quality check --only og-inspect` after a
deployment, and exclude the task from checks that run before one.

The parser reads every `@santi020k/og` release that prints these reports. From 2.0, each report
names its command.

## Choosing a JavaScript linter and formatter

Use [Pawl](https://pawl.santi020k.com) for a new project. It lints and formats with one
standard, the [JavaScript presets](/presets/#javascript-and-typescript) set it up, and
[Pawl integration](#pawl-integration) shows its task. It replaces
[ESLint Config](https://eslint.santi020k.com) and its `@santi020k/eslint-config-*`
packages. To move a project, [migrate its ESLint rules](https://pawl.santi020k.com/guide/migrate/)
with `npx @santi020k/pawl migrate`.

The adapters below serve projects that keep another setup.

ESLint, Prettier, Biome, and Oxlint are detected independently from
dependencies, package scripts, and configuration files such as `biome.json`,
`biome.jsonc`, `.oxlintrc.json`, or `oxlint.config.ts`. Each adapter prefers the
workspace's `node_modules/.bin` executable and reports through its native
GitHub annotation format.

- `biome` runs `biome check` for linting, formatting, and import sorting;
  `quality format` and `quality fix` use `biome format --write` and
  `biome check --write`. `quality format --check` runs `biome format` without
  linting; when `format_args` is customized, it reuses those arguments without
  `--write` or `--fix` and adds `--reporter=github` unless a reporter is set.
- `oxlint` runs `oxlint --format=github` and applies `oxlint --fix`. It has no
  formatter.

Choose the stack per repository with `tools.<id>.enabled`; detection is only
the default. Repositories managed by Pawl leave these engines to Pawl; see
[Pawl integration](#pawl-integration). Common combinations are ESLint with Prettier, Biome alone, Oxlint
with Prettier, Oxlint with ESLint (Oxlint for fast rules and ESLint, for example
with `eslint-plugin-oxlint`, for the rest), and ESLint with Biome as the
formatter:

```yaml
version: 1
tools:
  oxlint:
    enabled: true
  eslint:
    enabled: true
  prettier:
    enabled: true
  biome:
    enabled: false
    reason: Prettier formats and ESLint lints this repository.
```

Every tool with `enabled: false`, `check: false` or `required: false` needs a `reason`.

Biome's own configuration decides its role. Set `"formatter": { "enabled": false }`
in `biome.json` to use Biome only as a linter next to Prettier, or
`"linter": { "enabled": false }` to use it only as a formatter next to ESLint or
Oxlint. Do not enable two formatters for the same files: Prettier and the Biome
formatter would race during `quality format`, so disable one of them.

In changed-file mode, Biome receives changed JavaScript, TypeScript, JSON, CSS,
GraphQL, HTML, Astro, Vue, and Svelte files, and Oxlint receives changed
JavaScript, TypeScript, Vue, Svelte, and Astro files. Changes to their
configuration, `package.json`, lockfiles, `tsconfig`, or `quality.yml` re-run
the whole project. Use `quality check --changed` or `quality check --only oxlint`
for fast partial runs.

<span id="pawl-integration-beta"></span>

## Tilde

[Tilde](https://github.com/santi020k/tilde) is a fast spell checker for source
code and documentation. Quality runs it when the repository has a `tilde.toml` or
`.tilde.toml`, checks only changed files with `--changed`, and rechecks
everything when that configuration changes. A report that was cut short fails
instead of passing.

Quality runs Tilde with its cache, in `.quality/cache/tilde/`, so a check reads
again only the files that changed since the last one and reuses the findings of
the rest. Tilde keys each file by its text, `tilde.toml` and its word lists, and
its own release, and reports the same findings with or without the cache. In CI,
restore `.quality/cache` before Quality runs, as
[`quality-cache: true`](/github-actions/#recommended-consumer-workflow) does:
every file of a new checkout is read again, but only those whose text changed
are checked. The cache needs Tilde 1.1 or later. `tools.tilde.cache: false` turns
it off, as do `cache.enabled: false` and `quality check --no-cache`, and
`quality cache clear` removes it.

Tilde is the recommended spell checker. On the 9,310 files of the
[Lumen](https://lumen.santi020k.com) repository, it checks everything in 0.34
seconds; CSpell takes 15.2 seconds, or 3.4 seconds with a warm cache. Both used
Lumen's word lists and found the same typos added to its files. The times are
medians of five runs of Tilde 0.6.0 and CSpell 10.7.0 on an Apple M5 Pro.

Unknown and forbidden words are warnings. A forbidden word names what to use
instead, from `flag-words` in `tilde.toml`. Findings leave out Tilde's spelling
suggestions, which change with its dictionaries, so a baseline still matches after
a Tilde update. Run `tilde check` to see them.

Install it on macOS, Linux, or Windows. On Windows, run the installer in Git Bash:

```bash
curl -fsSL https://raw.githubusercontent.com/santi020k/tilde/v1.1.0/install.sh \
  | sh -s -- santi020k/tilde v1.1.0
```

With Rust installed, you can use Cargo instead:

```bash
cargo install --git https://github.com/santi020k/tilde --tag v1.1.0 --locked
```

In a JavaScript repository, add it as a development dependency. Quality runs the
`tilde` in `node_modules/.bin`, and `quality stack check` reads its version from
the lockfile:

```bash
npm install --save-dev @santi020k/tilde
```

`quality ci github` and `quality release workflow` set up Tilde in the workflows
they generate, and run `tilde install`, which installs the languages that
`tilde.toml` names and does nothing when there are none. When the root
`package.json` lists `@santi020k/tilde` and the workflow installs dependencies
from a lockfile, that install provides Tilde, and the workflow runs
`tilde install` with the package manager, for example `pnpm exec tilde install`.
Yarn qualifies only when `.yarnrc.yml` sets `nodeLinker` to `node-modules` or
`pnpm`, because Plug'n'Play writes no `node_modules/.bin` for Quality to run.
Otherwise the workflow installs Tilde with the installer above first. In a
workflow you write yourself, run `tilde install` before Quality when `tilde.toml`
names a language other than English, or use Tilde's Action. With `args` empty, it
installs Tilde and those languages, caches them, and leaves the check to Quality:

```yaml
- uses: santi020k/tilde@v1
  with:
    args: ""
```

To move from CSpell, run
`tilde import cspell.config.yaml`, then remove the CSpell configuration so that
only one spell checker runs. Existing `cspell:ignore` comments keep working.

## Pawl integration

Quality can run Pawl 1 as a required repository task and read its version 1 JSON report. Install Pawl and its engines in the project, then add this task to `quality.yml`:

```yaml
version: 1
tasks:
  pawl:
    name: Pawl
    command: pnpm
    args: [--silent, exec, pawl, check, --ci, --format, json]
    parser: pawl-json
    required: true
```

Use the repository root as the working directory. Leave the task unfiltered so changes to workspaces, native code, Markdown, Docker files and policy files all run the gate. If a configured task already runs Pawl as part of a larger command, keep that task or split the commands before using the JSON parser. The parser expects one report on stdout. The pnpm flag `--silent` keeps installation progress out of that report.

Quality detects a Pawl dependency, package script, workspace package named `@santi020k/pawl`, or a `pawl.config.{ts,mts,js,mjs,json}`. Detection disables automatic Biome, Oxlint, ESLint and Prettier checks across the repository. **Add the task explicitly** and check that its policy covers each workspace. Enable any Quality adapters that should still run. When Pawl owns a native tool such as Clippy or ktlint, disable that Quality adapter's check explicitly.

Pawl owns its baseline and warning budget. Quality displays allowed warnings, fails when Pawl exceeds its budget, and reports setup failures separately. Use `pawl fix` for fixes. For a pull-request task, add `--since origin/main` to the arguments and fetch that base in CI. This also checks for baseline growth against the branch point. Quality's changed-file options do not rewrite repository task arguments.

## External adapters

Add an analyzer as a [repository task](/configuration/#repository-tasks), without changing the `quality` binary:

```yaml
version: 1
output: pretty
tools: {}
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

Quality 5 replaces the `custom` section with tasks. Run `quality migrate --write`
to convert existing entries; `check_args` becomes `args`. Use `file_mode: append`
to append changed source paths to the configured arguments. Set
`file_mode: project` for analyzers that must inspect the whole repository. `format_args`
and `fix_args` let `quality format` and `quality fix` run the task, and
`enabled: false` with a `reason` turns it off.

Supported parsers are `generic`, `codespell`, `eslint-json`,
`github-annotations`, `swiftlint-json`, `ktlint-json`, `santi-og-json`, `pawl-json`,
`typos-json`, and `tilde-json`. The `github-annotations` parser reads GitHub workflow-command
lines such as `::error file=src/app.ts,line=3,col=5,title=rule-id::Message`
from standard output. Generic diagnostics use:

```text
path/to/file:line:column: warning: Message (rule-id)
```

Tasks participate in diagnostics, changed-file filtering, concurrent execution, GitHub annotations, SARIF, and baselines.
