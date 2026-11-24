# Impact rollout across sibling projects

Rollout status refreshed on 2026-11-23 against release branches, hosted checks,
publication workflows, and deployment smoke checks. Quality's verified publication and deployment
are recorded below; they do not imply completion across all repositories.
Backup directories and duplicate scratch checkouts are excluded.

## Implemented pilots

These are the selected release targets for this work. Integration, publication,
and production verification must be reported separately from implementation.
Reuse each project's unfinished working release. When its previous release has
already shipped, prepare the next minor release; website therefore targets
`release/v5.4.0` after the published `5.3.0`.

| Project and selected release              | Implemented change                                                                                                                                                                                          | Remaining adoption                                                                                                                                                         |
| ----------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Quality `v2.0.0` (published and deployed) | Deterministic impact plan and result verification, repository policy, shadow CI plan, owned Changesets renderer. Release and production verification completed. Existing full checks remain required.       | Consumer qualification is progressing; publication and deployment evidence is recorded below.                                                                              |
| Lumen `release/v5.3.0`                    | Quality v2 shadow policy, selective Apple checks, resolved-runtime cache identity, and docs deployment retries using an exact artifact ID and trusted checksum. Shared or unknown inputs broaden selection. | Published 5.3.0; package, docs, hosted MCP and release identity verified. Further Pawl adoption remains pending.                                                           |
| website `release/v5.4.0`                  | Cache archive site builds with runtime, calendar, timezone, and Git-history inputs; keep the current site fresh. Persist Turbo cache in existing workflows.                                                 | Locally integrated; measure cold/warm CI; qualify the shadow policy for archives, current site, assembly, browser and performance consumers. Retain production validation. |
| PostLens `release/v2.1.0`                 | Quality v2 shadow policy and one website build artifact feeding browser/visual checks and deployment; verify source, run, artifact identity, and content digest. Aggregate gate validates selected results. | Locally integrated; prove retry reuse in CI. Policy fixtures cover website, shared inputs and missing history; Apple qualification stays separate.                         |

Quality v2.0.0 was published and deployed on 2026-11-16 (America/Bogota):

