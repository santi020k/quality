# @quality/cli

Releases after 3.0.0 are recorded in the [main changelog](../../CHANGELOG.md).

## 3.0.0

### Major Changes

- Workflow generation now requires `quality ci github`. Move `--install`, `--shared-ref`, `--command`, and `--force` after `github` in existing scripts.

- Run Pawl 1 as an explicit repository task with the `pawl-json` parser. Quality reports file findings and setup failures, respects Pawl's warning budget, and leaves baseline management to Pawl.

  Quality 3 also introduces new branding across the documentation and GitHub Action. The documentation uses Lumen 6.1 with self-hosted Inter, site search (Ctrl K or Command K), section permalinks, copy feedback for example commands, and horizontal scroll cues for long commands. A new guide covers upgrading from Quality 2.x.

### Minor Changes

- Add `repositories audit --action-target <SHA>` to list the workflow files and shared Quality references that need updating for a rollout.

- Run independent checks concurrently with `--fail-fast`. The GitHub Action accepts `fail-fast: true`, and generated standalone workflows cancel superseded PR runs.

- Give every pre-push step the complete Git ref update stream. Enable `expose_push_range` to pass the verified commit range to affected-workspace checks on a clean fast-forward push.

- Run configured checks before pulling with `quality pull`. Git hooks and local CI start without scanning the source tree. Starter policies detect pre-pull scripts and use the locally declared Pawl for pre-commit checks when there is no repository pre-commit script.

- Report when Pawl exceeds its configured warning limit, including the warning count and the limit.

- Output made for whoever runs Quality, and Pawl's findings in its report.

  - **People.** In a terminal, `quality check`, `format`, and `fix` show a live list of the tools while they run, then each tool with a mark and its time, each diagnostic with the line of code it points at, and a pass or fail badge with the counts, wall time, and summed task time. A task that fails only below `--fail-level` gets a warning mark and does not count as failed, a passing task still lists its findings, and wide characters keep columns and carets aligned. `quality doctor` marks each tool, puts the tools a repository does not use on one line, and says when Pawl runs the JavaScript engines. `--help` and errors have colors. Pipes and logs keep the plain report.
  - **Coding agents.** Quality recognizes Claude Code, Cursor, Codex, Gemini CLI, Amp, Qwen Code, Augment, Cline, OpenCode, and Antigravity by the variables they set, and the shared `AGENT` and `AI_AGENT`. An agent gets `--format agent` from `check`, `format`, `fix`, and `doctor` unless `--format` says otherwise; `check`, `format`, and `fix` also keep a machine-readable `output` from `quality.yml`, and `--help` without colors. `QUALITY_AGENT=0` or `1` settles it.
  - **Editors.** `--format editor` prints `path:line:column: severity: message [rule]` lines for editor problem matchers, and `quality doctor --format editor` prints one record for each missing required tool. A path or rule containing a line break is printed as an escaped `quality:` record, so each record stays on one line. `output: editor` is accepted in `quality.yml`.
  - **Rust and CSpell output.** The generic parser pairs a Rust `warning:` or `error[E0308]:` heading with its `-->` location and takes Clippy's lint name from its help link, so Clippy findings carry a position and a rule. A `path:line:column - message` line, as CSpell prints it, keeps its column, and CSpell's suggested spelling stays in the message.
  - **Site.** The homepage replays a real run: a coding agent changes Rust and TypeScript, runs `quality check --changed`, and fixes what Clippy, CSpell, and Pawl report, with a panel of the tools and their times beside it.
