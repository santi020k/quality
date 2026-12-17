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
      - uses: actions/checkout@v6
        with:
          fetch-depth: 0

      - uses: santi020k/quality@v4.0.0
        id: quality
        with:
          version: v4.0.0
          changed-only: true
          report-level: warning
          fail-level: warning
          require-checks: true
          jobs: 4
          timeout-seconds: 120

      - name: Upload code-scanning results
        if: always() && steps.quality.outputs.sarif != ''
        uses: github/codeql-action/upload-sarif@819595899d1cfe1cc8699600736abce75d59edb3 # v4
        with:
          sarif_file: ${{ steps.quality.outputs.sarif }}
```

Omitting `version` installs the same CLI version as the pinned
Action. An explicit version must be an exact release, with or without the `v` prefix
(for example `v4.0.0`);
prerelease and build identifiers are supported. Use `version: latest` explicitly
to follow the latest release. Downloaded and cached exact-version binaries are
checked with `quality --version` before checks run.

Warnings fail by default; set `fail-level: error` only for an intentional,
documented migration period.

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

- uses: santi020k/quality@v4.0.0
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
  'cargo install --git https://github.com/santi020k/quality --tag v4.0.0 --locked'
```

The generated workflow:

1. Checks out complete Git history for change detection.
2. Selects macOS for Swift repositories and Linux otherwise.
3. Sets up the detected package manager and installs frozen dependencies.
4. Sets up detected Rust, Java/Gradle, SwiftLint, SwiftFormat, and Actionlint requirements.
5. Installs `quality` using the command you supplied.
6. Runs `quality doctor` to expose environment problems.
7. Checks pull-request changes against the base branch.
8. Emits native GitHub annotations and uploads SARIF to code scanning.

## Reuse pnpm CI

The repository also publishes a reusable pnpm workflow for build, test and browser
jobs. Generate a compact caller with the CLI:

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

The generated caller fetches full Git history. For the PR command the shared workflow sets `TURBO_SCM_BASE` to the event's base commit and `TURBO_SCM_HEAD` to the checked-out merge commit. Pushes to main and merge-queue checks run the full command. The cache option restores `.turbo/cache`, keys it on the root `turbo.json` or `turbo.jsonc`, and saves it on the default branch. Adjust the generated path if your workspace sets a custom Turbo cache directory. [Turborepo affected runs](https://turborepo.dev/docs/reference/run#--affected)

Or call `.github/workflows/reusable-pnpm-ci.yml` directly from a job. The workflow
reads the pnpm version from `packageManager`, installs frozen dependencies, runs a
trusted repository command and can install cached Playwright browsers or upload
failure diagnostics. Repositories without a `packageManager` declaration must pass
the workflow's `pnpm-version` input; generated callers add a pinned fallback. Use a
caller matrix to shard browser jobs.

For a job that builds a single workspace, set `install-filter: "@scope/site..."`
on the reusable workflow or `setup-pnpm`. The frozen install includes that
package and its workspace dependencies. Leave the filter empty when the job
also needs tools installed at the repository root.