- [PR #64](https://github.com/santi020k/quality/pull/64) merged as
  `ff490e9efbd5fdfbdb1e6c404f1741d04c57f585`. Both `v2.0.0` and `v2` resolved
  to that commit at verification; use the full commit for immutable workflow pins.
- The [release workflow](https://github.com/santi020k/quality/actions/runs/43992831909)
  published [v2.0.0](https://github.com/santi020k/quality/releases/tag/v2.0.0).
  All five native archives passed checksum and signed provenance verification;
  the published Action and installer smoke checks passed.
- The [deployment workflow](https://github.com/santi020k/quality/actions/runs/43993984409)
  deployed [the documentation site](https://quality.santi020k.com).
  All 13 live schemas matched the merged revision. Production browser checks
  passed 64 tests with two expected skips using a temporary harness that awaited
  the asynchronous theme toggle before testing navigation. The unmodified suite
  exposed a timing race in that test; the deployed theme persistence was verified.

Quality currently **plans and verifies**; it does not include a general execution
adapter that turns plan batches into platform jobs and collects results. The
pilots use repository-owned workflow logic. Quality's shadow plan does not skip
the canonical full gate. Cache reuse and artifact sharing do not independently
authorize selective release validation.

## Consumer implementation status

Quality v2 adoption and the later Pawl/Biome rollout are separate milestones.
Several Quality consumers have shipped; others retain validated release work or
external delivery blockers. Pawl adoption is still in qualification and must not
be described as deployed. Original dirty checkouts remain preserved.

| Project                 | Selected release               | Verified status and remaining boundary                                                                                                                                                 |
| ----------------------- | ------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Quality                 | 2.1.0 published; 2.2.0 working | v2 foundation published and deployed; 2.2 integrates newer pipeline and CLI work. Pawl pilot in progress.                                                                              |
| Lumen                   | 5.3.0                          | PR #129 merged; npm packages, docs, hosted MCP, Figma and Claude synchronization succeeded.                                                                                            |
| Marketing / Observatory | 0.6.0                          | Marketing PR #7 merged; release and both Worker deployments succeeded; both production smoke suites passed. Marketing is the sole deployment owner.                                    |
| OG                      | 1.2.2                          | PR #22 merged; npm publication, provenance/registry checks, immutable tag identity and website deployment verified.                                                                    |
| Auth                    | 0.6.0                          | PR #23 merged; eight npm packages and website delivery verified.                                                                                                                       |
| Cult                    | 2.4.0                          | PR #26 merged; release and website deployment verified.                                                                                                                                |
| Commitprompt            | 1.2.0                          | PR #40 merged; npm publication failed because the publishing credential is invalid. Credential replacement and automated retry remain pending.                                         |
| Komori                  | 0.5.0                          | PR #6 merged; prerelease and Social deployment verified. Apple/store delivery remains unconfigured.                                                                                    |
| Aaronmgz                | 3.1.0                          | PR #41 merged; refresh production verification before closing its rollout.                                                                                                             |
| Astro Doctor            | 1.8.0                          | PR #71 has passing hosted checks; pending final rollout integration and publication.                                                                                                   |
| Dep Beacon              | 1.5.0                          | PR #41 checks pass; delivery preflight rejects Zed fork access. npm, Marketplace, Open VSX and Cloudflare read checks passed.                                                          |
| ESLint Config Basic     | 3.8.0                          | PR #148 prepared; full release gate, zero-vulnerability audit and 405 browser checks passed. Pawl integration remains pending.                                                         |
| Website                 | 5.4.0                          | PR #170 prepared; full validation and 3,189 browser checks passed. Pawl integration, hosted matrix and deployment remain pending.                                                      |
| Coolstead               | 1.2.1                          | PR #46 prepared; portable shell regression fixed. Current physical-hardware/native distribution proof remains separate. Pawl pilot stopped at a reproduced scope bug.                  |
| KinJar                  | 0.1.1                          | Private repository created; PR #4 updated. Full prototype preflight and zero-vulnerability audit passed. No production/store deployment activated.                                     |
| RoadScore               | 1.4.0                          | PR #12 prepared with passing hosted checks. Native delivery still needs the private-repository Xcode Cloud boundary and release orchestration.                                         |
| PostLens                | 2.1.0                          | Qualified changes integrated locally. Full gate still blocked by Android LiteRT-LM qualification; no release push or store delivery claimed.                                           |
| Between Contractions    | 1.2.0                          | PR #80 prepared. Portable checks, 129 Android tests and 187 Apple tests passed; canonical version/changelog preparation completed locally. Integration/review/delivery remain pending. |
| Theme                   | 3.2.0                          | PR #77 prepared. Full validation, 244 tests, native wallpaper checks and independent review passed. Extension version/changelog prepared; publication remains pending.                 |
| Workscene               | 0.3.0                          | PR #35 prepared. Security/native timing fixes pass full validation and 11 browser checks. Required Xcode Cloud provider evidence remains an external merge gate.                       |
| Fenix                   | 1.5.0 working target           | Current release, production fix and Undici correction committed and integrated locally at 890dc82; full gate passed. Pawl adoption and release publication remain pending.             |
| MeMudo                  | 0.0.1 working target           | Release PR #15 reconciled with Lumen 5 and newer CI work; security and docs deployment fixes passed validation and are integrated locally at f219d04. Pawl adoption remains pending.   |
| Way                     | 1.0.0 working target           | Current release and PR #3 require final reconciliation and qualification.                                                                                                              |
| Profile                 | Unversioned                    | PR #4 merged; post-merge workflow passed. No application deployment.                                                                                                                   |
| Homebrew tap            | Unversioned                    | PR #4 merged; post-merge workflow passed. No formula publication claimed.                                                                                                              |
| TIL                     | Unversioned                    | PR #2 merged; post-merge workflow passed. Later changes require separate reconciliation.                                                                                               |
| Extensions registry     | Unversioned                    | PR #6 merged; post-merge workflow passed. No upstream extension acceptance claimed.                                                                                                    |

### Publication evidence

- Lumen: [release](https://github.com/santi020k/lumen/actions/runs/45283358577),
  [docs](https://github.com/santi020k/lumen/actions/runs/45283358546),
  [hosted MCP](https://github.com/santi020k/lumen/actions/runs/45285933830).
- Marketing and Observatory: [release and deployment](https://github.com/santi020k/marketing/actions/runs/45286998018),
  merged commit `555d9d203911015576cb2ec2ad1cc1a9609e1313`.
- OG: [release](https://github.com/santi020k/santi020k-og/actions/runs/45289509438),
  [website](https://github.com/santi020k/santi020k-og/actions/runs/45289424864),
  merged commit `0445683334af6a4c01328c60e8bda25c991624db`.

Do not merge or deploy the old standalone Observatory release: it would replace
the shared Worker with obsolete bindings. Marketing owns its rollout and recovery.
A passing workflow is necessary but does not replace production smoke checks,
package identity/provenance, hardware qualification or store/provider evidence.

### Pawl and Biome qualification

Use matching published versions of `@santi020k/pawl` and
`@santi020k/pawl-policy`, preserving strict checks and locked rules. Keep native,
framework and type-aware validation where the selected engines cannot enforce it.
Do not hide findings through a blanket baseline or broaden file exclusions to
work around a tool defect.

The first Quality and Coolstead pilots reproduced a nested Biome configuration
scope bug: inherited root-relative overrides and ignores are interpreted relative
to the child directory. The central fix and real-engine regressions shipped in
[Pawl 0.4 PR #10](https://github.com/santi020k/pawl/pull/10) at `14e2b71`. Both
packages are published with provenance identifying that merged commit; the release
tag and live documentation were verified. Consumer adoption now uses matching
0.4.0 packages from npm. Record reproducible findings, measured timings,
coverage boundaries and next improvements in Pawl's `improvement.md` after the
integrations are complete. Added lint coverage is not a measured speedup.

Persisted Turbo outputs include the resolved Node/pnpm runtime, platform and
architecture in task identity. The shared setup cache key alone identifies the
declared Node selector, which is insufficient to distinguish patch changes.
Runtime invalidation was verified against real task graphs. MeMudo, Aaronmgz and
Observatory also propagate dependency source hashes through virtual tasks, with
real Turbo regression tests for consumer invalidation. Fresh security and
clock-sensitive outputs remain outside inappropriate cache reuse.

## Initial repository inventory (2026-11-17)

The inventory below records the rollout scope; local implementation progress is
listed above. Remaining integrations and hosted qualification remain pending. This is a
pre-rollout inventory snapshot. The release column lists
locally observed `release/` refs, **not a decision that the highest version is
active**. Confirm the intended integration branch and its worktree owner before
editing. A dash means no local release ref was observed; it does not mean a new
version should be invented. Existing historical refs are retained in this table
to make ambiguity visible.

| Repository          | Observed release refs (under `release/`)           | Concrete policy and workflow boundary to prepare                                                                                                                                                                                   |
| ------------------- | -------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| aaronmgz            | —                                                  | Separate site build/lint/test from era captures; preserve `validate.yml` and Cloudflare `deploy.yml`.                                                                                                                              |
| astro-doctor        | `v1.5.0`, `v1.6.0`, `v1.7.0`                       | CLI diagnostics, compatibility fixtures, extension and docs nodes; retain Node/Windows compatibility, `publish.yml`, and Cloudflare docs deployment.                                                                               |
| auth                | `v0.4.0`, `v0.5.1`                                 | Package/adapter tests and website consumers; preserve `verify`, security audit, package release and website workflows. Authentication policy and migrations require explicit shared inputs.                                        |
| commitprompt        | `local-commitprompt-candidate`, `v1.1.1`, `v1.2.0` | CLI/package tests and docs build; retain `validate`, Changesets release and Cloudflare docs workflows.                                                                                                                             |
| ContracTrack        | `v1.0.18`, `v1.1.1`, `v1.2.0`                      | JavaScript, Android, API and website nodes; preserve separate iOS/macOS launch/monitor workflows, Android delivery and Cloudflare targets. Current checkout is `release/v1.0.18`; resolve the intended newer release explicitly.   |
| coolstead           | `v1.2.1`                                           | Portable checks and website nodes; keep Xcode Cloud qualification separate from the GitHub release/Cloudflare website path.                                                                                                        |
| cult                | `v0.3.0`, `v2.1.0`                                 | Build/check/test/verify and web deployment nodes; keep audit, Lighthouse and Astro diagnostics as explicit consumers. Current checkout is an archive branch: choose the release worktree first.                                    |
| dep-beacon          | `v1.3.0`, `v1.4.0`                                 | CLI/package tests, docs and editor extension nodes; preserve npm/GitHub release and separate Zed delivery. Advisory intelligence needs fresh security checks.                                                                      |
| eslint-config-basic | `v3.6.2`                                           | Config packages, representative playgrounds and docs; preserve package-dependent consumer tests, Changesets preparation, npm publication and release recovery.                                                                     |
| extensions          | —                                                  | Extension package/build tests and manifest validation; preserve existing CI and review checks. This checkout is a separate extension registry, not another app deployment.                                                         |
| fenix               | `v1.1.2`, `v1.2.0`, `v1.5.0`                       | App/package consumers, web and Cartera targets; reuse existing exact-tree CI evidence rules, with separate target delivery baselines. Preserve `verify` and both deployment workflows.                                             |
| homebrew-tap        | —                                                  | Formula/source checks and upstream artifact identities; use a small policy without Turbo. No application build or deployment workflow was observed.                                                                                |
| kinjar              | `v0.1.1`                                           | API, mobile and web checks plus `release:preflight`; retain dependency security and deployment-readiness packaging. Readiness bundles are not store or production delivery.                                                        |
| memudo.ai           | `v0.0.1`                                           | Site build/check/lint/typecheck and Cloudflare deployment; classify shared content/configuration conservatively.                                                                                                                   |
| observatory         | `v0.6.0`                                           | App/server/website checks, `verify`, and fresh security audit; preserve Cloudflare deployment and release workflow boundaries.                                                                                                     |
| roadscore           | `v1.4.0`, `v1.5.0`, `v2.0.0`                       | Mobile, API and website inputs plus shared contracts; retain `release:preflight`, deployment readiness, mobile build/submission and Cloudflare website workflows. Verify the configured mobile provider before changing execution. |
| santi020k           | —                                                  | Profile/content checks and generated assets; preserve profile, blog and scheduled snake workflows. No Turbo or application build is required.                                                                                      |
| santi020k-og        | `v1.2.2`                                           | Generator package, output fixtures and website consumers; retain `validate`, site inspection, npm/GitHub release and Cloudflare deployment.                                                                                        |
| santi020k-theme     | `v2.2.0`, `v3.0.0`, `v3.1.0`                       | Theme sources, generated packages, websites and consumer fixtures; keep Chrome, terminal and Zed release adapters separate.                                                                                                        |
| santi020k-way       | `v0.1.0`, `v1.0.0`                                 | Package/site build, tests and `verify`; retain check, website deployment and release workflows.                                                                                                                                    |
| til                 | —                                                  | Content/link validation policy only where useful. No workflow or package task gate was observed; establish a minimal real check before adding an aggregate success gate.                                                           |
| workspace-organizer | `local-workscene-assessment-20261008`, `v0.3.0`    | Extend existing API/native/website scope classification; retain the explicit native-provider gate, Xcode Cloud boundary, and separate Cloudflare API/website deployments. Current checkout is `release/v0.3.0`.                    |

Komori was recovered into an authoritative isolated checkout and prepared for
`release/v0.5.0`. Its original broken scratch checkouts (`komori-home-game`,
`komori-social-release`, and `komori-watch-validation`) remain untouched. It is
one consumer project. The native verification blocker is recorded above.

## Preparation and activation checklist

- [x] Publish Quality v2.0.0 through GitHub Actions and verify the native
      archives, published Action, installer, and release identity.
- [x] Deploy Quality's documentation and verify live schemas and desktop/mobile
      behavior against the merged release revision.
- [ ] For each pending repository, confirm its intended release and ownership;
      record current full-gate timing and bottlenecks.
- [x] Prepare source-only `quality-impact.json` and fixtures locally. Map
      shared inputs, task prerequisites, downstream fixtures, native adapters and
      deployment targets. This does **not** require waiting for publication.
- [ ] Implement and test the trusted execution adapter: consume dependency
      batches, bound parallelism, collect exact per-node exit status, and invoke
      `quality impact verify` from an always-running aggregate job. Do not execute
      contributor-supplied plans with release credentials.
- [x] Pin consumer binaries to published Quality v2.0.0 and the Action/reusable
      workflows to verified immutable identities. Publication is complete;
      adoption is committed; hosted and delivery status varies by consumer above.
- [ ] Run shadow plans beside the existing full gate. Exercise unknown paths,
      lockfiles, generators, renames, deletions, shared configuration, dependency
      consumers and missing history before approving selective required checks.
- [ ] Share immutable artifacts from the exact qualified revision; record a
      separate last-successfully-delivered revision for every deployment target.
      Failed delivery must not advance its baseline. Retry failed consumers while
      the verified artifact remains available; rebuild when it expires.
- [ ] Activate selective gates only after reviewing measured coverage. Keep a
      full-selection recovery switch and periodic full qualification. Report each
      repository's local integration, CI proof and production result separately.

Use Turbo for workspace task scheduling and caching, not as an Apple or store
delivery provider. Public Apple repositories use standard GitHub-hosted macOS
runners; private Apple repositories use Xcode Cloud. Verify actual repository
visibility before selecting or changing a provider. GitHub Actions orchestrates
portable checks and releases in both cases. Existing store review, signing,
protected environments, migration checks and deployment approvals remain
required. Parallelize independent work, but serialize shared output directories
and deployment writers to the same target.

The version/changelog layer continues to use reviewed Changesets and each
repository's release adapters. Adopting the owned renderer can be prepared with
local fixtures; it must not replace dependency/version propagation or infer
release impact from changelog fragments alone.