- Make `quality check` gates faster without changing existing configurations.

  Tasks accept `depends_on`, `inputs`, and `cache`. Independent tasks keep running
  in parallel; a task with `depends_on` starts only after those tasks pass, and is
  reported as skipped (failing the run) when one does not. A prerequisite whose
  findings the baseline covers counts as passed, so `baseline create` records its
  dependents' findings too. A task that declares
  `inputs` reuses its last clean pass while those files, its command, its
  dependencies, `quality.yml`, lockfiles and runtime pins are unchanged.
  Tasks without `inputs` are never cached. Results live under `.quality/cache`
  (`cache.directory` or `QUALITY_CACHE_DIR` moves it, `cache.enabled: false` or
  `--no-cache` turns it off). The cache needs a Git work tree.

  Reports gain the run's wall time, a `cached` marker (`qualityCached` in SARIF,
  where a reused pass is not counted as executed), and a `skipped` list, and
  readable runs inside GitHub Actions now write the per-adapter timing table to
  the job summary, slowest first.

  The ESLint adapter can use ESLint's own cache, but only when
  `tools.eslint.cache: true` is set: it then passes
  `--cache --cache-strategy content` with a location under the Quality cache
  directory, unless its arguments are customized or the cache is disabled. It is
  off by default because ESLint caches each file by its own contents, so
  type-aware or cross-file rules (the default in
  `@santi020k/eslint-config-basic`) can reuse a stale pass after another file
  changes. Enable it only for configurations whose rules read one file at a time.

  Add `quality tasks import [SCRIPT]`, which splits a serial package script (a pure
  `&&` chain, `run-s`, `run-p`, or `npm-run-all` list, including nested scripts)
  into one task per step. The original order is preserved with `depends_on`;
  `--independent ID` frees a named step, and `--independent-known` frees only
  read-only lint, type, format, spell, and unused-code checks. Scripts that need a
  shell are refused or kept as one task. `--dry-run` prints the plan. Writing
  edits only the `tasks` block, so comments and formatting elsewhere survive.

  Add `quality impact run`, which computes the same plan as `quality impact plan`
  and executes its selected nodes in dependency order through the worker pool.
  `--plan` and `--results` write the files `quality impact verify` reads, and the
  opt-in `--cache` reuses clean passes of nodes whose inputs are unchanged. Both
  files must be distinct, new or untracked paths. A run that writes results
  reuses only passes from other such runs, and a run whose results are refused
  caches none of its passes.

  The reusable pnpm workflow and the `setup-pnpm` action gain opt-in inputs; every
  existing input keeps its behavior. `task-cache-save: default-branch` makes the
  task-output cache restore-only away from the default branch, `quality-cache`
  restores and saves the Quality result cache, and Playwright browsers are cached
  by the installed Playwright version (the action accepts `playwright-browsers`
  too). The workflow also accepts `pull-request-command` with `QUALITY_BASE_REF`
  for changed-file checks and `quality-version` to install an exact release.
  The workflow and setup action isolate result caches by installed Node.js
  version and the full `quality-cache-key`. The new keys start with a cold cache.

  `quality init` and presets for repositories without tasks split serial chains
  of calls to named package scripts in their original order. Other gates run in
  one `repository-check` task with the package manager's script environment.
  Explicit imports flag direct commands that leave that environment.

  `quality check --changed` selects tasks by declared `inputs`, configuration
  files, extensions and relevant pins. It follows tracked symlinks to changed
  targets in the project, includes affected dependents and their prerequisites,
  and reports other tasks as `unchanged`. Disabling caching preserves these filters.

  Add `quality cache dir`, `quality cache prune` (age and entry limits, with
  `--dry-run`), and `quality cache clear`. Reusing a result refreshes it, and the
  reusable workflow prunes before the cache is saved, so a persisted cache
  directory stays bounded.

  The Action gains `cache-directory` (also an output), `no-cache`, and
  `prune-cache` inputs. Their defaults keep the previous behavior, and
  `--no-cache` is passed only on request so older pinned CLI versions still work.

  Migration: Quality 2.0 and 2.1 reject the new configuration keys, so upgrade
  `.quality-version`, the Action or workflow pin, and every installed binary
  before committing a configuration that uses `depends_on`, `inputs`, or `cache`.
  Contributors' managed Git hooks fail with install instructions until they
  install the pinned version. See the "Migrate to parallel, cached gates" guide.
- Disable task-cache reuse for linked inputs and preserve unrelated files during cache cleanup. Importing a root package gate now retains workspace gates and customized execution semantics.

## 2.1.0

### Minor Changes

- Add built-in `biome` and `oxlint` adapters. Both are detected from dependencies,
  package scripts, or their configuration files, prefer the workspace-local
  executable, and support changed-file runs. Biome checks, formats, and fixes;
  Oxlint checks and fixes. Choose the JavaScript stack per repository with
  `tools.<id>.enabled`, and avoid enabling Prettier and the Biome formatter for the
  same files.

  Add the `github-annotations` parser for GitHub workflow-command output, available
  to custom adapters, tasks, and hook steps.

  Prepare the Pawl integration (beta): repositories that use `@santi020k/pawl`
  or a `pawl.config.*` file no longer auto-enable the `biome`, `oxlint`,
  `eslint`, or `prettier` adapters, because Pawl already runs those engines
  against its own baseline. Enabling an adapter in `quality.yml` still runs it.