Credentials, database migrations, environment approvals and rollback stay in the
consuming repository. Deployment jobs can use `santi020k/quality/actions/setup-pnpm`
to remove repeated setup steps, and [deploy to Cloudflare](#deploy-to-cloudflare) with
a shared action. Package-release jobs can pass `registry-url`; authentication tokens
remain scoped to the consuming workflow's environment.

### Migrate an existing pnpm job

Replace separate pnpm, Node.js and frozen-install steps with the composite action.
Keep repository-specific commands, conditions, matrices, credentials and deployment
gates in the consuming workflow:

```yaml
- uses: santi020k/quality/actions/setup-pnpm@eec1701b98bcc0b76d36af288ee78a0369cd84cc # v1.1.1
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
- uses: santi020k/quality/actions/setup-pnpm@eec1701b98bcc0b76d36af288ee78a0369cd84cc # v1.1.1
  with:
    node-version: 24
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
      quality-version: v4.0.0
      command: quality check --require-checks
      pull-request-command: quality check --changed "$QUALITY_BASE_REF" --require-checks
      quality-cache: true
      task-cache-path: .turbo/cache
      task-cache-save: default-branch
      playwright-browsers: chromium
```

- **Concurrency** belongs to the caller. Cancel in-progress runs for pull
  requests; let default-branch runs finish so they can save caches.
- **pnpm store**: `actions/setup-node` caches it from the lockfile.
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
- **`quality-version`** installs that exact release on Linux, macOS, or Windows
  after verifying the archive checksum. Leave it empty when the repository
  installs Quality itself.

Jobs that keep their own steps get the same caches from the composite action:

```yaml
- uses: santi020k/quality/actions/setup-pnpm@<reviewed-release-commit-sha>
  with:
    node-version-file: .node-version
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

## Deploy to Cloudflare

`actions/deploy-cloudflare` deploys a built site or Worker to production with the
Wrangler version your repository installs. Build first, then add it as the last step.
Replace the placeholder with a reviewed release commit that contains the action:

```yaml
name: Deploy site

on:
  push:
    branches: [main]
    paths: ["site/**", ".github/workflows/deploy-site.yml"]
  workflow_dispatch:

permissions:
  contents: read

concurrency:
  group: deploy-site
  cancel-in-progress: false

jobs:
  deploy:
    runs-on: ubuntu-latest
    environment: production
    steps:
      - uses: actions/checkout@v6
        with:
          persist-credentials: false

      - uses: santi020k/quality/actions/setup-pnpm@<reviewed-release-commit-sha>

      - run: pnpm run build

      - name: Record the commit for revision-url
        run: printf '{"revision":"%s"}\n' "$(git rev-parse HEAD)" > site/dist/release.json

      - uses: santi020k/quality/actions/deploy-cloudflare@<reviewed-release-commit-sha>
        env:
          CLOUDFLARE_ACCOUNT_ID: ${{ secrets.CLOUDFLARE_ACCOUNT_ID }}
          CLOUDFLARE_API_TOKEN: ${{ secrets.CLOUDFLARE_API_TOKEN }}
        with:
          pages-project: my-site
          directory: site/dist
          smoke-urls: |
            https://example.com/
            https://example.com/docs/
          revision-url: https://example.com/release.json
          skip-superseded: true
          superseded-paths: |
            site/**
            .github/workflows/deploy-site.yml
```

For a Worker, leave out `pages-project` and `directory`. Wrangler then runs `deploy`
with the configuration in `working-directory`.

| Input               | Default | Use                                                                        |
| ------------------- | ------- | -------------------------------------------------------------------------- |
| `branch`            | `main`  | Production branch. A run on any other branch, tag, or pull request fails.  |
| `pages-project`     |         | Cloudflare Pages project. Empty deploys a Worker.                          |
| `directory`         |         | Built files for Pages, relative to `working-directory`.                    |
| `arguments`         |         | Extra Wrangler arguments, one per line, such as `--env=production`.        |
| `working-directory` | `.`     | Where Wrangler runs.                                                       |
| `smoke-urls`        |         | HTTPS URLs that must respond after the deployment, one per line.           |
| `revision-url`      |         | HTTPS URL of a JSON file whose `revision` must become the deployed commit. |
| `skip-superseded`   | `false` | Skip when the production branch has moved past the checked-out commit.     |
| `superseded-paths`  |         | Skip only when newer commits changed these files.                          |
| `github-token`      | Job's   | Reads the production branch for `skip-superseded`. Wrangler never gets it. |

The `deployed` output is `true` once Wrangler finishes, and `false` when the run was
skipped.

- **Credentials** come from the step's environment, so any secret manager that exports
  `CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_API_TOKEN` works. The action stops before it
  deploys when one is missing.
- **Checks after the deployment** try each URL up to six times, ten seconds apart. A
  redirect to another host counts as a failure. A failed check fails the job and leaves
  the deployment live.
- **The live version** is checked only with `revision-url`. `smoke-urls` show that the
  site responds, which an old version also does. Write the file after the build, as in
  the example, and do not let a cache rule keep it.
- **Superseded commits** matter when you rerun an old workflow, which would put old
  files back in production. `skip-superseded: true` prevents that.
- **With a `paths` filter**, repeat its patterns in `superseded-paths`. A newer commit
  outside those paths starts no deployment, so it must not cancel this one. For
  `paths-ignore`, put `!` before each pattern. `*`, `**`, and `!` are supported.
- **Runners** must be Linux or macOS.

Migrations, staged releases, rollback, and application health checks need steps of
your own around this one.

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

Reporting and build policy are independent:

```bash
quality check --report-level warning --fail-level error
```

Warnings appear as annotations and in SARIF, while only errors fail the job. Required tools that are missing always fail regardless of severity settings.
