# @quality/site

## 6.0.0

### Major Changes

- Quality 6 assigns repeated source checks to CI, enforces deployment policy and reuses passing checks with unchanged inputs. Run `quality deploy audit` to find source validation or duplicate builds in publication jobs. Move those checks to required CI before upgrading. The generated CI workflow enables caches automatically. Deployment verifies a restored site's digest against the checkout and workflow run before reusing it.

### Patch Changes

- Inspect the built pages with the same metadata rules used in production. A failed live check can reuse the original upload.

- Pause and resume the homepage replay with the mouse or keyboard.

- The homepage agent replay shows the session's Edit, Check, Fix and Verify stages as it plays, and compares the first run's three findings with none on the last run.

- Deployment history recognizes the named setup, checkout and artifact steps in the shared workflows. The deployment audit also recognizes Quality invoked by path or with a project root. In Quality 6, a deployment policy violation produces a failed check report, including requested SARIF output, and appears in the doctor report before any configured checks run.

- Declare required build files with `outputs` in `quality-impact.json`. Quality runs these nodes whenever selected and fails them if a declared file is missing, even when the command exits successfully.

- The parallel hook helper can reuse a passing whole-tree check on the next verified push to the same branch when only declared independent files changed (`pushKey({lineage: true})`). `verifiedPushBranch(cwd, env, record)` returns the destination branch of that verified fast-forward update so captures can be shared across local branch names, but it is not proof of clean inputs by itself. With `explain: true`, `cachedCheck` states why each check ran live or was reused. `passTime` dates a fresh pass from older evidence, such as reused screenshots, so `maxAge` and lineage reuse never make old inputs look newer. An optional `onReuse` callback verifies each reused pass against current references before it counts. Only a status of 0 keeps the original pass time, and only then does lineage evidence move to the new commit. Pass `maxAge: null` to reuse verified evidence without expiry. Numeric windows keep their behavior, and records with a zero, future or out-of-range time are never reused. Failed `quality ci local` and hook runs now end with the stopping step, the number of later steps that did not run and a rerun for that step only. Runs of two or more steps also name the slowest step.

  Compare local hook runs with a time budget using `quality ci history --hook pre-push --budget-seconds 900`. Only complete passing runs count. Runs that reach or exceed the limit show the slowest step and its share of elapsed time.