## 2.0.0

### Major Changes

- Consolidate the v2 development line with reliable analyzer failures, bounded output,
  local CI history and comparisons, and repository tool-version pins. Renamed
  configuration and file-type changes now select the required checks. Concurrent
  history writes preserve each run, and comparisons choose the preceding matching run.
  Timed analyzers stop their managed process group or tree on expiry and preserve
  Unix terminal input and signal behavior. A small Unix-only signal-handling dependency provides safe forwarding.

  Refresh the documentation site to Lumen 5 and compatible stable build dependencies.
  The development workspace requires Node.js 22.23.4 or newer. TypeScript 6 remains
  required by the Astro checker and Action bundler; the Action runtime remains Node 24.

  Migration: install Quality 2 before relying on `.quality-version`; older binaries
  ignore pins. Pins apply to the selected project root. Analyzer execution failures
  and incomplete structured reports now fail even with `--fail-level error` or an
  existing baseline. Fix the analyzer or increase `--max-output-bytes`; never accept
  an incomplete baseline. `baseline create` now accepts execution limits too.

  The Action defaults to the CLI version bundled with that Action release. Set
  `version: latest` explicitly only when deliberate automatic upgrades are wanted.
  Exact versions are validated and downloaded or cached binaries must match them.
  The `tools` output counts only executed adapters; private temporary reports keep
  counts accurate when public SARIF output is disabled. GitHub annotations and
  SARIF locations now resolve nested projects relative to the checkout.

  The installer hashes the requested archive directly and requires one matching
  SHA-256 entry. Other filenames, malformed or duplicate entries, and SHA-1 digests
  are rejected. Prepared release notes include migration guidance; immutable tags
  must match the qualified revision, and stable latest promotion waits for smoke
  verification. No application data migration is required. Recover published issues
  through a new patch release; never replace a published version tag.
- Add deterministic impact planning and strict result verification for dependency-aware validation pipelines. Plans explain selected checks, prerequisites, independent execution batches, and conservative full-validation fallbacks without executing repository commands.

  Migration: configure the separate `quality-impact.json` contract to adopt impact planning. Existing `quality.yml`, `quality check`, and `quality ci plan` retain their meanings. The Action and CLI move together to version 2; update pinned release references when adopting the published release.

  Render changelogs locally from reviewed Changesets without network-dependent enrichment. Keep full release gates during impact-plan qualification; deployment and publication remain protected workflow operations.

### Minor Changes

- Add structured diagnostics to local hook failures, enforce optional `.quality-version` pins, and provide versioned metadata-only Local CI history, show, and comparison commands with published JSON schemas.

### Patch Changes

- Stop a configured timeout (or a normal exit) from hanging indefinitely when
  a command's stdout or stderr pipe is inherited by a descendant process, such
  as a background job under `sh -c '... &'`. Output capture is now bounded,
  and any capture left unfinished by that bound is marked truncated even when
  the retained prefix happens to parse cleanly, so a truncated failure can
  never be treated as safe to baseline.

  Noninteractive Unix timeouts terminate the isolated process group; Windows
  timeouts terminate the process tree. Interactive Unix commands retain terminal
  input and direct-child timeout behavior. Deliberately detached descendants remain
  outside these boundaries, but inherited pipes cannot block output collection.
- Keep existing findings visible when an analyzer fails with output that cannot be
  fully parsed, so an existing baseline cannot turn an execution failure into a
  passing check.

  Keep unsuccessful analyzer runs with unrecognized output failing even when the
  failure threshold is limited to errors.

  Respect inherited Git hook-manager settings when installing or checking managed
  hooks, including global and conditional Git configuration.

  Pass changed filenames beginning with a dash as explicit relative paths so
  file-scoped analyzers cannot interpret them as command-line options.

  Use comma-separated changed inputs for the stable detekt CLI. Fall back to the
  complete project when a filename contains a comma instead of sending an
  ambiguous input list.

  Treat fully parsed analyzer findings as code issues even when their messages
  mention resource or environment failures.
- Add an additive `qualityExecuted` property to each SARIF run, marking whether
  the tool's process actually started. A missing required tool still produces a
  visible SARIF run and diagnostic, but is no longer counted in the Action's
  `tools` output, which now reflects adapters that ran rather than every
  reported run.

  Fix a tool-cache collision in the Action: it resolved the release repository
  and base URL after already checking the cache under a fixed `quality` key, so
  a fork or fixture server publishing the same version string could silently
  reuse another source's cached binary. The cache is now namespaced by the
  resolved release base URL and looked up only after that URL is resolved.
