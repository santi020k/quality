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

## Prepare a release

This repository releases itself with [`quality release`](apps/site/src/content/docs/releases.md),
configured in the `release` section of `quality.yml`. `pnpm release` runs the
commands from the current source. The `quality` package covers the CLI and the
Action, which share one version. The `site` package has its own version and no tag.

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

## Publish through GitHub

1. The merged version change on `main` starts the Release workflow. Manual
   dispatch is also limited to `main`; a release branch cannot publish artifacts
   or deploy the site.
2. The workflow validates the repository, builds and exercises every native
   archive, verifies the bundled Action against staged assets, publishes
   checksums and provenance attestations, creates the GitHub release, and tests
   the published Action. The binary being released runs `quality release publish`
   and, after the smoke test, `quality release promote`. Standard GitHub-hosted macOS runners build Apple
   binaries for this public repository.
3. Confirm `vX.Y.Z`, each distributed artifact, and the moving major Action tag
   (for example `v4`) resolve to the intended merged commit.
4. Confirm the checksum-verifying installer, exact-version Action example, and
   deployed documentation against the published tag. Check homepage, docs,
   mobile navigation, theme changes, code tabs, and internal page transitions.
5. Only after post-release verification, delete the release branch remotely and
   locally, and return to an up-to-date local `main`. Remote changes require the
   user's authorization.

Production documentation waits for a published stable release whose immutable
tag is an ancestor of the selected main revision, with successful published
Action smoke and stable promotion jobs. Release completion automatically retries
the site workflow; docs-only main changes can deploy against that verified
release. After that gate, the site workflow runs `quality deploy`, built from the
same commit, with the `site` target in `quality.yml`. Every main push runs the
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

The bounded overrides in `pnpm-workspace.yaml` keep patched transitive versions
within each consumer's existing major version. Remove an override when every
upstream consumer permits a patched version, then regenerate the lockfile and
require a clean audit and full validation. Updating the lockfile alone does not
patch the shipped Action, so rebuild its bundle too.

| Dependency    | Previous version         | Patched version          | Upstream security notes                                                                                                                                                                                                                                                                          |
| ------------- | ------------------------ | ------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| launch-editor | 2.14.1                   | 2.14.2                   | [Windows argument escaping](https://github.com/advisories/GHSA-698v-4r3x-3vcv), [editor flag injection](https://github.com/advisories/GHSA-r825-w8mm-5pxw), [Windows file validation](https://github.com/advisories/GHSA-587h-7wmj-h5pm)                                                         |
| Zod           | 4.6.5                    | 4.6.7                    | [Collection bounds fix in 4.6.6](https://github.com/colinhacks/zod/releases/tag/v4.6.6)                                                                                                                                                                                                          |
| Undici        | 6.29.0 / 7.29.1 / 8.11.2 | 6.29.1 / 7.30.2 / 8.12.3 | [6.x fixes](https://github.com/nodejs/undici/releases/tag/v6.29.1), [7.x fixes](https://github.com/nodejs/undici/releases/tag/v7.30.2), [8.x security fixes](https://github.com/nodejs/undici/releases/tag/v8.12.2) and [follow-up fixes](https://github.com/nodejs/undici/releases/tag/v8.12.3) |
| fast-uri      | 3.1.8                    | 3.1.9                    | [URI parsing security fixes](https://github.com/fastify/fast-uri/releases/tag/v3.1.9)                                                                                                                                                                                                            |

Two more overrides have their own advisories:

- `semver` 7.8.6 fixes a
  [denial of service in range parsing](https://github.com/advisories/GHSA-rfgr-cjwv-66j6)
  that reaches the Action through `@actions/tool-cache`.
- `css-what` 8.1.0 covers the documentation build's SVG optimizer for
  [GHSA-4x64-245j-54h4](https://github.com/advisories/GHSA-4x64-245j-54h4),
  [GHSA-2xp8-p559-r942](https://github.com/advisories/GHSA-2xp8-p559-r942), and
  [GHSA-9j36-46c5-8qff](https://github.com/advisories/GHSA-9j36-46c5-8qff). Remove
  it once SVGO and its selector engine resolve a patched version.

Astro Doctor 2.0.0 pins ESLint 10.12.0, whose `minimatch` 10 is affected by
[GHSA-g3hv-75wg-m249](https://github.com/advisories/GHSA-g3hv-75wg-m249) and
[GHSA-c859-jr93-m5j4](https://github.com/advisories/GHSA-c859-jr93-m5j4). The
override selects ESLint 10.17.0, which uses a patched version. Remove it once Astro
Doctor requires ESLint 10.15 or later.

### Audits

Rust CI runs pinned `cargo-audit` directly with `--deny warnings` and a read-only
token. The live advisory database is not cached. Check both databases with
`pnpm check:security` and `cargo audit --file Cargo.lock --deny warnings`. Keep the
existing Scorecard threshold in Dependency Review.
