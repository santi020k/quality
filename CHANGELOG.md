# Changelog

Every Quality release, newest first. `quality release version` writes each section
from the change files in `.changeset`, and the GitHub Release uses the same text.

## 6.1.0

### Minor Changes

- Keep independent pre-push passes across retries and explain cache misses and estimated time saved in the parallel hook helper.

- Measure local hook performance, reuse verified screenshots and warm Turbo tasks in an isolated checkout after commits.

- Report each TypeScript compiler error with its file, line, column and diagnostic code so editors and CI can point to the affected code.

- Reuse eligible pre-push checks across commits, qualify release pull requests in full when ready, show job timings in CI diagnoses, and get periodic warnings during slow deployments.

- Reuse passing source checks across local agent runs, pre-commit and pre-push when both hooks declare the same inputs and the working tree matches the index.

### Patch Changes

- Explain the project's pin after a parse error when a project command did not reach the pinned release. Migration and deployment audit commands keep their parse errors and never reach the pinned release. `quality pull` exits with `2` when `git pull` fails after the gate passed, and names Git's status.

- Keep failed checks visible when GitHub output mixes known findings with incomplete annotations.

- Show the first nonempty line of a GitHub annotation, including messages that start with a blank line or use carriage returns.

## 6.0.1

### Patch Changes

- Retry a rejected Claude review request once without the optional server-side fallback. Report whether token counting or review generation failed. Prepare Rust dependencies during CodeQL setup while keeping both language scans.

## 6.0.0

