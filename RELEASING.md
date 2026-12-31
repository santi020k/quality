# Releasing

## Repository prerequisites

Before relying on the automated release path, verify these external settings
without exposing their values:

- The Release PR workflow can create pull requests. Enable **Allow GitHub
  Actions to create and approve pull requests** in the repository's Actions
  settings. No extra token is needed: the workflow starts every workflow listed in
  `release.checks` on the pull request's branch. If one did not start, a person with
  write access can select **Approve workflows to run** on the pull request.
- The repository's Infisical OIDC identity can read the `prod` environment at
  `/github/deploy-site`, where `CLOUDFLARE_ACCOUNT_ID` and
  `CLOUDFLARE_API_TOKEN` are shared secrets with only the permissions needed to
  deploy `quality-site`. The site workflow fails closed when either is missing.
- npm trusts the Release workflow to publish `@santi020k/quality` and its binary
  packages, through the `npm` environment. See [Set up npm](#set-up-npm).
- crates.io trusts the Release workflow to publish `quality` and `quality-cli`,
  through the `crates-io` environment. See [Set up crates.io](#set-up-cratesio).

## Prepare a release

This repository releases itself with [`quality release`](apps/site/src/content/docs/releases.md),
configured in the `release` section of `quality.yml`. `pnpm release` runs the
commands from the current source. The CLI, Action and private workspace root
share one version. The `site` package follows the same major version, with its
own minor and patch releases and no tag. Include a `site` major change when
preparing a new Quality major. `pnpm check:versions` checks that they agree.
The external `@santi020k/site` dependency follows its own release schedule.

For a routine release, add change files with each pull request
(`pnpm release add minor --package quality --message "..."`). The Release PR
workflow keeps a `release/next` pull request up to date. Review and merge it.

For a planned release:

1. Fetch refs, inspect worktree ownership, and select the intended version before
   branching from current `main`. Consolidate finished work into
   `release/v<semver>`; retain existing user changes and audit squash-merged
   branches for equivalent changes before retiring them.
2. Run `pnpm release status` and review the proposed versions, then
   `pnpm release version`. It updates Cargo, the bundled Action, installation
   examples, lockfiles, and changelogs together. Inspect every change; do not
   hand-edit version references.
3. Run `pnpm release check`, `pnpm validate`, then `pnpm test:site` against the
   production build. Install the test browser with `pnpm --filter @quality/site
   exec playwright install chromium` when needed. In CI use `--with-deps`; local
   Chrome may be selected with `PW_CHROMIUM_CHANNEL=chrome`.
4. Obtain a fresh independent review of the complete diff against `main` before
   the first push. Resolve findings and rerun affected checks. Pushing or opening
   the release pull request requires explicit authorization.
5. Open the release pull request from `release/v<semver>` into `main`. Include
   release notes, migration requirements, validation evidence, and recovery steps.
   Merge only after required checks and all actionable reviews are satisfied.

While a `release/v<semver>` pull request is open, the Release PR workflow does not
open a competing one.

## Check the release workflows

Run `quality release doctor --pr <number>` with the candidate CLI to check the
current PR against `quality-readiness.json`. The CI plan and its required gate
cover the selected jobs. Both CodeQL languages and the PR title must pass.
The optional AI review is outside the release gate.

When `release.checks` or the jobs change, preview the policy from the repository
root and review the job names and dependencies. Add `--write --force` to the
same command to replace the policy after review.

```sh
quality ci readiness --workflow .github/workflows/ci.yml \
  --workflow .github/workflows/codeql.yml --workflow .github/workflows/pr-title.yml
```

## Publish through GitHub

1. The merged version change on `main` starts the Release workflow. Manual
   dispatch is also limited to `main`; a release branch cannot publish artifacts
   or deploy the site.
2. The workflow validates the repository while it builds and exercises every
   native archive, installs the Windows archive with `install.ps1`, and verifies
   the bundled Action against staged assets. It writes `@santi020k/quality` and a
   package for each binary with `scripts/npm-packages.mjs`, installs them on
   every platform, and builds the `quality` crate without a token. npm and
   crates.io keep every version, so only after all of these checks pass does it
   publish the packages to npm and, at the same time, `quality` and the
   `quality-cli` alias to crates.io. Once both are published and npm installs the
   new version, it publishes checksums and provenance attestations, creates the
   GitHub release, and tests the published Action. The binary being released runs `quality release publish`
   and, after the smoke test, `quality release promote`. Standard GitHub-hosted macOS runners build Apple
   binaries for this public repository.
3. Confirm `vX.Y.Z`, each distributed artifact, and the moving major Action tag
   (for example `v4`) resolve to the intended merged commit, that npm serves
   `@santi020k/quality` and its five binary packages at `X.Y.Z`, and that
   crates.io serves `quality` and `quality-cli` at `X.Y.Z`.
4. Confirm the checksum-verifying installers, `pnpm add -D @santi020k/quality`,
   `cargo install quality --locked`, the exact-version Action example, and deployed documentation against the
   published tag. The site serves `install.sh` and `install.ps1` from `main`. Check homepage, docs,
   mobile navigation, theme changes, code tabs, and internal page transitions.
5. Only after post-release verification, delete the release branch remotely and
   locally, and return to an up-to-date local `main`. Remote changes require the
   user's authorization.

Production documentation waits for a published stable release whose immutable
tag is an ancestor of the selected main revision, with successful published
Action smoke and stable promotion jobs. Release completion automatically retries
the site workflow; docs-only main changes can deploy against that verified
release. The site workflow reuses the Linux CLI at the tag and when only
`apps/site/src`, the root README or the root and site changelogs differ from
that tag. It verifies the checksum, release workflow attestation, tagged commit
and version. A mismatch stops deployment. Other changes or an unavailable
comparison trigger a source build. Both paths deploy the selected main revision
using `quality deploy` with the `site` target in `quality.yml`. Every main push runs the
plan, which compares the site with its last recorded `production-site` GitHub
deployment, so a source-only commit builds nothing and cannot drop an older
pending documentation update. Only a selected site is built, without secrets, and
deployed. The source SHA is checked again before loading deployment secrets, and
the deploy job checks that the live site serves the deployed commit at
`/release.json` before recording it. After a change outside Git, such as a
rotated Cloudflare token, run the workflow manually with `force`.

CI runs `quality release check` on `release/*` branches, which fails while a change
file is still pending. If publication succeeds but smoke fails, rerun the original release workflow at
its original SHA. Recovery checks preserve newer major aliases and the global
latest release; a backport can advance its own major alias. Equal-precedence
versions with different commits or build identities fail rather than choosing
between them. Missing metadata or API failures block promotion. A code fix
requires a new version; do not move the existing version tag.

Release validation builds and tests the website alongside the native builds.
A stable release retains the result for two days. Deployment can reuse it only
from the same successful main commit and attempt. Newer documentation or a
missing upload takes the normal build path. A verification failure stops the
deployment. Both paths inspect metadata and verify the deployed revision.

### Read the release performance report

Open **Actions → Release performance** after the release-triggered site workflow
finishes. Its read-only job links both runs and reports elapsed times, the five
slowest jobs and exact Rust and Wrangler cache hits. A restored fallback counts
as a miss. A skipped build does not count toward the hit rate. The npm interval
starts when publication finishes and ends when the fresh install succeeds, so
it also includes runner scheduling, retries and installation.

Bold positive changes show slower stages compared with the median of up to five
earlier successful first-attempt release deployments. The report excludes
plan-only runs and looks back through the latest 100 successful runs of each
workflow. It pairs runs by release ID and attempt, even when documentation
changes during publication. Older runs without that identifier must match the
release commit. Reporting runs independently of publication and deployment.

The site workflow prepares Wrangler without production secrets and passes the
verified archive to the deployment job as an artifact of that run. The cache
only speeds up preparation. Deployment checks the archive digest before use.

### Set up npm

npm publishes through trusted publishing, so no npm token is stored. npm runs
the `npm-publish` job of `release.yml` in the `npm` environment, which deploys
from `main` only. The job publishes the binary packages concurrently. It waits
for every binary to succeed before publishing `@santi020k/quality`. If a lookup
fails or the stable tag is invalid, resolve the registry issue and rerun the
failed jobs. The rerun skips versions that are already published. A stable release goes to
`latest`, an older line to a tag such as `release-4.0`, and a prerelease to its
own tag, such as `rc`.

Trusted publishing cannot create a package, so before the first release on npm
each package gets a `0.0.0` placeholder by hand, and `release.yml` as its trusted
publisher. Do it right before the release pull request merges: a new trusted
publisher expires when it has not completed a publish within 2 days, and an
expired one must be deleted and created again. `npm trust` needs npm 11.15 or
later, write access to the packages, and two-factor authentication on the npm
account. npm asks for a one-time password for each placeholder and once for the
trust commands. npm recommends a pause between trust commands:

```bash
for package in quality quality-darwin-arm64 quality-darwin-x64 quality-linux-arm64-gnu quality-linux-x64-gnu quality-win32-x64; do
  directory=$(mktemp -d)
  printf '{"name":"@santi020k/%s","version":"0.0.0","repository":{"type":"git","url":"git+https://github.com/santi020k/quality.git"}}\n' "$package" > "$directory/package.json"
  printf '# @santi020k/%s\n\nA placeholder. Install a later version of @santi020k/quality.\n' "$package" > "$directory/README.md"
  (cd "$directory" && npm publish --access public)
  npx npm@12 trust github "@santi020k/$package" --repo santi020k/quality --file release.yml --env npm --allow-publish
  sleep 2
done
```

`npx npm@12 trust list @santi020k/<package>` shows each configuration. The
fields must match exactly: the `santi020k/quality` repository, the `release.yml`
file name without its folder, and the `npm` environment.

After the release, deprecate each placeholder with
`npm deprecate @santi020k/<package>@0.0.0 "Placeholder. Install a later version."`

If a release run fails after npm published some packages, use **Re-run failed
jobs**. npm versions cannot be replaced, so the job publishes only the packages
that npm does not have yet. A defect in a published package needs a new version.

**Re-run failed jobs** runs the workflow of the original commit, so it cannot
recover from a defect in `release.yml` itself. Fix the workflow in a pull
request and merge it. A push starts a release only when a version file changes,
so the merge publishes nothing. Then start **Release** on `main` from the
Actions tab, or with `gh workflow run release.yml --ref main`. The new run
builds and checks again, and publishes only what npm and crates.io do not have
yet.

### Set up crates.io

crates.io also publishes through trusted publishing, so no crates.io token is
stored. The `crates-publish` job of `release.yml` runs in the `crates-io`
environment, which deploys from `main` only, like `npm`. It publishes `quality`
first, because `quality-cli` only starts the `quality` crate of the same version
and depends on it with `=X.Y.Z`. Building a crate runs its build scripts, so
`crates-verify` builds `quality` without a token, and `crates-publish` only
uploads with `cargo publish --no-verify`.

Trusted publishing cannot create a crate, so before the first release on
crates.io each crate gets a `0.0.0` placeholder by hand, and `release.yml` as its
trusted publisher. Create the `crates-io` environment in the repository settings
first. Then create a crates.io API token with the `publish-new` and
`trusted-publishing` scopes, limited to the `quality` and `quality-cli` crates,
with the shortest expiry. Publishing and adding a trusted publisher both need a
verified email address on crates.io. With the token in `CARGO_REGISTRY_TOKEN`:

```bash
for crate in quality quality-cli; do
  directory=$(mktemp -d)
  mkdir "$directory/src"
  printf '[package]\nname = "%s"\nversion = "0.0.0"\nedition = "2021"\ndescription = "A placeholder. Install a later version of %s."\nlicense = "MIT"\nrepository = "https://github.com/santi020k/quality"\n' "$crate" "$crate" > "$directory/Cargo.toml"
  printf '//! A placeholder. Install a later version of `%s`.\n' "$crate" > "$directory/src/lib.rs"
  cargo publish --manifest-path "$directory/Cargo.toml"
done
```

On crates.io, open each crate's settings and add a trusted publisher for the
`santi020k/quality` repository, the `release.yml` workflow, and the `crates-io`
environment, or send the same fields to `POST /api/v1/trusted_publishing/github_configs`
with the token. The fields must match exactly, like npm's. Then revoke the token.

After the release, yank each placeholder on crates.io, or with
`cargo yank --version 0.0.0 <crate>` and a token that has the `yank` scope.

crates.io keeps every version, like npm: a rerun publishes only the crates that
crates.io does not have yet, and a defect needs a new version. `cargo yank`
only stops new projects from choosing a version.

## Recovery

If [impact planning or verification](docs/impact-pipelines.md) fails, run the
full canonical gate and fix the configuration. Reject incomplete results.
Consumers can pin the preceding exact release while a patch is prepared.
For site recovery, revert the affected change in a reviewed follow-up commit
and use the normal deployment workflow from `main`.

Keep local validation, GitHub workflow results, published assets, the promoted
major tag, and deployed documentation as separate evidence when reporting status.

## Dependency maintenance

Use the Node version required by the root `package.json` for development and
site builds. Keep the site manifest and lockfile together. Rebuild the bundled
Action after dependency changes and run the full validation and browser suites.

### Stack versions

`crates/quality-cli/src/stack.json` records the recommended version of each santi020k
tool. The presets, documentation, workflows, and this repository's own dependencies
repeat some of them. Before each release, run `pnpm stack:outdated` to compare the list
with the published releases. It exits with 1 when a tool has a newer one.

`pnpm stack:update` writes the new versions to every copy, including the exact Biome
version that Pawl needs. Read the release notes, then run `pnpm install`,
`pnpm lint:fix`, and `pnpm validate`. A new OG version can also need
`pnpm --filter @quality/site generate:og`.

### Security overrides

The overrides in `pnpm-workspace.yaml` select patched transitive versions, within the
consumer's existing major version when one has the fix. Remove an override when every
upstream consumer permits a patched version, then regenerate the lockfile and
require a clean audit and full validation. Updating the lockfile alone does not
patch the shipped Action, so rebuild its bundle too.

SVGO 4.1, which Astro uses to optimize icons, still requests `css-what` 7 and `css-select` 6.
Remove both overrides once it requests `css-select` 7 and `css-what` 8.1 or later:

- `css-what` 8.1.0 fixes
  [GHSA-4x64-245j-54h4](https://github.com/advisories/GHSA-4x64-245j-54h4),
  [GHSA-2xp8-p559-r942](https://github.com/advisories/GHSA-2xp8-p559-r942), and
  [GHSA-9j36-46c5-8qff](https://github.com/advisories/GHSA-9j36-46c5-8qff).
- `css-select` 7.0.0 is the first release that accepts `domutils` 4.1, whose fixes include
  [GHSA-42h4-gpjh-8xhf](https://github.com/advisories/GHSA-42h4-gpjh-8xhf) and
  [GHSA-67qx-9g9r-35qr](https://github.com/advisories/GHSA-67qx-9g9r-35qr). SVGO calls only
  `is()`, `selectAll()`, and `selectOne()` with its own adapter, and version 7 keeps them.
  `scripts/security-consumers.test.mjs` checks this.

`parse5` 8.1.1 fixes
[GHSA-wp8c-jm64-5g84](https://github.com/advisories/GHSA-wp8c-jm64-5g84). Astro Doctor 2.0.0
pins 8.0.1, and `eslint-plugin-solid`, which Pawl installs, still requests version 7. Both
are development tools. Remove the override once they request 8.1.1 or later.

Astro Doctor 2.0.0 pins ESLint 10.12.0, whose `minimatch` 10 is affected by
[GHSA-g3hv-75wg-m249](https://github.com/advisories/GHSA-g3hv-75wg-m249) and
[GHSA-c859-jr93-m5j4](https://github.com/advisories/GHSA-c859-jr93-m5j4). The
override selects ESLint 10.17.0, which uses a patched version. Remove it once Astro
Doctor requires ESLint 10.15 or later.

Astro Doctor 2.0.0 requests `glob` 14, which is affected by
[GHSA-ph72-6qx5-m2gq](https://github.com/advisories/GHSA-ph72-6qx5-m2gq) and has no
patched release in that major. The override selects 15.0.20. The discovery test in
`scripts/security-consumers.test.mjs` covers the three APIs Astro Doctor uses,
`glob`, `globSync` and `escape`. Remove the override once Astro Doctor requests
`glob` 15.0.5 or later.

Wrangler uses Miniflare for local Workers. Its pinned `ws` 8.23.1 is affected by
[retained WebSocket buffers](https://github.com/advisories/GHSA-rx28-c24h-x234) and
[a frame parsing error](https://github.com/advisories/GHSA-w7p6-25gg-jppr). The fix starts
in 8.23.2, and the override selects 8.23.4 within the same major. Remove it once
Miniflare requests `ws` 8.23.2 or later.

### Audits

Rust CI runs pinned `cargo-audit` directly with `--deny warnings` and a read-only
token. The live advisory database is not cached. Check both databases with
`pnpm check:security` and `cargo audit --file Cargo.lock --deny warnings`. Keep the
existing Scorecard threshold in Dependency Review.