- Parse structured analyzer output independently from stderr and refuse incomplete reports even after a successful exit. Bound fallback diagnostics, preserve complete alternate-format overrides, and ignore informational typos binary-file events.

  Migration: generic `style` findings now use the published `info` severity. Review and recreate baselines containing these findings because their fingerprints change. Unreadable structured reports fail with `tool-output-unreadable`; fix the analyzer or increase the capture limit before accepting a baseline.

  Retain 20 metadata-only local CI runs per hook, compare matching executed commands and directories by default, and omit duration deltas for skipped steps. Tail capture preserves complete line boundaries and retries interrupted reads.

## 1.4.0

### Minor Changes

- Add `quality check --dry-run` and optional `--explain` output to preview commands,
  workspace scope, changed inputs, and selection or skip reasons without executing
  analyzers. Preserve existing execution and report contracts.

- Refresh the documentation with Lumen 4, Quality's blue identity, responsive navigation, accessible code examples, page transitions, and complete guide navigation. Upgrade compatible dependencies and address known dependency vulnerabilities. Preserve operational CLI errors in the GitHub Action when no SARIF report was written, and restrict release and deployment workflows to merged main commits. Remove an unused internal helper without changing stable CLI contracts. Pilot affected repository validation with full release checks, conservative fallbacks, and recorded local benchmarks. Patch audited transitive dependencies and rebuild the Action distribution. Align the private development workspace with its existing Node.js 22.19.0 dependency minimum.

### Patch Changes

- Preserve exact existing file permissions during atomic writes, including restrictive and shared modes, and use umask-respecting modes for new files. Scope `--changed` paths to nested `--root` directories so tracked, deleted, and untracked files resolve consistently and sibling changes do not leak into reports.

- Replace deprecated YAML dependencies with the YAML organization's maintained yaml_serde parser while preserving configuration and workflow behavior on Rust 1.85. Run Rust audits without write credentials and reject informational warnings. Refresh CodeQL on main and support ordinary affected-validation pull requests into release branches.

## 1.3.0

### Minor Changes

