---

title: Deployments
description: Deploy only the apps that changed with quality deploy, using the workspace graph, one Turborepo build, and each target's own commands.
---

`quality deploy` deploys the parts of a monorepo that changed and skips the rest.
It replaces scripts that map files to apps, long `paths` filters, and a workflow
job for every app.

You keep your own deploy commands, credentials, and rollback. Quality decides which
targets need them, builds those targets once with Turborepo, and runs the commands in
the right order. Nothing here runs during `quality check`.

:::flow[One deployment run]

1. **Plan** with `quality deploy plan`

   Compares each target with its own last successful deployment. It needs only Git
   and GitHub, so a workflow can stop before it installs anything.

2. **Build** with `quality deploy build`

   One Turborepo run builds every selected target. `run` builds too, unless you pass
   `--skip-build`.

3. **Run** with `quality deploy run`

   Each target runs its steps in order. A target waits for the targets in its `after`
   list, and the others deploy at the same time.

4. **Check** the live site

   When the target has a `check`, its `urls` must answer and its `revision_url` must
   name the deployed commit.

5. **Record** a GitHub deployment

   Named after the environment and the target, such as `production-web`. The next
   plan compares the target with this commit.

   > **If a step or a check fails,** nothing is recorded. The target stays pending,
   > and the next run deploys it again.

:::

## How a target is selected

Each target is compared with the commit of its own last successful deployment, not
with the previous push. If the API fails to deploy, it stays pending until it
succeeds, even when the next commit only changes the README.