Start with the [Quality 6 upgrade guide](https://quality.santi020k.com/upgrading-to-quality-6/).
Run the Quality 6 binary from the repository root while the project still pins
5.x. `quality migrate` previews the changes without running project scripts.

### Major Changes

- **Convert legacy configuration.** Quality 6 rejects `custom` adapters and the old Way aliases. Replace `quality deploy migrate` with `quality migrate`. Use `quality migrate --write` to convert adapters, aliases and supported deployment revision steps together. Review the diff even if the audit exits with code 1. The command only edits `quality.yml`, and an old pin still blocks the upgrade.

- **Review automatic checks.** An omitted or null `profile` inherits the preset's profile or defaults to `recommended`. Automatic checks can run repository scripts, so review the migration preview before running checks in a trusted checkout. To opt out, set `profile: minimal` and explain why in `profile_reason`.

- **Explain exceptions.** Tasks and tools need a `reason` that is not blank for `enabled: false` or `required: false`. The same applies to `check: false` on built-in tools. The `off` and `reported` shorthands require an inherited reason. The migration reports missing reasons and leaves them for you to write.

- **Move repeated validation into required CI.** Run `quality deploy audit` to find source checks and duplicate builds in publication jobs. Establish CI coverage before removing those checks. Callers of `reusable-deploy.yml` must pass `validated-sha` from a required CI job. The shared pnpm CI workflow returns it after the configured command passes. Deployment verifies the restored site's digest against the checkout and workflow run before reuse.

- **Refresh hooks and integrations.** Run `quality hooks install` in each clone to replace launchers that rely on `GIT_EXEC_PATH` and install default hooks. Policies with an explicit hook list and no profile keep those events. The root Action requires CLI 5 or later and writes reports with `--sarif`. Local CI writes version 2 run files and still reads version 1.

- **Review reuse on retries.** Generated CI workflows enable caches automatically. `quality impact run` reuses passing checks with unchanged declared inputs by default. Use `--no-cache` for a fresh run. Runs with `--results` require explicit `--cache` for reuse.

### Minor Changes

- **Reuse validated sites.** The shared pnpm CI workflow can hand its checked site to deployment with `site-id` and `site-digest`. The new `actions/reuse-site` action verifies a release build for a separate deployment on the same main commit.

- Compare first attempts and retries across repositories with `quality deploy history --latest`. The shared site workflow can check built metadata before publishing and save a receipt for `quality deploy run --verify-only`. Recheck the live revision without uploading the site again.

- Preview the policy, CLI pin, managed `AGENTS.md` section and hooks with `quality init --dry-run`. Apply them with `quality init --setup` or omit parts with `--skip`. Setup preserves unmanaged hooks and instructions. Plain `quality init` writes only the policy.

- A configured `stack` adds `auto-stack`, and a configured `release` adds `auto-release`. With `quality-impact.json`, a regular check plans affected CI nodes including uncommitted edits without running those nodes. Human, agent and JSON reports show coverage, disabled checks, reasons and the next command. Run `quality check` before handoff and confirm coverage is complete.

- Use `quality perf release` to measure a pre-push hook, CI and publication together. The report counts overlapping jobs once, shows queue times and identifies the longest jobs and their slowest steps. It reads the files you supply and can enforce a time budget on passing runs for one commit.

- Give GitHub Actions readable names, flag unnamed steps during migration and show linked short commit IDs. Incremental CI can now verify the base in a planning step and keep run titles free of hashes.

- Declare required build files with `outputs` in `quality-impact.json`. Quality runs these nodes whenever selected and fails them if a declared file is missing, even when the command exits successfully. The incremental CI planner also validates output paths and rejects multiple producers for the same file.

- The parallel hook helper can reuse a passing whole-tree check on the next verified push to the same branch when only declared independent files changed (`pushKey({lineage: true})`). `verifiedPushBranch(cwd, env, record)` returns the destination branch of that verified fast-forward update so captures can be shared across local branch names, but it is not proof of clean inputs by itself. With `explain: true`, `cachedCheck` states why each check ran live or was reused. `passTime` dates a fresh pass from older evidence, such as reused screenshots, so `maxAge` and lineage reuse never make old inputs look newer. An optional `onReuse` callback verifies each reused pass against current references before it counts. Only a status of 0 keeps the original pass time, and only then does lineage evidence move to the new commit. Pass `maxAge: null` to reuse verified evidence without expiry. Numeric windows keep their behavior, and records with a zero, future or out-of-range time are never reused. Failed `quality ci local` and hook runs now end with the stopping step, the number of later steps that did not run and a rerun for that step only. Runs of two or more steps also name the slowest step.

  Compare local hook runs with a time budget using `quality ci history --hook pre-push --budget-seconds 900`. Only complete passing runs count. Runs that reach or exceed the limit show the slowest step and its share of elapsed time.

- Use `cargo install quality --locked` for new Rust installs. The `quality-cli` alias and incremental CI's `baseFromRunName` are deprecated. Use `baseFromPlanStep` for new workflows.

- Profile checks with `quality perf check`, review earlier runs with `quality perf history` and compare timings with `quality perf compare`. Inspect the working tree with `quality snapshot` and see which paths trigger full validation with `quality impact audit`. Checks that share inputs can now reuse file discovery and hashing during cache planning.

- Show how to reproduce failed conditional CI jobs without requiring skipped lanes. Named parallel hooks now report failed checks together. Source checks can reuse a pass across edits to explicitly unrelated files.

- The reusable pnpm workflow protects the Pawl policy on pull requests. With Pawl 2 it runs `pawl check --ci`, then compares the policy and baseline with the base commit using `--since <base> --protect-policy`. A weaker policy or larger baseline fails unless a reviewer other than the author approves the latest commit, so generated workflows now rerun on `pull_request_review`. The step also fails when the base commit or its history is missing, or when a pull request removes Pawl or moves it back to Pawl 1. Pawl 1 repositories pass with a warning. Set `pawl-policy-protection: required` to require Pawl 2. `docs/pawl-policy-protection.md` describes the contract that Pawl 2 must meet.

### Patch Changes

- Quality now recommends Lumen UI 7.2.0 in the stack check.

- Exact tool version checks now distinguish local prereleases such as 1.93.0-nightly from stable releases.

- Generated pnpm workflows now use Node.js 26 and pnpm 12.31.0 by default. To choose your own versions, set `.node-version` and `packageManager`. Without flags, `quality ci github` chooses the shared pnpm workflow only when it covers the project's setup. Projects that need macOS, Rust, Java, Tilde or the Swift analyzers, or name Node.js only in `.nvmrc`, keep the native workflow. The recommended and strict JavaScript presets now install Knip 6.59.0.

- Pre-push leaves a check to CI only for a push to github.com and only through workflow steps after one unconditional checkout of the pushed commit. Reused local passes also bind every inherited environment variable and the toolchain files a step resolves, and the step runs fresh when those files cannot identify the toolchain.

- The shared deployment planner now fetches historical files on demand for public repositories. It keeps the complete commit history for comparisons with the last deployment. Private repositories retain the full checkout.

- `quality deploy audit` now allows validation on pull requests and publication on pushes in the same job when their step conditions are mutually exclusive. The audit still flags validation if any publisher could run with it.

- Deployment history recognizes the named setup, checkout and artifact steps in the shared workflows. The deployment audit also recognizes Quality invoked by path or with a project root. In Quality 6, a deployment policy violation produces a failed check report, including requested SARIF output, and appears in the doctor report before any configured checks run.

## 5.3.0

### Minor Changes

- Check GitHub HTTPS push access before long runs and schedule independent device checks around prerequisites and exclusive resources.

- Schedule independent pre-push checks by estimated duration and use complete local Git comparisons for large incremental CI updates.

## 5.2.0

### Minor Changes

- Check and update exact Quality versions in readiness policies and include prerequisites in focused agent reruns.

- Export a standalone pre-push helper for bounded parallel checks and dependency-aware retries.

## 5.1.0

### Minor Changes

- Without a `quality.yml`, `quality check` now discovers and runs tests, builds and type checks locally and in CI. These commands run repository code, so use them only in trusted repositories. Preview them with `quality check --dry-run` or set `profile: minimal` in `quality.yml` to disable automatic checks.

- Existing configurations keep their behavior. Preview automatic checks with `quality init --upgrade`. New configurations created by `quality repositories apply` use the recommended profile.

- Run browser tests after UI edits and dependency audits after manifest or lockfile edits with `quality check`.

- Use `extends` to share checks from a local file, the built-in `"@santi020k/way"` preset, or an installed npm package such as `"@team/quality-preset"`. Inspect the effective policy with `quality config show` and preview equivalent overrides with `quality config simplify`.

- Write tasks and steps for hooks, releases and deployments as argument lists such as `[pnpm, test]`. Set a task to `off` to disable it.

- Preview a shorter configuration with `quality config simplify --compact`. Quality checks that the preview preserves the full policy before printing it.

- Shorten hooks with `uses: pawl-changed`, `uses: commit-check` and `uses: whitespace-check`. The compact configuration preview recognizes matching hooks and wraps long path lists across fewer lines.

- Group release and deployment paths on one line. Use `replace_all` to sync every version match in one or more files, and `worker: true` or `open_next: true` to deploy from the repository root.

- Group release tag settings under `tag`, sync matching Cargo manifests with `cargo_version`, and list deploy check paths relative to the host of `revision_url`.

### Patch Changes

- Use the pinned TypeScript 7.1.2 compiler for GitHub Action checks even when another compiler is on PATH. Keep the TypeScript 6 API available to the bundler.

## 5.0.0

### Major Changes

- Checks now fail on parsed diagnostics at or above the failure threshold even if the
  analyzer exits successfully. Both thresholds default to `warning`. Set
  `--fail-level error` to allow warnings or use `--strict` to include informational findings.
  `quality migrate` flags this change for review without blocking the upgrade.

- Replace `--report` with `--sarif` for check, format and fix, or `--json` for local CI.
  Use `quality doctor --format json` for environment reports. The Action rejects malformed
  SARIF. [Affected JSON reports](apps/site/src/content/docs/compatibility.md#stable-contracts)
  now require `schema_version: 2` and a boolean `ok`. Keep version 1 readers for saved Quality 4 reports.

- Run `quality migrate` to preview the upgrade and `quality migrate --write` to move
  `custom` analyzers into `tasks`. Quality 5 will continue to read the deprecated
  `custom` section until its removal in Quality 6. Review the resulting `quality.yml` before committing.
  See [the migration guide](docs/migrate.md) for workflow and script updates.

- Use `version` and `version-file` for Quality in workflows. The root Action reads the
  project's `.quality-version` unless you supply an exact release. Without a project pin,
  it uses the Action's release. Replace `latest` with a pin.

- Deploy targets with check.revision_url must declare revision_file or explicitly set external_revision: true when the platform supplies the marker. Run quality deploy migrate to preview shell marker conversions and add --write to apply them.

- Incremental CI no longer reads `INCREMENTAL_CI_FULL`. Pass `--full` to `plan` or set the Action's
  `full` input to `true` to force a full run. The Action accepts only `true` or `false` for `full` and
  passes it to `plan` as `--full`, so an inherited environment variable can no longer change the
  selection. `plan` fails with guidance when `INCREMENTAL_CI_FULL` is set to anything other than an
  empty value or `false`, so a requested full run is never silently skipped.

- Preview workflow policies with `quality ci readiness` and review unresolved job names before writing. On a version mismatch, Quality looks for the exact installed project release or a cached binary. Use `QUALITY_PIN_RESOLUTION=cache` to restrict resolution to your cache or `off` to retain the previous behavior.

- Incremental CI now requires each job to declare input paths, map to impact nodes with inputs or
  set `fresh: true`. Give each job and matrix lane a unique display name. The gate rejects empty
  or malformed selections.

  Jobs covering several nodes can use `"nodes": ["rust", "site-build"]` to combine their inputs.
  An always-run prerequisite forces a fresh run. Keep `node` for single mappings. The existing
  `plan` and `gate` commands, outputs and version 1 graphs still work. See the migration table in
  `docs/incremental-ci.md`.

- Upgrade Knip to 5.64.0 or later before using the default adapter. Quality now requests
  the GitHub Actions reporter for structured findings without checking the installed
  version first. Custom `check_args` still replace the defaults.

- Share worker capacity automatically between concurrent checks and propagate the tightest limits to nested tools. Set QUALITY_MACHINE_JOBS for shared capacity and QUALITY_JOB_BUDGET for a single run. Release validation records command timeouts and accepts explicit failure causes from reporters. Inspect the infrastructure and classification fields in flaky reports before retrying a failure.

- Quality now validates `.quality-version` with the release parser. Remove leading zeros
  from version numbers and numeric prerelease identifiers, for example by changing
  `05.0.0-rc.01` to `5.0.0-rc.1`. Oversized major, minor, or patch numbers now produce
  an error instead of being skipped during comparison. The `setup-quality` and `check-pr-title`
  Actions enforce these limits and reject a `v` prefix in the file. Their explicit `version`
  inputs accept tags such as `v5.0.0`.

- Incremental CI rejects job, lane, step and matrix keys that differ from a sibling only by case,
  such as `Lint` and `lint`. GitHub Actions treats them as the same output or expression key. `plan`
  and the matrix key `lane` are reserved in any case. The gate also rejects selections that repeat
  a job id in a different case. Unique mixed-case ids still work. See the migration table in
  `docs/incremental-ci.md`.

- Run incremental CI planning, required gates and offline scenarios with `quality ci incremental`. Use the shared impact-jobs Action to assign and execute graph commands. Replace direct imports of repository scripts with the CLI or pinned Actions. The incremental commands require Node.js 20 or newer.

### Minor Changes

- Incremental CI now reports how many jobs, lanes and steps it reran or reused, why each rerun was
  needed, and an estimate of the runner time saved. The estimate uses the job and step durations
  from the earlier run that allowed the reuse, and counts each job or lane only once. The plan adds a
  `metrics` output, includes `metrics` in `selection`, and shows a summary under the reason table.
  Existing outputs are unchanged.

- Git hooks now run an installed release that satisfies `.quality-version`, even when an older Quality comes first on `PATH`. A project that pins 5.0.0 no longer fails every commit because 4.x is installed globally. The launcher tries the project's npm install, the per-user cache in `$QUALITY_HOME/versions/<pin>`, and then each `quality` on `PATH`. It skips binaries inside the checkout, a committed `node_modules`, and cached binaries that other users could replace. `quality hooks status` reports launchers written by older releases, `quality hooks install` reports them as `Updated`, and it removes a leftover managed `pre-pull` launcher, which Git never runs. Run `quality hooks install` once with Quality 5 to update existing launchers. See `docs/hook-upgrade.md`.

- Incremental CI can now reuse results from workflow runs with up to 1000 jobs. The planner reads
  job results in pages of 100. If the pages disagree on the job count, are incomplete or list a job
  twice, it runs every job. Offline fixtures simulate the same pages.

- Set `maxAgeHours` from 1 to 168 to control how long incremental CI can reuse successful pull
  request checks. The default stays at four hours. Use `ageHours` in offline scenarios to test
  when a job or matrix lane will run again.

- When `.quality-version` is invalid only because of a `v` prefix or leading zeros, the error now names the corrected version and the command that writes it, for example `5.0.0-rc.1` for `05.0.0-rc.01`.

- Test incremental CI rules offline with pull request scenarios that specify changed files, previous failures and expected jobs.

- Run `quality migrate --dry-run` to see what a repository needs before it moves from Quality 4 to 5.
  It checks the `.quality-version` format, previews the deploy revision conversion, validates
  `quality.yml`, checks the installed Knip version, and validates `.github/incremental-ci.json`
  with the bundled planner. It never changes files, and it runs even when the pin is invalid or
  names Quality 4. Add `--format json` for machine-readable output. It exits with 1 while any
  action remains.

### Patch Changes

- Quality honors flags from the pinned CLI, protects symlinked readiness policies and preserves verification steps during deploy migration. Incremental CI recognizes absolute config paths, and deployment workflows use the Quality 5 version parser.

- Review exclusions now handle filenames with spaces, directory names and root-relative patterns. Preset migration refuses to replace a symlinked quality.yml.

## 4.7.0

### Minor Changes

- Run fresh release checks with `quality release validate` and find tests that both pass and fail on the same commit with `quality ci flaky`.

- Check release readiness, compare local tools with CI requirements and diagnose failing pull request jobs using GitHub or offline evidence.

- Incremental CI can use quality-impact.json to select jobs. Deployments can write the planned commit to a JSON file before a chosen step. Task and hook presets reduce repeated commands, and doctor and repository audits suggest configuration improvements.

- Incremental CI lets pull requests reuse successful GitHub Actions jobs when their inputs are unchanged, including on release branches.

### Patch Changes

- Changed-file mode keeps staged paths when local edits undo them. Formatting and fixes now follow linked configuration files like checks do. Prettier reruns for changes to .editorconfig and .prettierignore, and TypeScript analyzers recognize split project configurations.

- Git hooks run the Quality that a project installs from npm, even when `quality` is not on `PATH`. Before, that project could not commit. Run `quality hooks install` again to update the launchers.

## 4.6.0

### Minor Changes

- Add `quality stack update`, which raises outdated santi020k tools to the recommended versions in `package.json`, pnpm catalogs, `.quality-version`, and workflows, including Actions pinned to a commit. Use `--dry-run` to preview the changes, or name the tools to update. Frozen versions stay as they are. See [the guide](https://quality.santi020k.com/stack/#update-the-versions).

- Quality now recommends [Pawl 1.2.0](https://pawl.santi020k.com/changelog/) with Biome 2.6.12, and [Lumen 7](https://github.com/santi020k/lumen/blob/main/docs/migrating-v6-to-v7.md). Presets pin that Pawl and Biome, Knip 6.57.0, CSpell 10.7.0, and Typos 1.53.0. `quality stack check` reports an older Pawl or Lumen as outdated and fails until you update it or add an exception. `quality preset update --dry-run` shows what changes in a repository that uses a preset.

### Patch Changes

- Workflows from `quality ci github` use `actions/setup-java` 6.3.0 and the current CodeQL Action. `setup-java` 6.3.0 no longer turns Java compiler output into annotations by itself; add `problem-matcher: true` to its step to keep them. The reusable deployment and review workflows now run the shared actions from Quality 4.5.1.

- `actions/inspect-metadata` no longer fails with `santi-og: not found` when the job installed `@santi020k/og` only as a dependency of another package. It ignores the repository's `node_modules` and `.npmrc`, and still runs in the job's working directory.

## 4.5.1

### Patch Changes

- The guides now use Site 1.0.0 so keyboard users can scroll wide tables with the arrow keys and screen readers can distinguish them by name. CLI and GitHub Action behavior is unchanged.

## 4.5.0

### Minor Changes

- Compare deployment history, suggest shared checks, verify website artifacts and key tool caches by locked dependencies.

## 4.4.0

### Minor Changes

- Share read-only review and deployment workflows, verify generated files and deployment artifacts, and report phase timings. Enforce stack policies, migrate renamed rules safely, inspect toolchains, find duplicate scripts and budget nested workers.

### Patch Changes

- Quality now recommends Commitprompt 2.1.0 for repository instructions, editor setup and commit validation.

## 4.3.0

### Minor Changes

- `quality instructions --format agents` adds a "Pull requests" section. It tells agents to fill in the repository's pull request template, write the summary from the branch, use `quality impact plan` and `quality release status` when they are configured, and report a check as passed only after running it on the final commit.

- `setup-pnpm` and the reusable pnpm workflow accept `cache-save: default-branch`, which saves the pnpm store only on the default branch. Other refs restore the store for their lockfile, or the newest default-branch store when the lockfile changed, and save nothing, so pull requests no longer push the default branch's caches out of the repository's limit. The default, `always`, keeps the current behavior. See [Recommended consumer workflow](https://quality.santi020k.com/github-actions/#recommended-consumer-workflow).

## 4.2.0

### Minor Changes

- Actionlint runs in every repository that has GitHub Actions workflows. Before, it ran only with an actionlint configuration file or a workflow that mentioned it, so most repositories never checked their workflows. Found only through the workflows, it is optional, so a machine without actionlint is not blocked; set `required: true` under `tools.actionlint` to require it. `quality init` and `quality ci github` include it for such repositories.

- `quality check --dry-run --format json` prints the check plan as JSON, and `--dry-run --github-output` writes `any`, `checks`, and one `true` or `false` per check to `GITHUB_OUTPUT`, so a workflow can prepare only what the selected checks need instead of searching the text plan; a check named `any` or `checks` fails it instead of overwriting a summary output. `--explain` now implies `--dry-run`. See [`quality check`](https://quality.santi020k.com/commands/#quality-check).

- `quality deploy plan --head <ref>` plans for another commit than `HEAD`, so you can check what a past commit would deploy without a checkout. `quality deploy record --revision <ref>` records an earlier commit, such as the one production already serves when a repository adopts `quality deploy`. A target without a recorded deployment now says that this is its first deployment. See [Preview a deployment](https://quality.santi020k.com/deployments/#preview-a-deployment).

- `quality doctor` warns when `quality.yml` configures Git hooks that are not installed, and shows `quality hooks install`, so a fresh clone no longer looks ready while no hook runs. The warning keeps the exit status and is left out when `CI=true`. In a repository that Pawl manages, the plain report shows Biome, Oxlint, ESLint, and Prettier as run by Pawl instead of not detected.

- `quality-impact.json` accepts a `$schema` key, so editors can validate it, and `quality impact plan --github-output` writes `any`, `nodes`, and one `true` or `false` per node to `GITHUB_OUTPUT`, so a workflow no longer needs `jq` to decide which jobs run; a node named `any` or `nodes` fails it instead of overwriting a summary output. A missing impact configuration names the file and where to read about it.

- A newer Quality release runs with a warning when `.quality-version` names an older release of the same major version, so you can inspect a project and move it forward before you change the pin. Hooks run under any newer release, so a merge or the commit that updates the pin is no longer blocked. Every refusal from a newer CLI now also shows the command that updates the pin. See [Pin the project version](https://quality.santi020k.com/getting-started/#pin-the-project-version).

- Add reusable workflows for the pull request title, CodeQL, dependency review and the Infisical OIDC check, so repositories call them instead of keeping copies.

- The new `santi020k/quality/actions/setup-quality` action installs the release that `.quality-version` pins, prereleases included, checks its SHA-256 checksum and its `--version`, and works on Linux, macOS, and Windows runners. Projects that copied a `setup-quality` action into `.github/actions` can use the shared one instead. See [Install the pinned Quality](https://quality.santi020k.com/github-actions/#install-the-pinned-quality).

- `quality stack check` lists every tool it considered. A tool's own source repository, a package built in the workspace (`workspace:*`), and Commitprompt covered by `quality commit check` show as ready with a note that says why, instead of disappearing from the list and the counts. A task or hook that runs Commitprompt, Pawl, `santi-og`, or Astro Doctor without a package counts as a use with an unknown version, instead of "not used". A repository without a `package.json`, such as a Homebrew tap, no longer gets Pawl, Commitprompt, OG, and Lumen UI recommended.

- Tasks and hook steps accept `env`, a map of environment variables for their command, so a command such as `brew style` or a Swift build no longer has to run through `env` or `sh -c`, and `quality doctor` checks the real executable. A task's `env` can also override the `NO_COLOR=1` that Quality sets. See [tasks](https://quality.santi020k.com/configuration/#repository-tasks).

- A task may use a built-in adapter's ID, such as `knip`, when `tools.knip.enabled: false` turns the adapter off; the task then replaces it. Otherwise the error now says to rename the task or disable the adapter, instead of only "conflicts with another configured adapter".

### Patch Changes

- `quality baseline create` ends `.quality-baseline.json` with a newline, so Biome, Prettier, and `.editorconfig` no longer report the file it writes as unformatted.

- `quality release version` puts the pull request or commit link at the end of an entry's first paragraph, not after its first line, so a wrapped change file reads as one sentence, and it leaves out a link to a commit that no remote branch has, which a squash merge would discard. `quality release check --help` and the release guide say that `check` is for a prepared release and that pull requests use `release status --since` and `release sync --check`.

- Clearer `quality check` output: a skip reason mentions deleted files only when the change set has some; the generic parser no longer reads times such as `13:42:02` or `2026-12-17 20:16:27` in build and test logs as file locations; a report cut short by the output limit names the task's `max_output_bytes` setting; and the agent report's cache line counts reused results without a misspelled plural.

- Generated workflows fit the repository better. `quality ci github --install` and `quality release workflow` use the same `pnpm/action-setup` and `actions/setup-node` commits as `setup-pnpm`, and read Node.js from `.node-version` or `.nvmrc`. `quality release workflow` installs the Quality that `.quality-version` pins and no longer installs analyzers, such as actionlint, SwiftLint, or Tilde's languages, that a release job never runs.

- The Knip adapter reads Knip's annotation report, so each finding has its file, line, severity, and issue type, such as `knip/unused-dependencies`, and `quality baseline create` accepts it. Before, Quality parsed Knip's default table, put the package name into the path and the column into the message, and refused to baseline Knip. The reporter needs Knip 5.64.0 or later; with an older Knip the adapter runs plain `knip` as before.

- The `santi-og` adapter runs only in a workspace that configures `@santi020k/og`, with an `og.config.*` file, `scripts/og.config.mjs`, `scripts/generate-og-images.mjs`, or a `santi-og` key in `package.json`. A workspace that only imports the library no longer fails `quality check` with "no config".

- `quality ci github --shared-ref` now passes `quality-version` to the reusable pnpm workflow, from `.quality-version` or else the running release, so the generated caller installs Quality instead of running without it. The reusable workflow accepts a prerelease such as `v4.3.0-rc.1`, like `.quality-version`. A commit reference gets its release as a comment, which `quality stack check` reads.

- `quality commit check --since` suggests fetching more history only in a shallow clone. In a full clone, a revision that does not exist, such as `HEAD~80` on a short branch, is reported as missing from the repository.

- A managed hook passes with a note when the checkout it runs in does not configure that event in `quality.yml`, or has no `quality.yml`. Git shares one hooks directory between all worktrees, so a commit in a worktree of an older branch no longer fails with "hook is not configured". Called directly, such as from CI, `quality hooks run` still fails for an unconfigured or misspelled event and lists the configured ones. Launchers from `quality hooks install` now name their event, and older launchers keep working.

- When `core.hooksPath` blocks `quality hooks install` or `quality hooks status`, the error names `git config --unset core.hooksPath`, and says when the folder no longer exists, as after removing Husky, so Git runs no hooks at all.

## 4.1.0

### Minor Changes

- Raise the output limit for one task or custom adapter with `max_output_bytes`. Quality keeps the larger of it and `--max-output-bytes`, so a structured report that grows with the repository, such as `santi-og audit --json` on a large site, is not cut short. See [tasks](https://quality.santi020k.com/configuration/#repository-tasks). ([#82](https://github.com/santi020k/quality/pull/82))

### Patch Changes

- `quality stack check` recommends OG 2.0.1, which measures WebP social images correctly, so a project on OG 2.0.1 is no longer reported as newer than the tested version. ([#84](https://github.com/santi020k/quality/pull/84))

## 4.0.1

### Patch Changes

- Hook steps no longer inherit the variables with which Git tells a hook where its repository is, such as `GIT_DIR`. Git sets them in a linked worktree, so a step that ran Git in another directory, such as a test that creates a repository, changed the repository of the hook, and `git init` marked it bare. Each step now finds its repository from its own directory, as in CI. A `pre-commit` step still gets the temporary index of `git commit -a` or `git commit <paths>`, so it checks what the commit will contain. ([8a6ffa1](https://github.com/santi020k/quality/commit/8a6ffa1316d973f089aa5dc5abdd7efb10cd698b))

## 4.0.0

### Major Changes

- Version, tag, and publish packages with `quality release`. ([4c7ba53](https://github.com/santi020k/quality/commit/4c7ba53cd2bd0cc4df9715e0e7240e65c6cd8050))

  It turns change files into versions, changelogs, annotated tags, GitHub Releases, and npm packages, keeps a release pull request up to date, and can be rerun safely. `quality release init` converts a Changesets configuration and keeps its pending change files. See the [releases guide](https://quality.santi020k.com/releases/).

  In an npm or pnpm workspace, `release: { workspace: true }` can be the whole configuration. npm packages are published in dependency order and confirmed on npm before any tag is created. Quality starts the required checks on its own pull request without an extra token, `quality release add` asks for what you leave out, and each pull request shows what merging it releases.

  Migration: existing configuration, commands, and reports work unchanged. Update `.quality-version`, the Action, and CI together before adding a `release` section, because Quality 3 rejects it. Follow [Upgrade to Quality 4](https://quality.santi020k.com/upgrading-to-quality-4/).

- Set up [Pawl](https://pawl.santi020k.com) from the JavaScript presets. It replaces the generated ESLint and Prettier configuration and `@santi020k/eslint-config-basic`.

  Migration: nothing changes until you run `quality preset update`. It removes the files it generated only if you have not edited them. See [Move JavaScript presets to Pawl](https://quality.santi020k.com/upgrading-to-quality-4/#move-javascript-presets-to-pawl).

### Minor Changes

- Check commit messages without Node.js. `quality commit check` enforces Conventional Commits in a `commit-msg` hook, on a pull request title, or on every commit of a branch. It reads Commitlint rules from JSON and YAML files, or from the new `commit` section of `quality.yml`, and matches Commitlint's results. `quality init` adds the hook when a repository has rules it can read. See [commit messages](https://quality.santi020k.com/overview/#commit-messages).

- Run the [Tilde](https://github.com/santi020k/tilde) spell checker. Quality detects `tilde.toml`, checks changed files, and refuses a report that was cut short. It runs the `tilde` that `@santi020k/tilde` installs in `node_modules/.bin`, or else the one on `PATH`. It reports unknown and forbidden words, and leaves Tilde's spelling suggestions out of findings so baselines still match after a dictionary update. It keeps Tilde's cache in `.quality/cache/tilde/`, so a check reads again only the files that changed since the last one and reports the same findings; `tools.tilde.cache: false` turns it off. Presets keep an existing Tilde configuration, and generated workflows install Tilde 1.1.0 and the languages that `tilde.toml` names. When the root `package.json` lists `@santi020k/tilde` and the workflow installs dependencies from a lockfile, the workflow downloads nothing and runs `tilde install` with the package manager, for example `pnpm exec tilde install`, so the lockfile is the only source of Tilde's version. Yarn repositories that use Plug'n'Play keep the download, because it writes no `node_modules/.bin`. ([b6ddf90](https://github.com/santi020k/quality/commit/b6ddf906808121d2b9b13f7c21fc9c96800bb007))

- Presets choose the [Tilde](https://github.com/santi020k/tilde) spell checker for JavaScript, Python, Rust, Swift, and Kotlin, in place of CSpell, Codespell, and Typos. They write a starting `tilde.toml` only when it is missing, so it belongs to the repository from the start and `tilde ignore` can add its words. JavaScript repositories get `@santi020k/tilde` as a pinned development dependency, and Quality runs Tilde from `node_modules/.bin`. A repository that already runs CSpell, Codespell, or Typos keeps it, and a preset no longer writes a second configuration next to one the repository wrote.

  Migration: nothing changes until the repository has a `tilde.toml`. Run `tilde import cspell.config.yaml`, or add a `tilde.toml`, then `quality preset update`. It removes the spelling file that a preset generated, if you have not edited it, and turns that adapter off. See the [spelling policy](https://quality.santi020k.com/presets/#spelling-policy).

- Compare a repository with the recommended santi020k tools using `quality stack check`. It reports outdated, incompatible, and deprecated versions, and tools that are installed but not set up in `quality.yml`. It works offline, changes no files, and also runs where `.quality-version` pins another release. `quality stack list` prints the recommended versions. See [the santi020k stack](https://quality.santi020k.com/stack/).

- Deploy only what changed in a monorepo with `quality deploy`. It compares each target with its own last successful deployment, so a failed one stays pending. It follows workspace packages, `turbo.json`, and the dependencies each app installs, builds the selected apps in one Turbo run, and runs your deploy commands in order. It can then check that the live site responds and serves the new commit. Turborepo is optional. The plan needs no installed dependencies. See the [deployments guide](https://quality.santi020k.com/deployments/).

- Read `santi-og audit --json` and `santi-og inspect --json` with the `santi-og-json` parser. A repository task can now report built-site metadata and social image problems with their severity, audit code, and route, and problems on deployed pages with their URL. With `--sitemap`, inspection also reports checks that compare pages and pages that could not be fetched. See [built-in adapters](https://quality.santi020k.com/adapters/#built-in-adapters).

- Check the social and search metadata of live pages with the shared `actions/inspect-metadata` Action. Run it after a deploy or on a schedule. It runs the [`@santi020k/og`](https://og.santi020k.com/docs/) inspector without adding it to your dependencies, can also inspect the pages in each site's sitemap, and fails the job on errors and, by default, warnings. See [inspect production metadata](https://quality.santi020k.com/github-actions/#inspect-production-metadata).

- Install Quality with npm, or with a one-line installer. `pnpm add -D @santi020k/quality` installs the binary for your platform from an optional dependency and runs no install script, so a JavaScript project pins Quality like its other development tools. `curl -fsSL https://quality.santi020k.com/install.sh | sh`, and `irm https://quality.santi020k.com/install.ps1 | iex` on Windows, install the latest release after checking its SHA-256 checksum, or the version you pass. `install.sh` still accepts the repository first, as earlier instructions pass it. See [Getting started](https://quality.santi020k.com/getting-started/).

- Install Quality from crates.io with `cargo install quality --locked`, or download the release binary with `cargo binstall quality`. The `quality-cli` crate installs the same command. See [With Cargo](https://quality.santi020k.com/getting-started/#with-cargo).

### Patch Changes

- Bundle `semver` 7.8.6 in the Action to fix a [denial of service in version range parsing](https://github.com/advisories/GHSA-rfgr-cjwv-66j6). ([8a9f274](https://github.com/santi020k/quality/commit/8a9f274887e86f80ad0e2c31d743e4df947cbd89))

- Reports read more clearly. Counts use the right singular or plural. `impact plan` and `check --dry-run` print plain command lines and grouped reasons instead of internal values. Hooks, local CI, and repository reports share the colored marks of `check`, long tool names line up, and results are listed by name. A failure caused by findings that `--report-level` hides now says so.

- Generated workflows pin `oven-sh/setup-bun` and `actions/setup-java` to a commit, like every other action they use, so a moved tag cannot change what runs. Dependabot updates them with the version in the comment.

- Project detection skips folders that Git ignores and nested checkouts, such as agent worktrees, so local runs match CI. Output piped into a reader that stops early, such as `head`, ends quietly instead of with a panic.

- PR reviews from `actions/review` read without scrolling sideways. Long lines wrap at 100 characters, and the provider, model, and token usage move to small print below the review, with thousands separators. The model is asked for plain text without Markdown, because the review is shown literally.

- PR reviews from `actions/review` review code, not generated files. Build output, lockfiles, source maps, minified files, logs, images, fonts and archives are left out of the diff, and the model gets only their names. The new `exclude` input adds patterns in `.gitignore` style, and `!` brings a file back. Diffs of up to 32 MiB are read, so a large release can be reviewed with a higher `max-input-tokens`. See [review a large release](https://quality.santi020k.com/ai-agents/#review-a-large-release).

- PR reviews from `actions/review` no longer report a file as missing because the diff does not show it. The model also gets the names of the files in the pull request's head commit, starting with the folders of the changed files, in about a tenth of `max-input-tokens` and at most 32 KiB. When a problem depends on code it cannot read, it says what to check instead of reporting a defect. See [review pull requests](https://quality.santi020k.com/ai-agents/#review-pull-requests).

- PR reviews from `actions/review` no longer skip a pull request above `max-input-tokens`. The largest changed files are left out until the provider counts no more than the limit, the model gets their names, and the review lists up to ten of them above its text. A review is skipped only when no changed file fits next to the Quality findings and the file list.

- PR reviews from `actions/review` finish on models that reason before they answer. `max-output-tokens` now defaults to 16,000, because reasoning counts toward it, and generation may take up to ten minutes. A skipped review names the provider's stop reason, such as `max_tokens`, and a failed one names the provider's error type, such as `insufficient_quota`. With Claude, a review that a safety classifier declines falls back to the model Anthropic recommends, and the usage line names both models and counts every attempt. See [run more than one reviewer](https://quality.santi020k.com/ai-agents/#run-more-than-one-reviewer).

## 3.0.0

### Major Changes

- Run Pawl 1 as an explicit repository task with the `pawl-json` parser. Quality reports file findings and setup failures, respects Pawl's warning budget, and leaves baseline management to Pawl.

  Quality 3 also introduces new branding across the documentation and GitHub Action. The documentation uses Lumen 6.1 with self-hosted Inter, site search (Ctrl K or Command K), section permalinks, copy feedback for example commands, and horizontal scroll cues for long commands. A new guide covers upgrading from Quality 2.x.

- Workflow generation now requires `quality ci github`. Move `--install`, `--shared-ref`, `--command`, and `--force` after `github` in existing scripts.

### Minor Changes

- Limit frozen pnpm installs to a workspace and its dependencies with the optional `install-filter` input on the shared setup Action or reusable CI workflow.

- Run independent checks concurrently with `--fail-fast`. The GitHub Action accepts `fail-fast: true`, and generated standalone workflows cancel superseded PR runs.

- Add an optional PR review Action for OpenAI, Anthropic, and Gemini. It reviews the diff and Quality SARIF findings with configurable token limits, reports usage, and can post a comment on the reviewed commit.

- Generate pnpm workflows with an explicit PR command, a default-branch Turbo cache, and full merge-queue checks. The shared workflow supplies the PR base and tested merge commit to Turbo. Site deployments install only the documentation workspace and its dependencies.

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

- Add `repositories audit --action-target <SHA>` to list the workflow files and shared Quality references that need updating for a rollout.

- Give every pre-push step the complete Git ref update stream. Enable `expose_push_range` to pass the verified commit range to affected-workspace checks on a clean fast-forward push.

- Run configured checks before pulling with `quality pull`. Git hooks and local CI start without scanning the source tree. Starter policies detect pre-pull scripts and use the locally declared Pawl for pre-commit checks when there is no repository pre-commit script.

- Report when Pawl exceeds its configured warning limit, including the warning count and the limit.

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

- [#47](https://github.com/santi020k/quality/pull/47) [`67fddb5`](https://github.com/santi020k/quality/commit/67fddb58e1fdcd1779685744498854d65e8b9567) Thanks [@santi020k](https://github.com/santi020k)! - Add opt-in task-output caching to the shared pnpm action and reusable workflow, document authenticated registry publishing with tested consumer examples, and improve repeat site-build and deployment caching.

- [#50](https://github.com/santi020k/quality/pull/50) [`1fc67f4`](https://github.com/santi020k/quality/commit/1fc67f4b6f2a754136eae778dd4626f28121b0ff) Thanks [@santi020k](https://github.com/santi020k)! - Include and deduplicate release notes from every released package in the root changelog.

- [#49](https://github.com/santi020k/quality/pull/49) [`e3063e7`](https://github.com/santi020k/quality/commit/e3063e709fc95e8dff645d0c8da789324daff414) Thanks [@santi020k](https://github.com/santi020k)! - Keep immutable GitHub Action commit annotations tied to the release that produced the pinned commit when synchronizing release documentation.

## 1.1.1

### Patch Changes

- Allow the shared pnpm setup action to configure package registries while keeping publishing credentials in consumer workflows.
- Generate root release notes from the versioned package changelog so future releases cannot publish an empty summary.

## 1.1.0

- Add a reusable, cross-platform pnpm CI workflow with optional Playwright setup,
  browser caching, failure artifacts, and immutable caller references.
- Add a composite pnpm workspace setup action so projects can remove repeated
  pnpm, Node.js cache, and frozen-install boilerplate without centralizing
  deployment credentials or production safeguards.
- Add `quality ci github --shared-ref --command` for generating compact shared
  workflow callers while preserving the existing standalone generator.
- Refresh vulnerable transitive dependencies; the release audit reports no known
  vulnerabilities.
- Keep playground verification isolated when release gates run from a linked Git
  worktree.

## 1.0.0

- Graduate the documented CLI, `quality.yml`, report-schema, exit-code, and
  GitHub Action contracts to the stable 1.x compatibility policy.
- Synchronize release examples and support language automatically when package
  versions change, and exercise every native archive before publication.