- [#53](https://github.com/santi020k/quality/pull/53) [`5224439`](https://github.com/santi020k/quality/commit/5224439c6dcbf1d79670dec192cb60fd5e61359e) Thanks [@santi020k](https://github.com/santi020k)! - Add compact, bounded `agent` output for checks and doctor reports, with file-grouped diagnostics, separated environment failures, focused rerun commands, and documentation for AI coding-agent workflows.

## 1.2.0

### Minor Changes

- [#51](https://github.com/santi020k/quality/pull/51) [`11403a8`](https://github.com/santi020k/quality/commit/11403a8a68d8b7838e0fddf2a0f92dc17598672b) Thanks [@santi020k](https://github.com/santi020k)! - Add local CI planning and execution for configured Git hooks, including pull-request workflow coverage, per-step and total wall time, bounded failure output, focused reruns, metadata-only Git history, versioned JSON reports, and published schemas.

## 1.1.2

### Patch Changes

- [#50](https://github.com/santi020k/quality/pull/50) [`1fc67f4`](https://github.com/santi020k/quality/commit/1fc67f4b6f2a754136eae778dd4626f28121b0ff) Thanks [@santi020k](https://github.com/santi020k)! - Include and deduplicate release notes from every released package in the root changelog.

- [#47](https://github.com/santi020k/quality/pull/47) [`67fddb5`](https://github.com/santi020k/quality/commit/67fddb58e1fdcd1779685744498854d65e8b9567) Thanks [@santi020k](https://github.com/santi020k)! - Add opt-in task-output caching to the shared pnpm action and reusable workflow, document authenticated registry publishing with tested consumer examples, and improve repeat site-build and deployment caching.

- [#49](https://github.com/santi020k/quality/pull/49) [`e3063e7`](https://github.com/santi020k/quality/commit/e3063e709fc95e8dff645d0c8da789324daff414) Thanks [@santi020k](https://github.com/santi020k)! - Keep immutable GitHub Action commit annotations tied to the release that produced the pinned commit when synchronizing release documentation.

## 1.1.1

### Patch Changes

- [#45](https://github.com/santi020k/quality/pull/45) [`79b24cb`](https://github.com/santi020k/quality/commit/79b24cb89f9ad25b0abd4d411aaaa3d227745081) Thanks [@santi020k](https://github.com/santi020k)! - Allow the shared pnpm setup action to configure a package registry without moving publishing credentials out of the consuming workflow.

## 1.1.0

### Minor Changes

- [#40](https://github.com/santi020k/quality/pull/40) [`ab680e7`](https://github.com/santi020k/quality/commit/ab680e798348d377ab43eb85e2bc677d3c46a985) Thanks [@santi020k](https://github.com/santi020k)! - Add a reusable pnpm CI workflow, a composite pnpm workspace setup action and a CLI generator mode for thin, version-pinned caller workflows.

## 1.0.0

### Major Changes

- [#30](https://github.com/santi020k/quality/pull/30) [`e0e2881`](https://github.com/santi020k/quality/commit/e0e2881572c5a6d6ffab295a8b93feb9ce1872fc) Thanks [@santi020k](https://github.com/santi020k)! - Graduate quality to its first stable major release. Version 1 commits to the
  documented CLI, `quality.yml`, native report-schema, exit-code, and GitHub
  Action contracts while retaining the deterministic, AI-free checking path.

## 0.4.0

### Minor Changes

- [#24](https://github.com/santi020k/quality/pull/24) [`c7ddf51`](https://github.com/santi020k/quality/commit/c7ddf513ad1ff3022e2b1f8b18ae7bdbf4927698) Thanks [@santi020k](https://github.com/santi020k)! - Add bounded analyzer concurrency, configurable timeouts, retained-output limits,
  empty-policy protection, reliable fail-fast semantics, complete project
  discovery, atomic generated-file writes, and clearer GitHub Action operational
  failures.

- [#24](https://github.com/santi020k/quality/pull/24) [`c7ddf51`](https://github.com/santi020k/quality/commit/c7ddf513ad1ff3022e2b1f8b18ae7bdbf4927698) Thanks [@santi020k](https://github.com/santi020k)! - Add a built-in `santi-og` adapter that discovers `@santi020k/og` workspaces, checks generated Open Graph assets without modifying them, and normalizes stale outputs for terminal, JSON, SARIF, GitHub, and baseline reporting.

- [#24](https://github.com/santi020k/quality/pull/24) [`c7ddf51`](https://github.com/santi020k/quality/commit/c7ddf513ad1ff3022e2b1f8b18ae7bdbf4927698) Thanks [@santi020k](https://github.com/santi020k)! - Detect installed CommitPrompt packages during initialization and preset generation, preserving existing commit-message policies, and enforce CSpell when validating the quality repository itself.

- [#24](https://github.com/santi020k/quality/pull/24) [`c7ddf51`](https://github.com/santi020k/quality/commit/c7ddf513ad1ff3022e2b1f8b18ae7bdbf4927698) Thanks [@santi020k](https://github.com/santi020k)! - Add minimal, recommended, and strict language-aware configuration presets for JavaScript, Rust, Swift, Kotlin, and GitHub Actions, including versioned upgrade metadata, safe diffs and updates, managed configuration merging, explicit framework packs, doctor compatibility reporting, and native setup guidance.

- [#24](https://github.com/santi020k/quality/pull/24) [`c7ddf51`](https://github.com/santi020k/quality/commit/c7ddf513ad1ff3022e2b1f8b18ae7bdbf4927698) Thanks [@santi020k](https://github.com/santi020k)! - Version native JSON reports and publish their schemas, document stable contracts
  and exit codes, test portable behavior across Linux, macOS, and Windows, exercise
  representative real analyzers on a schedule, and verify the bundled Action
  against staged release assets before publication. Keep generated JavaScript
  presets internally consistent across ESLint, Prettier, CSpell, and Knip.

- [#24](https://github.com/santi020k/quality/pull/24) [`c7ddf51`](https://github.com/santi020k/quality/commit/c7ddf513ad1ff3022e2b1f8b18ae7bdbf4927698) Thanks [@santi020k](https://github.com/santi020k)! - Add first-class Codespell and Typos adapters with configuration detection, changed-file checks, safe fixes, normalized diagnostics, and single-spell-checker preset selection including Python projects.

### Patch Changes

- [#24](https://github.com/santi020k/quality/pull/24) [`c7ddf51`](https://github.com/santi020k/quality/commit/c7ddf513ad1ff3022e2b1f8b18ae7bdbf4927698) Thanks [@santi020k](https://github.com/santi020k)! - Publish the documentation and configuration schema from the public Cloudflare-hosted quality domain.

- [#24](https://github.com/santi020k/quality/pull/24) [`c7ddf51`](https://github.com/santi020k/quality/commit/c7ddf513ad1ff3022e2b1f8b18ae7bdbf4927698) Thanks [@santi020k](https://github.com/santi020k)! - Add opt-in repository audit failure policies for invalid configurations,
  missing configurations, and missing required toolchains.

## 0.3.1

### Patch Changes

- Add package-manager-independent Git hooks with conflict-safe installation,
  ordered steps from `quality.yml`, Commitprompt argument forwarding, status,
  and managed uninstall support.

- [#22](https://github.com/santi020k/quality/pull/22) [`745e38f`](https://github.com/santi020k/quality/commit/745e38ffc5ea87eca373f92bd83ebc80759b49ea) Thanks [@santi020k](https://github.com/santi020k)! - Identify each missing required toolchain in multi-repository adoption reports so rollout problems are actionable in both pretty and JSON output.

## 0.3.0

### Minor Changes

- [#20](https://github.com/santi020k/quality/pull/20) [`4635669`](https://github.com/santi020k/quality/commit/46356693441ca8c533ac91cdc05a0dca711d76fe) Thanks [@santi020k](https://github.com/santi020k)! - Add multi-repository adoption audit/apply commands with machine-readable reports, explicit fast/full initialization gates, aggregate diagnostic summaries, and improved SwiftPM and Xcode project detection.

## 0.2.1

### Patch Changes

- [#17](https://github.com/santi020k/quality/pull/17) [`7057458`](https://github.com/santi020k/quality/commit/70574589eed1aa1624263f419573816374b8321d) Thanks [@santi020k](https://github.com/santi020k)! - Improve rollout reliability by ignoring diagnostic-looking output from successful generic tasks, distinguishing disabled checks in doctor output, validating the Android Java runtime, generating spellcheck-safe configuration, warning when no checks run, and classifying environment and toolchain failures separately from code findings.

## 0.2.0

### Minor Changes

- [#15](https://github.com/santi020k/quality/pull/15) [`9d685c4`](https://github.com/santi020k/quality/commit/9d685c45db094bff5d044051dc3f6cf1b52e6324) Thanks [@santi020k](https://github.com/santi020k)! - Add deterministic AI-agent instructions, publish a `quality.yml` JSON Schema,
  and document the agent workflow through an AI-readable site index.

- [#15](https://github.com/santi020k/quality/pull/15) [`9d685c4`](https://github.com/santi020k/quality/commit/9d685c45db094bff5d044051dc3f6cf1b52e6324) Thanks [@santi020k](https://github.com/santi020k)! - Add adapter selection to checks, formatting, and fixes, record the selected
  scope in JSON and SARIF reports, and make changed-file mode account for deleted
  source and configuration paths without passing nonexistent files to tools.

- [#15](https://github.com/santi020k/quality/pull/15) [`9d685c4`](https://github.com/santi020k/quality/commit/9d685c45db094bff5d044051dc3f6cf1b52e6324) Thanks [@santi020k](https://github.com/santi020k)! - Make first-time adoption preserve canonical package checks, require explicit
  project intent before enabling JavaScript and Swift analyzers, deduplicate
  nested Swift workspaces, ignore generated dependency caches during discovery,
  and generate ecosystem-aware GitHub Actions setup with frozen dependency
  installation. Add built-in CSpell, Knip, and Actionlint adapters for checks
  already shared by the target repositories, plus an `init --dry-run` adoption
  preview.

## 0.1.2

### Patch Changes

- [#5](https://github.com/santi020k/quality/pull/5) [`7daa0c3`](https://github.com/santi020k/quality/commit/7daa0c3ef218d7c0ef8e9d0ea2375585201c243a) Thanks [@santi020k](https://github.com/santi020k)! - Generate GitHub workflows with SHA-pinned actions and safer checkout credentials.

## 0.1.1

## 0.1.0

### Minor Changes

- [`1d59f46`](https://github.com/santi020k/quality/commit/1d59f466d86748a52ac4c9159b7d7c13071881b6) Thanks [@santi020k](https://github.com/santi020k)! - Publish the first preview of the deterministic multi-ecosystem quality CLI and its checksum-verifying GitHub Action.