:::history[What the fourth push deploys. Each column is shaded from that target's last successful deployment.]

| Commit on `main`                 | `api`                          | `web`                           |
| -------------------------------- | ------------------------------ | ------------------------------- |
| `a1` Change the API and the site | Deployed                       | Deployed                        |
| `b2` Change the site             | Skipped                        | Deployed                        |
| `c3` Change the API              | Failed                         | Skipped                         |
| `d4` Edit the README, this push  | **Deploy**: changed since `a1` | **Skip**: no changes since `b2` |

:::

Compared with the previous push, `d4` changes only the README, and the API change in
`c3` would never go out.

A target is deployed when one of these changed since then:

- **Its files:** the package, every workspace package it depends on, and its `inputs`.
- **Files that Turbo reads:** `globalDependencies`, and task `inputs` outside the
  package, such as `$TURBO_ROOT$/content/**`.
- **An installed dependency:** Quality reads `pnpm-lock.yaml` package by package, so
  updating Next.js does not redeploy an API that never uses it. Other lockfiles affect
  every target that has a package.
- **The shared setup:** root dependencies, the package manager, `turbo.json`, `.npmrc`,
  and Node.js version files.
- **Its entry in `quality.yml`.**

The plan needs only Git and GitHub. It reads `turbo.json` without running Turbo, so a
workflow can find out that nothing changed before it installs any dependencies.

## Set up a repository

Add a `deploy` section to `quality.yml`. For a package with a `deploy` script, its
name is enough:

```yaml
deploy:
  targets:
    web:
      package: "@app/web"
```

Run `quality deploy plan` without a section to get one for every package that has a
`deploy` script.

List `steps` when a target needs more than that script. This one migrates the database
before the new API goes live, and the site waits for the API:

```yaml
deploy:
  targets:
    api:
      package: "@app/api"
      steps:
        - name: Apply migrations
          command: pnpm
          args: [--filter, "@app/api", run, "db:migrate:remote"]
        - name: Deploy the Worker
          command: wrangler
          args: [deploy]
          working_directory: apps/api
      check:
        urls: [https://api.example.com/health]
    web:
      package: "@app/web"
      after: [api]
```

If a step fails, the target's later steps do not run, and targets that come `after` it
are skipped. Other targets continue. A deployment counts as successful only after its
last step and its [check](#check-the-live-site).

A repository without Turborepo or a workspace works too. Name the files instead of a
package, and build in the steps:

```yaml
deploy:
  targets:
    site:
      inputs: [site]
      steps:
        - command: pnpm
          args: [build]
          working_directory: site
        - command: wrangler
          args: [deploy]
          working_directory: site
```

When Turborepo builds the package, do not build again in the steps. If a `deploy` script starts with a build, as in
`opennextjs-cloudflare build && opennextjs-cloudflare deploy`, either remove that part
or set `build: false` for the target.

Steps run their command directly, without a shell, so `$VARIABLE` in `args` stays as
written. Steps inherit the job's environment, so a tool that reads a variable itself,
such as `CLOUDFLARE_ACCOUNT_ID`, needs nothing more; run `sh -c` when an argument
needs expansion. Knip reads `package.json` scripts but not `quality.yml`, so a host
CLI, such as `wrangler`, that only deploy steps run looks unused to it; list it in
Knip's `ignoreDependencies`.

See the [`deploy` settings](/configuration/#deployments) for every option.

## Check the live site

```yaml
deploy:
  targets:
    web:
      package: "@app/web"
      revision_file: apps/web/dist/release.json
      check:
        urls: [https://example.com/, https://example.com/docs/]
        revision_url: https://example.com/release.json
```

- **`urls`** must answer with a success status. A redirect to another host, such as a
  login page, fails.
- **`revision_url`** is a JSON file whose `revision` must be the deployed commit. An old
  version of a site also responds, so this is what proves that the new one is live.
- **`revision_file`** writes `{"revision":"<commit>"}` to that path after the shared
  build, just before step 1. When a step builds the site, set `revision_before_step` to
  the 1-based step that publishes it, such as `2`. Its folder must already exist. Writing
  at deploy time avoids a stale file from a Turborepo build restored from an older commit.
  Serve the file uncached, for example with `Cache-Control: no-store` in Cloudflare's
  `_headers` or Vercel's `headers`, or a CDN may answer with the previous revision until the check gives up.

Quality tries for up to one minute. Set `QUALITY_DEPLOY_WAIT_SECONDS` to change that. If
a check fails, the new version stays live, the job fails, and the target stays pending.
Checks need `curl`, and run only for the `production` environment. For anything more,
such as a login or a database check, add a step with your own script. To check the
pages' social and search metadata, add the
[metadata inspection action](/github-actions/#inspect-production-metadata) after the deploy.

## Migrate revision checks to Quality 5

Every target with `check.revision_url` must say who supplies the commit. Use
`revision_file` for a static marker in the published output. Targets that only check
`urls` need no change.

Run these commands with the Quality 6 binary before updating the project pin.
The migration also checks legacy adapters and Way aliases. Review the complete
diff before continuing.

```bash
quality migrate
quality migrate --write
git diff -- quality.yml
quality deploy audit
```

If your scripts still call the Quality 5 command `quality deploy migrate`,
replace it with `quality migrate`. See [Upgrade to Quality 6](/upgrading-to-quality-6/).

The migration recognizes standalone shell commands that write the revision JSON with
`printf` or `echo`. It never runs the commands or deploys the site. Review custom
scripts, computed paths and commands joined with `&&` by hand. If any marker needs
manual review, Quality leaves the whole file unchanged. Resolve those targets and rerun
the migration.

For example, if your steps build the site, write the marker and publish, remove only
the marker command. Put the file in the directory the publisher actually uploads.
Count the remaining steps from 1. The publisher is now step 2.

```yaml
deploy:
  targets:
    docs:
      inputs: [manual]
      revision_file: apps/docs/dist/release.json
      revision_before_step: 2
      steps:
        - command: pnpm
          args: [build]
        - command: wrangler
          working_directory: apps/docs
          args: [deploy]
      check:
        revision_url: https://docs.example.org/release.json
```

If the platform or a custom script already serves the revision, keep that command
and set `external_revision: true` on the target. Omit `revision_file` and
`revision_before_step`. The endpoint must still return the planned commit in the
`revision` field. A missing or stale value still fails verification and prevents
Quality from recording a successful deployment.

## Preview a deployment

```bash
quality deploy plan                # Compare with the last deployments
quality deploy plan --base main~5  # Compare with a commit, without GitHub
quality deploy plan --base 71f3b01~1 --head 71f3b01  # What would this commit deploy?
```

`--head` plans for another commit than `HEAD`, without a checkout. The commits come from
Git, but `quality.yml` and the workspace come from the work tree.

```text
skip    api: no changes since 4f2a91c07be3
deploy  web: changed since 91be02d4a6f8
          apps/web/src/pages/index.astro
          packages/ui/src/button.tsx
Changed files that no target uses: README.md
```

Check the last line when you set up a repository. If a file there does affect a
target, add it to that target's `inputs`, or to `shared` when it affects all of them.

## Deploy from GitHub Actions

This job installs dependencies only when there is something to deploy, and loads
production credentials only after the build:

```yaml
name: Deploy

on:
  push:
    branches: [main]
  workflow_dispatch:

concurrency:
  group: deploy-production
  cancel-in-progress: false

permissions:
  contents: read
  deployments: write

jobs:
  deploy:
    if: github.ref == 'refs/heads/main'
    runs-on: ubuntu-latest
    env:
      GH_TOKEN: ${{ github.token }}
    steps:
      - uses: actions/checkout@v7
        with:
          fetch-depth: 0
          persist-credentials: false

      - name: Install Quality
        run: |
          curl --proto '=https' --tlsv1.2 -fsSL \
            https://raw.githubusercontent.com/santi020k/quality/v6.1.0/install.sh \
            | sh -s -- santi020k/quality v6.1.0
          echo "$HOME/.local/bin" >> "$GITHUB_PATH"

      - name: Find what changed
        id: plan
        run: quality deploy plan --github-output

      - uses: santi020k/quality/actions/setup-pnpm@<reviewed-release-commit-sha>
        if: steps.plan.outputs.any == 'true'
        with:
          task-cache-path: .turbo/cache
          task-cache-key: deploy

      - name: Build
        if: steps.plan.outputs.any == 'true'
        run: quality deploy build

      - name: Deploy
        if: steps.plan.outputs.any == 'true'
        run: quality deploy run --skip-build
        env:
          CLOUDFLARE_ACCOUNT_ID: ${{ secrets.CLOUDFLARE_ACCOUNT_ID }}
          CLOUDFLARE_API_TOKEN: ${{ secrets.CLOUDFLARE_API_TOKEN }}
```

- **The `if`** keeps a manual run on another branch out of production.
- **`fetch-depth: 0`** is required, because the last deployed commit can be many
  commits back. Quality stops with an error when a shallow checkout does not have it.
- **`deployments: write`** lets Quality record each deployment. `plan` and `build` need
  only `deployments: read`.
- **No `paths` filter** is needed. Quality makes that decision, and a filter could hide
  a target that is still pending.
- **`concurrency`** keeps two runs from deploying the same target at once.

The plan step has three kinds of outputs: `any`, `targets` as a JSON list, and one
`true` or `false` for each target. Use them for work that only one target needs, such as
`if: steps.plan.outputs.api == 'true'` on a database backup.

### Keep your own deploy steps

You can use the plan and leave the rest of a workflow as it is. Then record each target
after it is live, or the next run deploys it again:

```yaml
- if: steps.plan.outputs.web == 'true'
  run: pnpm --filter @app/web run deploy

- if: steps.plan.outputs.web == 'true'
  run: quality deploy record --target web
```

## Make it faster

- **Cache Turbo's outputs** with `task-cache-path`, as above, or with
  [remote caching](https://turborepo.dev/docs/core-concepts/remote-caching). Packages
  that did not change are then restored instead of built. This needs `outputs` on the
  `build` task.
- **Declare build variables** in the task's `env`. Turbo can otherwise restore a build
  made with other values.
- **Use `after` only where the order matters.** Targets without it deploy at the same
  time, up to the number of cores. `--jobs` changes that limit.
- **Ignore files that never reach production,** such as
  `ignore: ["**/*.test.ts", "**/*.md"]` for tests and package READMEs.
- **Reuse validation.** Run `quality check` on the pull request, and let this workflow
  only deploy.

## Where the history is kept

Quality records each finished target as a
[GitHub deployment](https://docs.github.com/en/rest/deployments/deployments) named after
the environment and the target, such as `production-web`. The repository needs no state
file, and the history appears on its Deployments page.

`--environment staging` keeps a separate history. Use it with the same targets and
different credentials. Steps receive `QUALITY_DEPLOY_TARGET`,
`QUALITY_DEPLOY_ENVIRONMENT`, and `QUALITY_DEPLOY_REVISION`.

The first run deploys every target, because none has a history; the plan says
`no recorded deployment, so this is its first deployment`. If production is already up to
date, record the commit it serves instead:

```bash
quality deploy record --target api --target web                # HEAD
quality deploy record --target web --revision 4f2a91c07be3      # An earlier commit
```

A `GH_TOKEN`, or a signed-in GitHub CLI, is needed to read and write the history. When
GitHub cannot be reached, Quality stops instead of guessing.

## Redeploy and roll back

Changes outside Git, such as a new secret or an edited environment variable, do not
select a target. Deploy it explicitly:

```bash
quality deploy run --target web --force
```

Rerunning an old workflow does not put old code back in production. Quality skips a
target when a newer commit is already deployed. To go back on purpose, check out the
older commit and use `--force`. The next commit on `main` is then compared with it.

## Command summary

| Command  | What it does                                   | Writes                         |
| -------- | ---------------------------------------------- | ------------------------------ |
| `plan`   | Shows which targets need a deployment, and why | Nothing, or the job's outputs  |
| `build`  | Builds those targets in one Turbo run          | Build output                   |
| `run`    | Builds, deploys, and records them              | Production, GitHub deployments |
| `record` | Records the current commit as deployed         | GitHub deployments             |

`build` and `run` refuse uncommitted changes to tracked files, because a deployment is
recorded by its commit. They exit `1` when a build or a target fails, and `2` when the
configuration or the history cannot be read.

See the [plan schema](/quality-deploy.schema.json) for `quality deploy plan --format json`.
`build`, `run`, and `record` also accept `--format json`. Each result includes
`schema_version: 1` and `ok`.

## Share planning and verify a static site

Pin `santi020k/quality/.github/workflows/reusable-deploy-plan.yml` to a release
commit. Pass `target` and the optional boolean `force` on a push or manual run
on `main`. Give the job read access to contents and deployments. The `deploy`
output selects the build. `targets` contains the selected IDs as JSON.

For a Turbo site using Cloudflare, `reusable-deploy.yml` combines the plan,
an unprivileged build, artifact transfer and a protected production deployment.
In Quality 6, make the caller depend on the CI job with `needs: ci` and pass
`validated-sha: ${{ needs.ci.outputs.validated-sha }}` under `with`. The shared
`reusable-pnpm-ci.yml` workflow returns this output after its command succeeds.
For custom CI, emit the checked commit from the final successful step. Protect
the caller and require the CI job. A literal SHA or `github.sha` alone provides
no evidence that checks ran. A missing or stale revision stops the selected
build even when forced. Keep the site build in the deployment workflow so CI
does not build it twice.

Also pass `target`, `directory`, `environment` and `deploy-filter`. Optionally set
`build-filter` and `force`. Grant contents read and deployments write. Configure
`CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_API_TOKEN` in the protected environment.
The target needs a build task, deployment steps and a production `revision_url`.
Keep specialized approval, identity, rollback and smoke checks in their own jobs
when using only the shared plan.

For separate jobs, run `quality deploy artifact create dist` before uploading
the complete directory, including hidden files. Transfer the step's `digest` as
a trusted job output. Download by artifact ID, set `QUALITY_ARTIFACT_DIGEST`
from that output and run `quality deploy artifact verify dist` before loading
credentials. Use the same `--require path` options in both jobs to require files
beyond `index.html`. The digest covers every file, the GitHub commit and the run
ID. Links are rejected. Only then use `quality deploy run --target site
--skip-build --force --require-revision-check`. A failed live check prevents
recording and leaves the target pending.

### Measure deployments

Set `QUALITY_DEPLOY_TIMINGS` to a file outside the checkout to append one JSON
record per phase. GitHub jobs also receive a step summary. Planning records
selected targets and skip reasons. Publishing steps use their position to avoid
copying command arguments into the report. Compare build, artifact verification,
publishing, live checks and recording separately. Use Actions step times for
upload and download, and the setup action summary for installation and cache
hits. Compare successful deployments of the same target and keep skipped runs
separate.

## Check metadata and retry a publication

Set `metadata-script` to a root pnpm script that checks the built HTML against
the production origin. It runs before the build job creates the artifact.
Use the same pinned inspector and warning policy on the live pages. Quality's
site runs `node scripts/inspect-built-metadata.mjs` against the build and
keeps live inspection in a separate job. Retry that job alone if it fails.

For a Quality 6 site, set `retry-verification: true` in the reusable workflow.
When the upload succeeds, the publisher saves a receipt before checking the
live site. Choose **Re-run failed jobs** to restore the original artifact
and receipt and run `quality deploy run --target site --force --verify-only`.
This checks the live revision without running build or upload commands. A
retry can write a missing success record. It skips an existing one.

For custom workflows, set `QUALITY_DEPLOY_RECEIPT_DIR` outside the checkout
and pass `QUALITY_ARTIFACT_DIGEST` from the trusted build job on both attempts.
Only accept receipts from the same protected publisher in the same workflow
run. Keep the current main check, approval and revision URL. A receipt binds
the repository, target, production environment, commit, run, earlier attempt
and artifact digest. If any field differs, verification stops. If publication
failed before producing a receipt, confirm the provider state and start a
fresh approved run. The shared workflow keeps the site and receipt for seven
days. It keeps build and deployment timing files for fourteen days.

## Compare deployment history

Give `quality deploy history` timing files in chronological order. Set
`QUALITY_DEPLOY_CACHE` to `hit` or `miss` when you know which state applied.
GitHub runs supply repository, workflow, SHA and attempt automatically.
Local files work offline. To include Actions timings, sign into `gh` with
read access to Actions and map each workflow to its target.

```sh
quality deploy history yesterday.jsonl today.jsonl
quality deploy history --repository owner/project --workflow ci=ci.yml \
  --workflow website=deploy-website.yml --limit 30 --format json
```

The limit counts completed main runs per workflow. Use `ci` for a workflow
that only validates. The report separates summed runner time from elapsed
time through the job containing a recognized publish step. It estimates
hosted phases from standard step names. Review unfamiliar labels and use
local timings to distinguish live checks or cache results that Actions
doesn't report separately. A successful run with no recognized publish step
is counted as skipped for deployment timing.

Each phase shows the median and nearest-rank p95 in milliseconds for
successful samples, with separate counts for skips, failures and retries.
After 20 successes it compares medians for the last two groups of ten.
Repeated phases on the same repository and SHA across workflows are
candidates for review. Check that their inputs and trust boundaries match.

Repeat `--repository` to read several repositories. An unqualified
`--workflow` applies to each of them, and `owner/project:website=deploy.yml`
applies to one. `--latest 20` keeps the 20 most recent distinct runs across
all of them, considering up to 100 completed main runs per workflow and
excluding skipped runs and runs with only a plan. The result can contain
fewer runs when the search window is sparse. Every attempt of a run is read, and jobs that a re-run carried
over from an earlier attempt are not counted again.

```sh
quality deploy history --repository owner/site --repository owner/docs \
  --workflow ci=ci.yml --workflow owner/site:website=deploy.yml --latest 20
```

Hosted reports also list each attempt and, per workflow, how many runs passed
on the first attempt and eventually, with median attempt time and time to
pass. Failed attempts are labeled by their first failing step: publishing,
verification, deployment metadata or other. A successful deployment attempt
without a recognized publication is a no-op. No-ops do not count as passes. The combined publish step also checks the
live revision, so its failures count as publishing failures.

## Reuse a locked tool install

`quality deploy cache-key --dependency wrangler --importer .` fingerprints a
direct pnpm v9 lockfile dependency, including its resolved transitive and
optional packages, integrity, runtime configuration and package manager.
Combine the digest with the runner OS, architecture, Node version and install
flags. Cache only that filtered installation. Missing registry integrity or
an unresolved edge fails the command. Build local workspace packages from
their own sources.

## Share a website build

After checkout, set up Quality and use `actions/setup-pnpm` with
`working-directory: apps/website` and `playwright-browsers: chromium`.
`actions/verify-website` builds `packages/*` and `apps/website`, runs
`check:seo` at the root, then runs the website tests, `test:e2e:built` and
a Worker dry run. Pass its `artifact-id` and `digest` outputs through the
trusted build job to `actions/restore-website` in the same workflow run.
Check out the same SHA and install Quality there first. Restore verifies
the full directory and current main ref before any production secret step.
The restore action accepts pushes and manual dispatches on main. Set
`allow-release-tag` only for manual rollback from a `vMAJOR.MINOR.PATCH` tag.
Keep the environment approval and live revision check in the caller.
