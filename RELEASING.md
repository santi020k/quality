# Releasing

## Repository prerequisites

Before relying on the automated release path, verify these external settings
without exposing their values:

- The Release PR workflow can create pull requests. Enable **Allow GitHub
  Actions to create and approve pull requests** in the repository's Actions
  settings. Add a fine-grained `RELEASE_TOKEN` Actions secret with Contents and
  Pull requests read/write access. Without it, checks never start on the pull
  request that the workflow opens, and the required checks on `main` block it until
  a person closes and reopens it.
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

## Qualify the Pawl 1 integration for 3.0.0

Install the published Pawl 1 package and its selected engines in a consumer
fixture. Run the required, unfiltered [Pawl task](apps/site/src/content/docs/adapters.md#pawl-integration)
with the candidate Quality binary. Verify a clean pass, a lint finding in a
sibling workspace, a native-only change, and a setup failure. On a branch that
increases the Pawl baseline, pass the same base to Pawl with `--since` and
verify that Quality reports the baseline-growth finding. Record both CLI
versions and the outcomes in the release PR.

The local 3.0.0 candidate was exercised with Pawl 1.0.0, Biome 2.6.10 and
pnpm 11.22.0 in a two-workspace consumer. The clean run exited 0. With only a
C file changed, `quality check --changed main` ran Pawl and exited 0. Adding
`debugger` in the sibling workspace produced `no-debugger` at the JS file and
exit 1. Recording those findings in the branch baseline produced
`pawl/no-baseline-growth` with `--since main` and exit 1. Removing
`biome.json` produced `biome-config-missing` with failure kind `toolchain`
and exit 1.

Publish and verify Quality 3.0.0 before updating consumers' `.quality-version`
files and Action pins. Pawl's existing repository task works with Quality 2.1.0
throughout the rollout.

## Migrate to Quality 3

The public [upgrade guide](apps/site/src/content/docs/upgrading-to-quality-3.md)
covers pins, workflow generation, the Pawl task, agent output, and rollback.

Use `quality ci github` in scripts that generate workflows. Move `--install`,
`--shared-ref`, `--command`, and `--force` after `github`. Existing workflow
files need no changes for this migration.

Update the CLI, Action, and repository version pin together before introducing
`depends_on`, `inputs`, or `cache` into `quality.yml`. Review the
[migration guide](apps/site/src/content/docs/migrating-to-faster-gates.md) for
task ordering, cache inputs, and changed-file validation.

The documentation build pins the SVG optimizer's `css-what` dependencies to
`8.1.0` for [GHSA-4x64-245j-54h4](https://github.com/advisories/GHSA-4x64-245j-54h4),
[GHSA-2xp8-p559-r942](https://github.com/advisories/GHSA-2xp8-p559-r942), and
[GHSA-9j36-46c5-8qff](https://github.com/advisories/GHSA-9j36-46c5-8qff). Remove
the overrides once SVGO and its selector engine resolve a patched version.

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
release. The source SHA is checked again before loading deployment secrets. Every main
push evaluates a deployment candidate so a source-only commit cannot drop an
older pending documentation update. This may rebuild the site for source-only
changes until narrower selection is qualified.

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

### Dependency security follow-up — 2026-10-25

The affected-validation pilot initially exposed 16 existing audit findings
(5 high, 9 moderate, 2 low). The workspace now pins patched transitive versions
within each consumer's existing major version, and `pnpm check:security` reports
no known vulnerabilities. These changes remain part of the prepared 1.4.0
candidate; the generated release notes already include dependency remediation.

| Dependency    | Previous version         | Patched version          | Upstream security notes                                                                                                                                                                                                                                                                          |
| ------------- | ------------------------ | ------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| launch-editor | 2.14.1                   | 2.14.2                   | [Windows argument escaping](https://github.com/advisories/GHSA-698v-4r3x-3vcv), [editor flag injection](https://github.com/advisories/GHSA-r825-w8mm-5pxw), [Windows file validation](https://github.com/advisories/GHSA-587h-7wmj-h5pm)                                                         |
| Zod           | 4.6.5                    | 4.6.7                    | [Collection bounds fix in 4.6.6](https://github.com/colinhacks/zod/releases/tag/v4.6.6)                                                                                                                                                                                                          |
| Undici        | 6.29.0 / 7.29.1 / 8.11.2 | 6.29.1 / 7.30.2 / 8.12.3 | [6.x fixes](https://github.com/nodejs/undici/releases/tag/v6.29.1), [7.x fixes](https://github.com/nodejs/undici/releases/tag/v7.30.2), [8.x security fixes](https://github.com/nodejs/undici/releases/tag/v8.12.2) and [follow-up fixes](https://github.com/nodejs/undici/releases/tag/v8.12.3) |
| fast-uri      | 3.1.8                    | 3.1.9                    | [URI parsing security fixes](https://github.com/fastify/fast-uri/releases/tag/v3.1.9)                                                                                                                                                                                                            |

Versions and runtime requirements were checked against the official npm
registry and upstream security notes. Miniflare pins its Undici dependency
exactly, so a normal lockfile refresh cannot resolve that finding. The bounded
overrides in `pnpm-workspace.yaml` prevent vulnerable versions from returning
without crossing dependency majors. Remove an override when every upstream
consumer permits a patched version, then regenerate the lockfile and require a
clean audit and full validation. The Action distribution is rebuilt to include
Undici 6.29.1; updating the lockfile alone does not patch the shipped bundle.

### semver advisory — 2026-12-16

`@actions/tool-cache` resolved `semver` 7.8.5, which is affected by a
[denial of service in range parsing](https://github.com/advisories/GHSA-rfgr-cjwv-66j6).
A bounded override pins 7.8.6, and the
Action distribution is rebuilt to include it. Remove the override under the same
rule as those above.

### Rust audit and workflow follow-up

The CLI now uses the YAML organization's maintained `yaml_serde` 0.10.7 with
`libyaml-rs`, removing deprecated `serde_yaml` and unmaintained `unsafe-libyaml`.
The [upstream migration guide](https://github.com/yaml/yaml-serde#migrating-from-serde_yaml)
documents the compatible API. Rust 1.85 compilation and regression tests cover
configuration validation, aliases, quoted scalars, multiline commands, tags,
workflow triggers, serialization, and existing CLI behavior.

Rust CI runs pinned `cargo-audit` 0.22.2 directly with `--deny warnings`, retaining
a read-only token and avoiding the old Action's deprecated Node runtime and
failed Checks API writes. The live advisory database is not cached. CodeQL now
also scans pushes to `main` so PR comparisons have a current default-branch
baseline.

### Quality 3 dependency review — 2026-12-15

[Dependency Review on PR #72](https://github.com/santi020k/quality/actions/runs/49473151111/job/152298239120)
passed with ten upstream OpenSSF Scorecard warnings below 3. Recheck the
dependency paths with `pnpm why -r <package>` and
`cargo tree --locked --target all -i r-efi` before the next rollout.

- Wrangler's Cloudflare client brings in `abort-controller`, `humanize-ms`,
  `node-domexception` and, through `form-data`, `asynckit`, `combined-stream`
  and `delayed-stream`. Newer releases of `humanize-ms`, `node-domexception`
  and `asynckit` fall outside their parents' declared ranges. Revisit those
  paths when updating Wrangler.
- Wrangler and Vitest use `@jridgewell/resolve-uri`
  through source map tooling. Astro and our heading links use `github-slugger`
  to keep fragments consistent. These packages are at their latest stable
  versions at review time.
- The Rust dependency `r-efi` is pulled in by `getrandom` through `tempfile`
  for UEFI targets. The five native archives target Linux, macOS and Windows.

The earlier [`http-cache-semantics` warning](https://api.scorecard.dev/projects/github.com/kornelski/http-cache-semantics)
is tracked separately. Astro still requires the latest stable 4.3.0.
Keep the existing Scorecard threshold and check both advisory databases
independently with `pnpm check:security` and `cargo audit --file Cargo.lock --deny warnings`.
