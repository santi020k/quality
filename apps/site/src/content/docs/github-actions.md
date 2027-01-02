---

title: GitHub Actions
description: Run changed-file checks with annotations, summaries, and SARIF.
---

The official Action installs a verified `quality` release, checks pull-request changes, and writes native annotations and a job summary:

```yaml
name: Quality

on:
  pull_request:
  push:
    branches: [main]

permissions:
  contents: read
  security-events: write

concurrency:
  group: ${{ github.workflow }}-${{ github.ref }}
  cancel-in-progress: true

jobs:
  quality:
    runs-on: macos-latest
    steps:
      - uses: actions/checkout@v7
        with:
          fetch-depth: 0

      - uses: santi020k/quality@v6.1.0
        id: quality
        with:
          changed-only: true
          require-checks: true
          jobs: 4
          timeout-seconds: 120

      - name: Upload code-scanning results
        if: always() && steps.quality.outputs.sarif != ''
        uses: github/codeql-action/upload-sarif@536ab0cf61cdc964bbc218ac93b5274e7c297b2c # v4
        with:
          sarif_file: ${{ steps.quality.outputs.sarif }}
```

Starting with Quality 5.1, a checkout without `quality.yml` uses the recommended
profile. It can run repository scripts for tests, builds and type checks. Install
dependencies before the Action and run these scripts only in trusted environments.
Quality 6 also uses it for a `quality.yml` without `profile`.
Preview the commands locally with `quality check --dry-run`. To disable automatic
task discovery, set `profile: minimal` in `quality.yml` with a `profile_reason`
that says why. Quality 6 refuses `profile: minimal` without one.

Omitting `version` installs the release that `version-file` names. It defaults
to `.quality-version` in `working-directory`; when that default file is absent,
the Action installs its own release, so `santi020k/quality@v6.1.0` installs
the CLI with that same version. A `version-file` you set must exist. An explicit `version` must be one
exact release, with or without the `v` prefix (for example `v6.1.0`); prerelease
and build identifiers are supported. Quality 5 no longer accepts `latest`.
Downloaded and cached exact-version binaries are checked with `quality --version`
before checks run.

The Quality 6 root Action requires CLI 5 or later. A pin below 5 fails before
the Action downloads or runs a binary. Upgrade the pin before moving the Action
to `@v6`, or stay on `@v5` until then. See [Upgrade to Quality 6](/upgrading-to-quality-6/).

`report-level` and `fail-level` default to `warning`, so warnings appear and fail
the job, including those from an analyzer that exits successfully. Set
`fail-level: error` only for an intentional, documented migration period, or
`strict: true` to include information diagnostics.

The Action exposes `sarif`, `findings`, `tools`, and `duration-ms` outputs. Set
`sarif: ""` to disable the public report; counts still come from a private report
in the runner's temporary directory, removed after use. `tools` counts adapters
that actually ran, not passes reused from the result cache, and duration is
reported even if installation or execution fails. On pull requests the Action compares against `origin/$GITHUB_BASE_REF`;
on pushes without a base it checks the complete project.

To reuse task results between runs, restore the result cache before the Action
and let it prune what is saved. Include the runtime your checks use in the cache
key and every restore prefix. This example reads the installed Node.js version
after your Node setup step.

```yaml
- id: runtime
  shell: bash
  run: echo "node-version=$(node --version)" >> "$GITHUB_OUTPUT"

- uses: actions/cache@v6
  with:
    path: .quality/cache
    key: quality-cache-${{ runner.os }}-${{ runner.arch }}-node-${{ steps.runtime.outputs.node-version }}-${{ github.sha }}
    restore-keys: |
      quality-cache-${{ runner.os }}-${{ runner.arch }}-node-${{ steps.runtime.outputs.node-version }}-

- uses: santi020k/quality@v6.1.0
  with:
    cache-directory: .quality/cache
    prune-cache: true
```