- The homepage and search now lead to the [Quality 6 upgrade guide](https://quality.santi020k.com/upgrading-to-quality-6/). Both configuration schema URLs reject `custom` and removed Way aliases in development and production. Use `quality migrate --write` to convert older files.

- Show how to reproduce failed conditional CI jobs without requiring skipped lanes. Named parallel hooks now report failed checks together. Source checks can reuse a pass across edits to explicitly unrelated files.

## 5.0.0

### Major Changes

- Follow the Quality 5 guide to reuse successful jobs on pull request updates while keeping a required check for the complete result.

### Minor Changes

- Learn how to migrate job, matrix lane and step selection to Quality, generate readiness policies, test pull request changes offline and manage simultaneous checks.

- Follow the Upgrade to Quality 5 guide to move a repository from Quality 4. It covers the version pin, deploy revision checks, Knip, incremental CI, shared worker limits and how to roll back.

### Patch Changes

- Documentation search keeps placeholders in inline code, including run IDs and workflow job names.

## 4.6.1

### Patch Changes

- Git hooks run the Quality that a project installs from npm, even when `quality` is not on `PATH`. Before, that project could not commit. Run `quality hooks install` again to update the launchers.

## 4.6.0

### Minor Changes

- An address that does not exist now shows a page with links to the main guides, instead of an empty response. The guides recommend Pawl for JavaScript linting and formatting and link to its migration guide for projects on ESLint Config. The site sends a Content-Security-Policy and other security headers, and browsers keep its scripts, styles, and social images between visits.

### Patch Changes

- At the end of a guide, the "Back to top" button no longer covers the last footer links.

- The text of the "Skip to content" link is readable when you reach it with the keyboard.

## 4.5.1

### Patch Changes

- The docs now follow Quality’s major version. Wide tables have distinct screen reader labels, visible keyboard focus and arrow-key scrolling on narrow screens.

## 0.7.4

### Patch Changes

- Document deployment timing, verified release binaries and shared workflow actions.

## 0.7.3

### Patch Changes

- Document workflow reuse, artifact verification and rollout diagnostics.

## 0.7.2

### Patch Changes

- The guides answer questions from the Quality 4 rollout: taking a release on its first day under pnpm's `minimumReleaseAge`, which npm or pnpm trusted publishing needs, serving `revision_url` uncached, why deploy steps do not expand `$VARIABLE` and why Knip does not see their commands, how large `max_output_bytes` needs to be, and when to use `quality impact` instead of task `inputs`.

- Add reusable workflows for the pull request title, CodeQL, dependency review and the Infisical OIDC check, so repositories call them instead of keeping copies.

## 0.7.1

### Patch Changes

- Document `max_output_bytes`, which raises the output limit for one task, and how much output `santi-og audit --json` prints on a large site. ([#82](https://github.com/santi020k/quality/pull/82))

- Documentation pages use the Open Graph type `website` instead of `article`, because they have no publication date, and the commands page has a longer description. Their structured data still describes them as `TechArticle` pages. ([#81](https://github.com/santi020k/quality/pull/81))

## 0.7.0

### Minor Changes

- Version, tag, and publish packages with `quality release`. ([4c7ba53](https://github.com/santi020k/quality/commit/4c7ba53cd2bd0cc4df9715e0e7240e65c6cd8050))

  It turns change files into versions, changelogs, annotated tags, GitHub Releases, and npm packages, keeps a release pull request up to date, and can be rerun safely. `quality release init` converts a Changesets configuration and keeps its pending change files. See the [releases guide](https://quality.santi020k.com/releases/).

  In an npm or pnpm workspace, `release: { workspace: true }` can be the whole configuration. npm packages are published in dependency order and confirmed on npm before any tag is created. Quality starts the required checks on its own pull request without an extra token, `quality release add` asks for what you leave out, and each pull request shows what merging it releases.

  Migration: existing configuration, commands, and reports work unchanged. Update `.quality-version`, the Action, and CI together before adding a `release` section, because Quality 3 rejects it. Follow [Upgrade to Quality 4](https://quality.santi020k.com/upgrading-to-quality-4/).

- Name the product in the header with the plum-tiled Diamond Check icon, "Quality", and "by santi020k", and open the homepage with "One command. Every tool." as the headline. The example terminal now shows a recorded run of seven tools with their times. ([f381a23](https://github.com/santi020k/quality/commit/f381a23575280948e8810d95ce0a971676424de7))

- Add "The santi020k way" to the documentation, with the recommended tools and versions and how `quality stack check` compares a repository with them.

- Update OG to 2.0.0. Social cards use its new type and badge, and show each page's whole description.

- Recommend Tilde as the spell checker. The homepage's example run and agent replay are recorded again with Tilde in place of CSpell, and the adapter guide compares the two on the 9,310 files of the Lumen repository: 0.34 seconds for Tilde and 15.2 seconds for CSpell.

## 0.6.0

### Minor Changes

- Document the Pawl 1 integration and show how to run Pawl as an explicit repository task with the `pawl-json` parser.

- Introduce the Quality 3 branding and upgrade to Lumen 6.1 with self-hosted Inter, copy feedback for example commands, and horizontal scroll cues for long commands. Update Astro to 7.5.1 and OG to 1.2.2.

- Search the guides from the header with Lumen SearchDialog (Ctrl K or Command K), using an index built from the guides at build time. Section headings get Lumen HeadingAnchor permalinks, and long guides get a back-to-top control.

- Add the "Upgrade to Quality 3" guide: version pins, `quality ci github`, the `pawl-json` task, output in agent sessions, new commands, and rollback.

- Add an interactive companion section with setup examples for existing linting tools,
  Pawl, and running the complete repository gate.

- Clarify repository validation as Quality's role, with category-first homepage examples
  and an optional Pawl recommendation for linting and formatting policy.

- Output made for whoever runs Quality, and Pawl's findings in its report.

  - **People.** In a terminal, `quality check`, `format`, and `fix` show a live list of the tools while they run, then each tool with a mark and its time, each diagnostic with the line of code it points at, and a pass or fail badge with the counts and the time. `quality doctor` marks each tool, puts the tools a repository does not use on one line, and says when Pawl runs the JavaScript engines. `--help` and errors have colors. Pipes and logs keep the plain report.
  - **Coding agents.** Quality recognizes Claude Code, Cursor, Codex, Gemini CLI, Amp, Qwen Code, Augment, Cline, OpenCode, and Antigravity by the variables they set, and the shared `AGENT` and `AI_AGENT`. An agent gets `--format agent` from `check`, `format`, `fix`, and `doctor` unless `--format` or a machine-readable `output` in `quality.yml` says otherwise, and `--help` without colors. `QUALITY_AGENT=0` or `1` settles it.
  - **Editors.** `--format editor` prints `path:line:column: severity: message [rule]` lines for editor problem matchers. `output: editor` is accepted in `quality.yml`.
  - **Rust and CSpell output.** The generic parser pairs a Rust `warning:` or `error[E0308]:` heading with its `-->` location and takes Clippy's lint name from its help link, so Clippy findings carry a position and a rule. A `path:line:column - message` line, as CSpell prints it, keeps its column, and CSpell's suggested spelling stays in the message.
  - **Site.** The homepage replays a real run: a coding agent changes Rust and TypeScript, runs `quality check --changed`, and fixes what Clippy, CSpell, and Pawl report, with a panel of the tools and their times beside it.

## 0.5.0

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

## 0.4.0

### Minor Changes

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
- Add structured diagnostics to local hook failures, enforce optional `.quality-version` pins, and provide versioned metadata-only Local CI history, show, and comparison commands with published JSON schemas.

### Patch Changes

- Upgrade the documentation site to Astro 7.4.12, including the fixes for
  GHSA-r3h5-4585-7x3w and GHSA-mh32-jxcr-mh9f. The development workspace and site
  build now require Node 22.23.4 or later; native CLI compatibility and the Action's
  Node 24 runtime are unchanged.
- Parse structured analyzer output independently from stderr and refuse incomplete reports even after a successful exit. Bound fallback diagnostics, preserve complete alternate-format overrides, and ignore informational typos binary-file events.

  Migration: generic `style` findings now use the published `info` severity. Review and recreate baselines containing these findings because their fingerprints change. Unreadable structured reports fail with `tool-output-unreadable`; fix the analyzer or increase the capture limit before accepting a baseline.

  Retain 20 metadata-only local CI runs per hook, compare matching executed commands and directories by default, and omit duration deltas for skipped steps. Tail capture preserves complete line boundaries and retries interrupted reads.

## 0.3.1

### Patch Changes

- Keep mobile navigation responsive while its dialog controller downloads by using native dialog commands. Verify early pointer and keyboard activation, dismissal, and the loaded Lumen fallback.

## 0.3.0

### Minor Changes

- Refresh the documentation with Lumen 4, Quality's blue identity, responsive navigation, accessible code examples, page transitions, and complete guide navigation. Upgrade compatible dependencies and address known dependency vulnerabilities. Preserve operational CLI errors in the GitHub Action when no SARIF report was written, and restrict release and deployment workflows to merged main commits. Remove an unused internal helper without changing stable CLI contracts. Pilot affected repository validation with full release checks, conservative fallbacks, and recorded local benchmarks. Patch audited transitive dependencies and rebuild the Action distribution. Align the private development workspace with its existing Node.js 22.19.0 dependency minimum.

### Patch Changes

- Keep the homepage heading inside its container with enlarged text and wider platform fonts. Strengthen browser coverage to verify text enlargement and heading containment before checking page overflow.

## 0.2.0

### Minor Changes

- [#53](https://github.com/santi020k/quality/pull/53) [`5224439`](https://github.com/santi020k/quality/commit/5224439c6dcbf1d79670dec192cb60fd5e61359e) Thanks [@santi020k](https://github.com/santi020k)! - Add compact, bounded `agent` output for checks and doctor reports, with file-grouped diagnostics, separated environment failures, focused rerun commands, and documentation for AI coding-agent workflows.

## 0.1.0

### Minor Changes

- [#51](https://github.com/santi020k/quality/pull/51) [`11403a8`](https://github.com/santi020k/quality/commit/11403a8a68d8b7838e0fddf2a0f92dc17598672b) Thanks [@santi020k](https://github.com/santi020k)! - Add local CI planning and execution for configured Git hooks, including pull-request workflow coverage, per-step and total wall time, bounded failure output, focused reruns, metadata-only Git history, versioned JSON reports, and published schemas.

## 0.0.4

### Patch Changes

- [#29](https://github.com/santi020k/quality/pull/29) [`974f82d`](https://github.com/santi020k/quality/commit/974f82d88e90939189fc3804024b199f3d6aed6e) Thanks [@santi020k](https://github.com/santi020k)! - Update installation, GitHub Action, and generated workflow examples to use the
  current 0.4.0 release.

- [#30](https://github.com/santi020k/quality/pull/30) [`e0e2881`](https://github.com/santi020k/quality/commit/e0e2881572c5a6d6ffab295a8b93feb9ce1872fc) Thanks [@santi020k](https://github.com/santi020k)! - Graduate quality to its first stable major release. Version 1 commits to the
  documented CLI, `quality.yml`, native report-schema, exit-code, and GitHub
  Action contracts while retaining the deterministic, AI-free checking path.

## 0.0.3

### Patch Changes

- [#24](https://github.com/santi020k/quality/pull/24) [`c7ddf51`](https://github.com/santi020k/quality/commit/c7ddf513ad1ff3022e2b1f8b18ae7bdbf4927698) Thanks [@santi020k](https://github.com/santi020k)! - Add bounded analyzer concurrency, configurable timeouts, retained-output limits,
  empty-policy protection, reliable fail-fast semantics, complete project
  discovery, atomic generated-file writes, and clearer GitHub Action operational
  failures.

- [#24](https://github.com/santi020k/quality/pull/24) [`c7ddf51`](https://github.com/santi020k/quality/commit/c7ddf513ad1ff3022e2b1f8b18ae7bdbf4927698) Thanks [@santi020k](https://github.com/santi020k)! - Detect installed CommitPrompt packages during initialization and preset generation, preserving existing commit-message policies, and enforce CSpell when validating the quality repository itself.

- [#24](https://github.com/santi020k/quality/pull/24) [`c7ddf51`](https://github.com/santi020k/quality/commit/c7ddf513ad1ff3022e2b1f8b18ae7bdbf4927698) Thanks [@santi020k](https://github.com/santi020k)! - Add minimal, recommended, and strict language-aware configuration presets for JavaScript, Rust, Swift, Kotlin, and GitHub Actions, including versioned upgrade metadata, safe diffs and updates, managed configuration merging, explicit framework packs, doctor compatibility reporting, and native setup guidance.

- [#24](https://github.com/santi020k/quality/pull/24) [`c7ddf51`](https://github.com/santi020k/quality/commit/c7ddf513ad1ff3022e2b1f8b18ae7bdbf4927698) Thanks [@santi020k](https://github.com/santi020k)! - Publish the documentation and configuration schema from the public Cloudflare-hosted quality domain.

- [#24](https://github.com/santi020k/quality/pull/24) [`c7ddf51`](https://github.com/santi020k/quality/commit/c7ddf513ad1ff3022e2b1f8b18ae7bdbf4927698) Thanks [@santi020k](https://github.com/santi020k)! - Version native JSON reports and publish their schemas, document stable contracts
  and exit codes, test portable behavior across Linux, macOS, and Windows, exercise
  representative real analyzers on a schedule, and verify the bundled Action
  against staged release assets before publication. Keep generated JavaScript
  presets internally consistent across ESLint, Prettier, CSpell, and Knip.

- [#24](https://github.com/santi020k/quality/pull/24) [`c7ddf51`](https://github.com/santi020k/quality/commit/c7ddf513ad1ff3022e2b1f8b18ae7bdbf4927698) Thanks [@santi020k](https://github.com/santi020k)! - Add first-class Codespell and Typos adapters with configuration detection, changed-file checks, safe fixes, normalized diagnostics, and single-spell-checker preset selection including Python projects.

- [#24](https://github.com/santi020k/quality/pull/24) [`c7ddf51`](https://github.com/santi020k/quality/commit/c7ddf513ad1ff3022e2b1f8b18ae7bdbf4927698) Thanks [@santi020k](https://github.com/santi020k)! - Add opt-in repository audit failure policies for invalid configurations,
  missing configurations, and missing required toolchains.

## 0.0.2

### Patch Changes

- [#22](https://github.com/santi020k/quality/pull/22) [`745e38f`](https://github.com/santi020k/quality/commit/745e38ffc5ea87eca373f92bd83ebc80759b49ea) Thanks [@santi020k](https://github.com/santi020k)! - Publish synchronized AI-readable documentation through `llms.txt`, `llms-full.txt`, a compatibility `llm.txt`, and per-page Markdown endpoints.
