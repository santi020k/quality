# Impact pipelines

Quality separates validation planning from execution and delivery. Turborepo
continues to schedule and cache workspace tasks; native tools keep their own
build caches. `quality release` prepares and publishes versions.
[`quality deploy`](../apps/site/src/content/docs/deployments.md) selects and runs
deployments from its own section of `quality.yml`.

## Plan a committed revision

Declare `quality-impact.json` at the repository root. This repository's own file
selects the checks for its pull requests.
Existing `quality.yml` check tasks and `quality ci plan` are unchanged.

```sh
quality impact plan --base origin/main --head HEAD --comparison merge-base --format json > plan.json
quality impact plan --full --format json > full-plan.json
```

PR validation compares the merge base with the selected head. For deployment
planning, use `--comparison direct --base LAST_DELIVERED_SHA --head HEAD` and
resolve the baseline separately for each target. A failed deployment must not
advance that target's baseline. Plans inspect committed inputs; uncommitted
edits are not evidence for a CI revision. Use `quality check --changed` for
local source checks.

The configuration has `schema_version: 1`, `global_inputs`, `ignored_inputs`,
and a map of `nodes`, and may name its schema with `$schema` for editors.
`ignored_inputs` lists paths, such as `artifacts/` or root Markdown files, that
never select a node and never make the plan full. Each node has a `command`
and can specify `args`, `working_directory`, `inputs`, `depends_on`, `always`
and `outputs`. Inputs are exact paths or directory prefixes ending in `/`.

For a build, declare the files it must produce with an entry such as
`"outputs": ["dist/bundle.txt"]`. Use exact paths relative to the repository
root. Each file can have only one producer. Ignore generated files in Git
when a run writes release evidence with `--results`.