`cache-directory` is relative to `working-directory`, is passed to the CLI as
`QUALITY_CACHE_DIR`, and is echoed as an absolute path in the `cache-directory`
output. Leave it empty to use the repository's own configuration.
`prune-cache: true` runs `quality cache prune` after the checks so the saved
directory stays bounded; a CLI without that command only produces a warning.
`no-cache: true` passes `--no-cache`. To keep pull requests from saving, use
`actions/cache/restore` on `pull_request` events and `actions/cache` on the
default branch. All three inputs default to the previous behavior.

An unsuccessful check may reflect policy findings or analyzer failures. When
the CLI cannot complete, the Action retains its exit code and error context. `require-checks`
defaults to true; `jobs`, `timeout-seconds`, and `max-output-bytes` expose the
CLI's execution limits. Set `fail-fast: true` to stop starting queued checks
after a failure reaches `fail-level`. Active checks finish. When a baseline
file is present, Quality runs the full selection before applying suppressions.

To review the diff alongside these findings, pass the SARIF report to the
optional AI review job. [Review pull requests](/ai-agents/#review-pull-requests)

## Generate a standalone workflow

Generate a workflow with an explicit installation command:

```bash
quality ci github --install \
  'cargo install --git https://github.com/santi020k/quality --tag v6.1.0 --locked'
```

The generated workflow:

1. Checks out complete Git history for change detection.
2. Selects macOS for Swift repositories and Linux otherwise.
3. Sets up the detected package manager, Node.js from `.node-version` or `.nvmrc`
   when the repository has one, and installs frozen dependencies. Its actions use
   the same commits as `setup-pnpm`.
4. Sets up detected Rust, Java/Gradle, SwiftLint, SwiftFormat, Actionlint, and
   [Tilde](/adapters/#tilde) requirements.
5. Installs `quality` using the command you supplied.
6. Runs `quality doctor` to expose environment problems.
7. Checks pull-request changes against the base branch.
8. Emits native GitHub annotations and uploads SARIF to code scanning.

## Reuse pnpm CI

The repository also publishes a reusable pnpm workflow for build, test and browser
jobs. Without flags, `quality ci github` chooses it for a root pnpm lockfile only when it
covers the project's setup. Projects that require macOS, Rust, Java, Tilde,
actionlint or the Swift analyzers keep the native workflow. So do projects that
specify their Node.js version only in `.nvmrc`. Generate a compact caller with the CLI:

```bash
quality ci github \
  --shared-ref '<reviewed-release-commit-sha>' \
  --command 'pnpm run verify'
```

For a Turborepo workspace, keep root checks in the PR command and let Turbo select the affected packages. Substitute the scripts and task names your repository actually defines.

```bash
quality ci github \
  --shared-ref '<reviewed-release-commit-sha>' \
  --command 'pnpm run verify' \
  --pull-request-command 'pnpm run check:root && pnpm exec turbo run check test build --affected' \
  --turbo-cache
```

The generated caller fetches full Git history and passes `version`, read
from `.quality-version` or else the running Quality release, so CI installs the
same Quality that hooks and contributors run. A commit `--shared-ref` gets the
release as a comment beside it, such as `@<sha> # v6.0.0`, which
[`quality stack check`](/stack/) reads. For the PR command the shared workflow sets `TURBO_SCM_BASE` to the event's base commit and `TURBO_SCM_HEAD` to the checked-out merge commit. Pushes to main and merge-queue checks run the full command. The cache option restores `.turbo/cache`, keys it on the root `turbo.json` or `turbo.jsonc`, and saves it on the default branch. Adjust the generated path if your workspace sets a custom Turbo cache directory. [Turborepo affected runs](https://turborepo.dev/docs/reference/run#--affected)

Or call `.github/workflows/reusable-pnpm-ci.yml` directly from a job. The workflow
reads the pnpm version from `packageManager`, installs frozen dependencies, runs a
trusted repository command and can install cached Playwright browsers or upload
failure diagnostics. Repositories without a `packageManager` declaration must pass
the workflow's `pnpm-version` input. Generated callers use pnpm 12.31.0 when
`packageManager` is absent and Node.js 26 when there is no `.node-version` file.
Use a caller matrix to shard browser jobs.

For a job that builds a single workspace, set `install-filter: "@scope/site..."`
on the reusable workflow or `setup-pnpm`. The frozen install includes that
package and its workspace dependencies. Leave the filter empty when the job
also needs tools installed at the repository root.

Credentials, database migrations, environment approvals and rollback stay in the
consuming repository. Deployment jobs can use `santi020k/quality/actions/setup-pnpm`
to remove repeated setup steps, and [`quality deploy`](/deployments/) to deploy only
what changed. Package-release jobs can pass `registry-url`; authentication tokens
remain scoped to the consuming workflow's environment.

## Reuse repository checks

Four more workflows hold the checks most repositories copy by hand. Call each one from a
short workflow that keeps its own triggers, and pin it to a reviewed release commit:

| Workflow                            | Checks                                                                                   | The caller grants                                           |
| ----------------------------------- | ---------------------------------------------------------------------------------------- | ----------------------------------------------------------- |
| `reusable-pr-title.yml`             | The pull request title with `quality commit check`, using the base branch's commit rules | `pull-requests: read`                                       |
| `reusable-codeql.yml`               | CodeQL for each language in the `languages` JSON array                                   | `actions: read`, `contents: read`, `security-events: write` |
| `reusable-dependency-review.yml`    | New dependencies at or above `fail-on-severity` (needs the Dependency graph)             | `contents: read`                                            |
| `reusable-infisical-connection.yml` | The `INFISICAL_IDENTITY_ID`/`INFISICAL_PROJECT_SLUG` OIDC identity against `env-slug`    | `contents: read`, `id-token: write`                         |

```yaml
name: PR Title

on:
  pull_request:
    types: [edited, opened, reopened, synchronize]
  workflow_dispatch: {}

permissions: {}

jobs:
  title:
    permissions:
      contents: read
      pull-requests: read
    uses: santi020k/quality/.github/workflows/reusable-pr-title.yml@<reviewed-release-commit-sha> # v6.0.0
```

`reusable-pr-title.yml` checks the title with the release that its `version` input or the
base revision's `version-file` names. Only when `version` is empty and the default
`.quality-version` is absent does it use the Quality release that published the
workflow, so the pinned commit decides that fallback.

A job from a reusable workflow reports its check as `<caller job> / <called job>`, such as
`title / Lint PR title`. If branch protection requires the old check names, update the
required checks when you switch, or pull requests wait for checks that never report.

For CodeQL, pass the languages your repository has:

```yaml
jobs:
  analyze:
    permissions:
      actions: read
      contents: read
      security-events: write
    uses: santi020k/quality/.github/workflows/reusable-codeql.yml@<reviewed-release-commit-sha> # v6.0.0
    with:
      languages: '["javascript-typescript", "actions"]'
```

Repositories that check `ci-scope` or affected packages with their own script can use
`quality impact plan --github-output` or `quality check --changed "$BASE" --dry-run --github-output`
instead. [Commands](/commands/)

### Migrate an existing pnpm job

Replace separate pnpm, Node.js and frozen-install steps with the composite action.
Keep repository-specific commands, conditions, matrices, credentials and deployment
gates in the consuming workflow:

```yaml
- uses: santi020k/quality/actions/setup-pnpm@f7607c02b5cb73387f4c689429cb3a1be291c6a5 # Quality 6.0.0
  with:
    node-version-file: .node-version

- run: pnpm run verify
```

For Turborepo or another local task runner, `setup-pnpm` can restore cached
task outputs before the frozen install. Replace the placeholder with a reviewed
release commit that supports these inputs.

```yaml
- uses: santi020k/quality/actions/setup-pnpm@<reviewed-release-commit-sha>
  with:
    node-version-file: .node-version
    task-cache-path: .turbo/cache
    task-cache-key: quality
    task-cache-config-path: turbo.json
```

The cache key isolates operating system, architecture, Node configuration, job
namespace, dependency and task-runner configuration, and commit. Exact commits can
save new entries while restore prefixes reuse valid task outputs from earlier runs.
Use a distinct `task-cache-key` for jobs or matrix shards that must not share
outputs. Leave `task-cache-path` empty to disable this cache. The action exposes
`task-cache-hit` for job summaries or diagnostics.

### Publish to an authenticated package registry

Quality 1.1.1 added `registry-url` to the shared setup action. Pin the action to a
reviewed commit, configure the registry without a token, and expose the token only
to the publishing step:

```yaml
- uses: santi020k/quality/actions/setup-pnpm@f7607c02b5cb73387f4c689429cb3a1be291c6a5 # Quality 6.0.0
  with:
    node-version: 26
    registry-url: https://registry.npmjs.org

- name: Publish package
  run: pnpm publish
  env:
    NODE_AUTH_TOKEN: ${{ secrets.NPM_TOKEN }}
```

The setup action writes the registry configuration expected by `actions/setup-node`;
it does not read or own the credential. If dependency installation also requires a
private registry, provide `NODE_AUTH_TOKEN` to the setup action step so its built-in
frozen install can authenticate. Keep that secret in the consuming repository or
environment, and never pass it as an action input.

### Recommended consumer workflow

This caller cancels superseded runs, restores the pnpm store, the Turborepo task
cache, the Quality result cache, and Playwright browsers, and checks only changed
files on pull requests. Replace the commit SHA with the reviewed release commit
that contains these inputs:

```yaml
name: CI

on:
  pull_request:
  pull_request_review:
    types: [submitted]
  push:
    branches: [main]

permissions:
  contents: read

concurrency:
  group: ${{ github.workflow }}-${{ github.ref }}
  cancel-in-progress: ${{ github.event_name == 'pull_request' }}

jobs:
  ci:
    uses: santi020k/quality/.github/workflows/reusable-pnpm-ci.yml@<reviewed-release-commit-sha>
    with:
      fetch-depth: 0
      node-version-file: .node-version
      version-file: .quality-version
      command: quality check --require-checks
      pull-request-command: quality check --changed "$QUALITY_BASE_REF" --require-checks
      cache-save: default-branch
      quality-cache: true
      task-cache-path: .turbo/cache
      task-cache-save: default-branch
      playwright-browsers: chromium
```

- **Concurrency** belongs to the caller. Cancel in-progress runs for pull
  requests; let default-branch runs finish so they can save caches.
- **pnpm store**: keyed by the lockfile. With the default, `cache-save: always`,
  `actions/setup-node` restores and saves it on every ref. A cache saved by a
  pull request is visible to that pull request alone, and a large store from
  each one can push the default branch's caches out of the repository's limit.
  `cache-save: default-branch` saves the store only on the default branch, for
  its exact lockfile. Every other ref restores the matching store, or the newest
  default-branch store when its lockfile changed, and saves nothing. The first
  run with this setting starts with an empty store. The step fails when
  `cache-dependency-path` matches no file, because the key would never change.
- **Task-output cache** (`task-cache-path`): the key ends in the commit, with
  restore prefixes for the same lockfile and task-runner configuration.
  `task-cache-save: default-branch` saves only on the default branch and makes
  every other ref restore-only, so pull requests cannot grow or poison the
  cache. The default, `always`, keeps the previous behavior.
- **Quality result cache** (`quality-cache: true`) restores `.quality/cache`
  under `working-directory` so tasks with unchanged declared `inputs` are
  reported as cached. It is saved on the default branch unless
  `quality-cache-save: always` is set. Entries are content-addressed and reused
  for identical inputs. To change the directory, set `quality-cache-path` to
  an absolute path or a path relative to the checkout. The repository command
  and pruning step receive the resolved path as `QUALITY_CACHE_DIR`.
  Both the workflow and the composite action restore results only for the same
  operating system, architecture, installed Node.js version and `quality-cache-key`.
  Each hashes the complete namespace so `quality` and `quality-web` stay separate.
  The first run with the new keys starts with an empty result cache.
  The commit SHA at the end of the key lets each new commit save updated results.
- **Pruning** runs after the repository command. The workflow calls
  `quality cache prune` to keep at most 5000 results written or reused in the
  last 30 days. With the composite action, add `run: quality cache prune` after
  your checks and guard it with `if: always()`.
- **Playwright browsers** are cached by the Playwright version resolved from the
  installed dependency (`playwright --version`) and the browser list, so a
  lockfile change that leaves Playwright alone keeps the cache. In the composite
  action, a relative `PLAYWRIGHT_BROWSERS_PATH` resolves under `working-directory`.
  Later steps receive the absolute path. The special value `0` keeps browsers
  inside the installed `playwright-core` package.
- **Changed-file checks**: `pull-request-command` replaces `command` on
  `pull_request` events. `QUALITY_BASE_REF` is `origin/<base branch>`;
  `fetch-depth: 0` makes that history available.
- **Pawl policy protection** (`pawl-policy-protection`, default `auto`): on
  `pull_request` and `pull_request_review` events, a repository that uses Pawl 2
  runs the full `pawl check --ci` and then
  `pawl check --ci --format json --since <base commit> --protect-policy`. A
  weaker policy or a larger baseline fails unless a reviewer other than the
  author approves the latest commit. Add `pull_request_review: {types: [submitted]}`
  to the caller's triggers so that the approval reruns the gate. A commit trailer
  never counts as an approval. The step fails when the base commit or its
  history is missing, when the pull request removes Pawl, or when it moves Pawl
  back to version 1. Pawl 1 passes with a warning, and `required` fails without
  Pawl 2. Require a code owner's review of `.github/workflows/` and the Pawl
  configuration, so that a pull request cannot remove the step.
- **`version`** or **`version-file`** installs that exact release on Linux,
  macOS, or Windows after verifying the archive checksum. `version` takes one
  exact release, such as `6.0.0`, and wins over the file. Leave both empty when
  the repository installs Quality itself. They replace the Quality 4
  `quality-version` input.

Jobs that keep their own steps get the same caches from the composite action:

```yaml
- uses: santi020k/quality/actions/setup-pnpm@<reviewed-release-commit-sha>
  with:
    node-version-file: .node-version
    cache-save: default-branch
    task-cache-path: .turbo/cache
    task-cache-save: default-branch
    quality-cache: "true"
    playwright-browsers: chromium
```

Its `quality-cache-path` resolves the same way: empty means `.quality/cache`
under `working-directory`, and later steps in the job receive the resolved path
as `QUALITY_CACHE_DIR`, so `quality check` and `quality cache prune` use the
directory that was restored.

It exposes `task-cache-hit`, `quality-cache-hit`, `playwright-version`, and
`playwright-cache-hit`. Split a serial gate first with `quality tasks import`
and declare task `inputs`; a single opaque `pnpm run verify` task has nothing
for these caches to reuse.

## Install the pinned Quality

A job that runs `quality` itself, such as a deploy or release job, can install the
release that `.quality-version` pins, so the version lives in one file:

```yaml
- uses: santi020k/quality/actions/setup-quality@<reviewed-release-commit-sha>
- run: quality deploy plan --base "$BASE" --github-output
```

The action downloads the release for the runner, checks its SHA-256 checksum, and
fails unless `quality --version` reports that release. A prerelease pin, such as
`5.0.0-rc.1`, installs that prerelease. Set `version: 6.0.0` to install another release, or `version-file` to read another file. It runs on Linux,
macOS, and Windows runners, and its `version` output names the release.

Every Action and reusable workflow that installs Quality, including the root
Action, `setup-quality`, `check-pr-title` and the reusable workflows, takes the
same `version` and `version-file` inputs and reads the pin as the CLI does. A
`v` prefix or leading zeros in the file, such as `v5.0.0` or `05.0.0-rc.01`, fail
the job before Quality is installed. You can keep the `v` prefix when setting
`version` explicitly.

## Inspect production metadata

`actions/inspect-metadata` checks the metadata of live pages with the
[`@santi020k/og`](https://og.santi020k.com/docs/) inspector: titles and
descriptions, canonical URLs, Open Graph and Twitter tags, JSON-LD, the social
image, icons and the web manifest. Run it right after the deploy step, so a
problem fails the deployment that caused it:

```yaml
- name: Deploy
  run: pnpm run deploy

- uses: santi020k/quality/actions/inspect-metadata@<reviewed-release-commit-sha>
  with:
    urls: https://example.com/
```

- **`urls`** are the pages to inspect, separated by spaces or new lines.
- **`sitemap: "true"`** also inspects the pages listed in each site's sitemap,
  and runs the checks that compare pages. `limit` caps how many pages are fetched.
- **`fail-on-warnings`** is `"true"` by default, so warnings fail the job as well
  as errors. Set it to `"false"` to fail on errors only.
- **`og-version`** is the `@santi020k/og` version or range to run, `2` by default.
  The action runs it with `npx`, so the repository does not need it as a dependency.
  The repository's `node_modules` and `.npmrc` do not affect it.
- **`node-version`** sets up Node.js 26 by default. Leave it empty when an earlier
  step, such as `setup-pnpm`, has already set up Node.js.

A problem that does not come from a deploy, such as a changed CDN or an expired
image, shows up on a schedule. The job needs no checkout:

```yaml
on:
  schedule:
    - cron: "17 9 * * 1"
  workflow_dispatch:

permissions:
  contents: read

jobs:
  metadata:
    runs-on: ubuntu-latest
    timeout-minutes: 5
    steps:
      - uses: santi020k/quality/actions/inspect-metadata@<reviewed-release-commit-sha>
        with:
          urls: https://example.com/
          sitemap: "true"
          limit: "25"
```

## Reuse jobs across pull request updates

Suppose a pull request changes the CLI and the docs. The CLI tests pass, but a
link check fails. After you fix the link, `--affected` still sees both changes
against the base branch. Incremental CI compares each job with its last successful
run on this pull request. It can rerun the link check and skip the CLI tests
before GitHub assigns a runner.

### Migrate to Quality 5

In `.github/incremental-ci.json`, give each job a nonempty list of `paths`, an
impact graph `node` or `nodes` with inputs, or `fresh: true`. Match the display name of every job and
matrix lane exactly. Each name must identify a single job.

```json
{
  "workflow": "ci.yml",
  "shared": ["package.json", "pnpm-lock.yaml", ".node-version"],
  "jobs": {
    "cli": { "name": "CLI tests", "paths": ["src/**", "tests/**"] },
    "links": { "name": "Link check", "paths": ["docs/**"] },
    "security": { "name": "Security audit", "fresh": true }
  }
}
```

Use `needs` to declare dependencies between jobs or between steps in one job.
If a build fails, its consumers retry with it. If only the browser tests fail,
Quality selects their build prerequisite without rerunning unrelated consumers.

For individual matrix retries, replace a job's `name` array with `lanes`.
Give each lane its exact display name and its matrix values. Use `steps` to
identify checks by their exact step names and inputs. Keep setup steps outside
the selection so tools and dependencies exist on every selected runner.

### Test before pushing

Quality 5 bundles the planner, gate and fixture runner. These commands need
Node.js 20 or later. No repository helper script or GitHub token is needed for
offline tests.

```sh
quality ci incremental test
quality ci incremental test --fixtures ci/scenarios.json
```

The first command runs the built-in examples. The second checks your own
configuration against [offline scenarios](https://github.com/santi020k/quality/blob/main/docs/testing-incremental-ci.md).
Include a small follow-up change, a failed check and a shared lockfile change.
To use the CLI in Actions, run `quality ci incremental plan` with read access
and `quality ci incremental gate` with the workflow's needs JSON in
`INCREMENTAL_CI_NEEDS`. The pinned incremental Action exposes the same decisions.

Follow the [plan and gate example](https://github.com/santi020k/quality/blob/main/docs/incremental-ci.md#workflow)
to connect the jobs. Give the planner read access to Actions and contents.
Keep the required check name on an always-running gate that depends on the plan
and every selectable job. The gate fails if the plan fails or a selected job
doesn't pass. Keep independent security requirements in place.

A changed base, missing evidence, an unknown path or an unavailable Actions API
can trigger a full run. The plan summary explains each decision. Set the
Action's `full` input to `true`, or pass `--full` to `plan`, to request a fresh
run of every job. Remove `INCREMENTAL_CI_FULL` from the environment. The planner
rejects any value except an empty string or `false`.

Successful results stay reusable for four hours after their run was created. For
slow workflows, set `maxAgeHours` to a whole number from 1 to 168, and use
`ageHours` in offline scenarios to test the cutoff. The planner reads up to 1000
jobs per earlier run and runs every job when the pages it reads disagree.

## Cost-aware CI

Run JavaScript, Android, Kotlin, and Rust jobs on Linux whenever platform requirements permit. Reserve macOS runners for Swift and Xcode work.

Cancel obsolete pull-request runs when a newer commit arrives:

```yaml
concurrency:
  group: ${{ github.workflow }}-${{ github.ref }}
  cancel-in-progress: true
```

For monorepos, combine the Action's `changed-only` mode with Turborepo's affected-package selection so unchanged applications never start expensive jobs.

Before pushing, use the repository's configured local gate to catch
deterministic failures without consuming a failed hosted run:

```bash
quality ci plan
quality ci local
```

The plan distinguishes exact local command coverage from steps that require
GitHub-hosted actions, expressions, permissions, or services. Local success is
early feedback; keep the protected GitHub check for the exact pushed commit.

## Reporting and failure levels

Reporting and build policy are independent. Both default to `warning`:

```bash
quality check --fail-level error
quality check --strict
```

With `--fail-level error`, warnings appear as annotations and in SARIF, while
only errors fail the job. A diagnostic at or above the fail level fails the job
even when its analyzer exits successfully. `--strict` also shows and fails on
information diagnostics. Required tools that are missing always fail regardless
of severity settings.

## Share a read-only review

Call `santi020k/quality/.github/workflows/reusable-quality-review.yml` at the
full commit SHA of the release from a `pull_request` workflow. Grant only
`contents: read` and `pull-requests: read`. Pass the named
`QUALITY_REVIEW_API_KEY` secret. Set `QUALITY_REVIEW_PROVIDER` and
`QUALITY_REVIEW_MODEL` as repository variables to opt in to sending diffs.
The workflow already leaves out `.env*`, `*.pem` and `*.key` files at any depth;
add other sensitive paths to `QUALITY_REVIEW_EXCLUDE`. The job skips drafts, forks
and Dependabot. It never checks out pull request code. Results go to the job
summary and have no effect on deterministic checks.

## Install only the deployment tool

With pnpm 12.30.1, a deployment job that consumes a verified site can pass
`install-filter: "docs-root>wrangler"` to `actions/setup-pnpm`. Use the actual
package name from the workspace. The selector reads the direct dependency from
the frozen lockfile. Use `install-ignore-scripts: "true"` only after testing
that every deployment and smoke check works without lifecycle scripts.
The build job keeps its normal dependency installation. The setup summary
shows elapsed time and reported cache hits.

## Share individual checks

Run `quality repositories duplicates --root .. --format json` to find exact
duplicates and suggested replacements. Suggestions identify files for review
without printing their contents. Pin actions to a reviewed release commit.

- `santi020k/quality/actions/check-pr-title` reads the base branch rules and
  `.quality-version`. Use `installation: npm` and `version` for an
  explicit npm release. Set `rules` to the original sparse checkout patterns.
  The action supports pull requests and manual branch checks. Keep label
  conditions on the caller step. Grant contents read access and, for manual runs,
  pull request read access. A manual check resolves the pull request from its
  branch and checks out the base revision returned by GitHub.
- `santi020k/quality/actions/check-infisical` needs `identity-id` and
  `project-slug`, plus `id-token: write` on a dedicated development job.
  It checks recursive access to `/` in `dev` and removes the temporary file.
  Preserve your protected environment and confirm the identity permits that job.
- `santi020k/quality/actions/check-dependencies` checks new dependencies at
  moderate severity on pull requests. Keep custom license and advisory rules
  in their existing jobs.

See [Deployments](../deployments/) for the website build and restore actions.