Published Draft 2020-12 schemas describe the
[configuration](https://quality.santi020k.com/quality-impact.schema.json),
[plan](https://quality.santi020k.com/quality-impact-plan.schema.json),
[execution results](https://quality.santi020k.com/quality-impact-results.schema.json),
and [verification report](https://quality.santi020k.com/quality-impact-verification.schema.json).
Schema validation checks structure and value constraints; the CLI additionally
rejects unknown dependencies and cycles, recomputes the plan, and requires one
result for each selected node. Use the same Quality version to plan and verify.

A changed input selects its owning node and downstream consumers. The plan also
includes prerequisite nodes and deterministic execution batches. Shared inputs,
unclassified files, or unavailable Git comparison data select the complete
configured graph. Malformed configuration and dependency cycles fail planning.
Keep the configuration and planner implementation in global inputs. Ignoring a
path is an explicit assertion that it cannot affect any configured check.

Use [`quality impact audit --last 50`](check-performance.md#find-broad-validation-rules)
to see which global or unclassified paths trigger full validation in recent history.

## Execute and verify

`quality impact plan` never executes commands. `quality impact run` computes
the same plan and runs its selected nodes through Quality's worker pool: a node
starts once the nodes it depends on have passed, independent nodes run in
parallel (`--jobs` bounds them), and the dependents of a failed node are
skipped, which fails the run.

```sh
quality impact run --base origin/main --plan plan.json --results results.json
quality impact run --full
```

`--plan` and `--results` write the files `quality impact verify` reads, with one
`passed`, `failed`, or `skipped` record per selected node. Quality 5 uses the cache
only with `--cache`. [Quality 6](quality-6.md) enables reuse by
default for runs without `--results`. Use `--no-cache` for a fresh run that also
skips cache writes.
With reuse enabled, a node that declares `inputs` reuses a clean pass while those inputs, every
global input, the impact configuration, and the repository's lockfiles and
runtime pins are unchanged. `always` nodes and nodes without inputs run every
time, and a cached node runs again whenever a node that depends on it must run.
A reused pass is recorded as `passed`. Leave `--cache` off when the results are
release-qualification evidence that must come from this run.

The cache stores pass records and cannot restore generated files. A node with
`outputs` runs whenever the plan selects it, even with `--cache`. If any declared
file is missing after the command succeeds, Quality fails the node and skips its
dependents. Declaring outputs does not affect which nodes the plan selects.

A workflow may instead consume the plan itself: it reads the selected nodes
and their dependency batches, runs the declared commands, and records results.
Use Turbo for workspace parallelism and separate jobs for different platforms.
Never execute a plan downloaded from an untrusted contributor with credentials.

```json
{
  "schema_version": 1,
  "plan_id": "identity from the plan",
  "head": "resolved source revision from the plan",
  "results": [{ "id": "site-build", "status": "passed", "exit_code": 0 }]
}
```

```sh
quality impact verify --plan plan.json --results results.json --format json
```

Verification requires a clean checkout with the policy committed at the planned
revision. Only the exact untracked plan and results files supplied to the verifier
are exempt; ignored build artifacts are allowed. Planning can preview a local
policy, but such a policy cannot satisfy verification until committed.

Tracked paths marked `assume-unchanged` or `skip-worktree` are rejected because
those index flags can hide source edits. Use a fresh full checkout or clear the
flags and restore the complete source before verifying. Quality never changes
the index. Modified or untracked submodule source also fails verification, even
when the checkout's Git configuration normally hides submodule changes.

Supply exactly one successful result per selected node. Missing, duplicate,
unknown, skipped, failed, or cancelled results must not satisfy the gate. The
identity (`git-blob:<digest>`, calculated with Git) binds the plan and revision;
it does not authenticate whoever supplied
the results. Keep plan generation, results, and artifact provenance within a
trusted workflow. This initial contract does not authorize cross-run reuse of
arbitrary evidence. Turbo may reuse its valid task cache during execution.

## Cache and artifact boundaries

Cache identities must include relevant source and transitive inputs, task
configuration, dependency resolution, toolchain, platform, and output-affecting
environment. Live advisory checks, production state, and migrations need fresh
verification. Website clock and network inputs must be explicit snapshots or
freshness inputs before caching their output.

Build release artifacts from the merged main revision. Share the same output
between validation and delivery and verify its source revision and digest.
Retry failed jobs against that artifact; do not rebuild after every provider
failure. Retain separate state for validation, artifact identity, and actual
delivery. Serialize writers to a shared output directory and deployments to the
same production target.

## Adoption and recovery

Keep the complete release gate while comparing impact plans with real full
runs. Test shared configuration, generators, deletions, renames, lockfiles,
unknown paths, and transitive consumers before changing required selection.
An always-running final gate must verify every selected result. A periodic full
run supplements, but does not replace, affected release qualification.

Pin a published Quality release before adopting `quality impact run` in
consumers.
Restore full selection with `quality impact plan --full`. The canonical
`pnpm validate` and production browser gate remain the recovery path. There is
no persisted application-data migration.

## How this repository uses it

The required "Affected checks" job plans the pull request from its base commit,
installs Chromium only when the plan selects `site-browser`, then runs the plan
and uploads it with its results. Manual runs and release branches plan the full graph,
which covers every part of `pnpm validate` and the browser suite. Manual runs never reuse
earlier results. Release pull requests reuse jobs that already passed the full graph for an
earlier commit when nothing they read changed. Pre-push runs the same graph with
`pnpm run ci --full` after preparing Chromium. The Release workflow runs `pnpm run validate:release` alongside
the native builds. The Linux x64 job supplies the locked release build of the
CLI and smoke-tests its archive. Both registry publishers require that job
and all the other validation steps to pass.

On hosted pull requests the Rust node checks and tests the CLI. The playground
builds and runs the debug binary. Pre-push and manual runs also compile the
optimized binary. Publication builds each optimized target from clean sources.

The `rust` node's tests build into `target/tests`. Every Cargo command deletes
and links `target/debug/quality` again, even when nothing changed, and the
`analyzers`, `release-contracts` and `playground` nodes run Cargo beside it, so
tests that started that binary would find it missing.

The dependency audit and release-reference checks stay fresh. Analyzers cover
source, documentation and configuration. Version contracts also read the CLI,
Action, workflow tests, release references and policy docs. A spelling dictionary
change runs the analyzers without rebuilding packages. Changes to CI planning,
shared setup or unknown paths still require the full graph.
The incremental action reports the previous runner time of jobs triggered by shared
or unclassified paths in `metrics.broadReruns`. This is separate from estimated
savings. Inspect those paths with `quality impact audit --last 50` before
narrowing a rule.

Set `QUALITY_CI_FULL` to `true` in the workflow to turn selection and reuse off, or
`QUALITY_CI_FULL_GRAPH` to `true` to plan every node while still reusing passed jobs.

## Release notes

Change files in `.changeset` remain the source of version intent and migration
notes. [`quality release`](../apps/site/src/content/docs/releases.md) turns them
into versions and changelogs without network access. A change file never
substitutes for source-based impact analysis.

## Reuse a checked site in production

For a main-branch push, run independent deployment plans in parallel. Give each
target its own concurrency group and baseline. Only wait for a package release
if the site uses the published version or promises that version is available.

When required CI already builds the site, set `site-directory` on
`reusable-pnpm-ci.yml` to its checkout-relative output, for example
`apps/docs/cloudflare/dist`. Use Quality 6 and make sure the command produces
the final site including `index.html`. In the same workflow, make
`reusable-deploy.yml` depend on that job and pass its three outputs together.

```yaml
needs: ci
with:
  validated-sha: ${{ needs.ci.outputs.validated-sha }}
  site-id: ${{ needs.ci.outputs.site-id }}
  site-digest: ${{ needs.ci.outputs.site-digest }}
  directory: apps/docs/cloudflare/dist
  target: docs
  environment: production
  deploy-filter: "./apps/docs..."
```

The deploy workflow verifies the selected artifact before metadata checks and
again before publication. Leave both site outputs out to build only after the
plan selects the target. A partial pair or a digest mismatch fails the job.
Use a separate build when production environment variables change the output.

For a separate deployment triggered by a successful release on main, see
[Quality's release](../.github/workflows/release.yml) and
[site deployment](../.github/workflows/deploy-site.yml). The producer records
`quality deploy artifact create` after validation and names the upload
`quality-TARGET-ATTEMPT-DIGEST`. Use the numeric workflow run attempt and the
digest from the command's GitHub output. Include hidden files. The consumer
checks out the current main revision, installs Quality 6 and calls
`actions/reuse-site` with read access to contents and actions. Pin the action
to a reviewed commit. Supply the expected producer workflow path, target and
output directory. Only skip the equivalent checks and build when its
`reused` output is `true`. Rebind the verified files to the deployment run
before passing them to the protected publication job.
