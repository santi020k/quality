# Run checks once with Quality 6

Use the [migration guide](migrate.md#prepare-for-quality-6) to update existing configurations.
Run `quality deploy audit` in an existing project before upgrading. It reads the checkout
without executing a project script, contacting GitHub or changing the pin. Add
`--format json` for the list of findings. Exit codes are 0 for no findings, 1 for findings
and 2 if the audit cannot run.

Quality 6 uses these defaults on every run. No environment switch, opt-in policy,
cache declaration or per-project job map is needed.

## Review the defaults before upgrading

Automatic checks run the repository's own scripts. Upgrade only repositories
you trust, and run `quality migrate` first. It lists the checks a
`quality.yml` without `profile` gains, runs none of them, and flags every
exception without a reason.

- A policy without `profile` runs as `recommended`. Set `profile: minimal` with
  a `profile_reason` to opt out of automatic checks.
- `enabled: false`, `check: false` and `required: false` need a `reason` that is
  not blank, for tasks and tools. Use `off` or `reported` only when a preset
  supplies the reason through `extends`. `quality migrate --write` never writes a reason.
- With a `stack` section, `auto-stack` runs `quality stack check`. With a
  `release` section, `auto-release` runs `quality release sync --check`, or
  `quality release check` on a `release/*` branch.
- With `quality-impact.json`, a regular `quality check` plans the affected CI
  nodes, including uncommitted edits. It runs none of them.
- `--quick` and `profile: minimal` skip discovery.
- Run `quality hooks install` to add default hooks. A policy that already lists
  hooks without a profile keeps exactly those events.

## Set up and hand off

`quality init --dry-run` previews the policy, the `.quality-version` pin, the
managed `AGENTS.md` section and the Git hooks. `quality init --setup` applies
them all. Leave parts out with `--skip policy,pin,instructions,hooks`. Plain
`quality init` writes only `quality.yml`. Setup preserves unmanaged hooks and instructions.

People and coding agents follow the same policy. Run `quality check` before
handoff. Its report shows whether the run was complete, quick, narrowed, empty
or incomplete, the next command to run, disabled checks with their reasons and
the planned CI impact. JSON reports carry the same data in `validation`.
A regular `quality check` can be complete. A run narrowed with `--changed`,
`--only` or `--exclude` is always partial.

## Where checks run

| Stage      | Responsibility                                                                                                |
| ---------- | ------------------------------------------------------------------------------------------------------------- |
| Pre-push   | Audit publication policy and run local-only checks. Keep full local validation when CI coverage is uncertain. |
| CI         | Run the authoritative source checks. A local pass cannot authorize publication.                               |
| Deployment | Reuse the trusted build, publish, verify the live revision and record success.                                |

For a new checkout, run `quality ci github` once to generate the workflow and
`quality hooks install` to install the local launchers. Commit the workflow and make
its gate required in GitHub. Quality cannot install Git hooks in another clone or
change branch protection by running a local check.

The push hook reads committed GitHub workflows. The generated Quality gate takes
responsibility for the default full suite on pushes to `main`. Other branches keep the local
suite because a push may have no open pull request. An unconditional push job can also own
matching root package commands such as `pnpm test`, `npm run lint` and
`pnpm run typecheck`. Only a push to a github.com remote hands checks to CI, and a job
owns a check only through steps after one unconditional `actions/checkout` of the
pushed commit. A checkout of another repository, ref, path or partial tree, or a later step
that replaces the source, keeps the checks local. The same applies to workflow changes,
conditional jobs, different directories and custom environments. Commands that Quality cannot match,
device checks and security checks stay local. Run `quality ci local` to exercise the
configured local gate explicitly.

For a retry in the same clone, Quality can reuse a passing local source check for
up to one hour. It checks the clean commit, branch, refs, push input, command,
platform, Quality version, every inherited environment variable, cache salt and the
toolchain files the step resolves, such as its executables, rustup and Cargo settings,
Go's environment file, the selected Xcode and the last package install. When those files
cannot identify the toolchain, such as behind a version manager's shim, the step runs
fresh. A focused
`quality ci local --step N` runs the selected step fresh. GitHub Actions never uses
these records. Unrecognized scripts, steps with custom environments, security
checks and commands that publish or depend on live services run fresh.
The cache cannot track uncommitted changes to ignored dependencies. Use a fresh
`QUALITY_CACHE_SALT` after changing local tools outside the repository.

## Run source checks once

Keep lint, type checks and the test suite in required CI. Make the job that publishes
depend on that gate. A retry can then run the failed job and keep the successful build.
Keep release approval, registry checks, fresh security audits, credentials, smoke tests
and live revision checks in their existing trusted jobs.

A single GitHub Actions job can validate pull requests and publish pushes.
For example, guard the validation step with `if: github.event_name == 'pull_request'`
and the publish step with `if: github.event_name == 'push'`. The audit checks each
validation step against every publisher in the job. It recognizes simple comparisons
with stable values such as the event name or ref. When it cannot rule out overlap,
keep the steps in separate jobs.

Quality checks deploy steps, package deploy scripts, `release.before_publish` and GitHub
Actions jobs that publish directly or through package scripts. It flags validation commands in
those places and a second build of a package that Turbo already builds for deployment.
Move source validation to the required job before removing the duplicate. If the deploy
script owns the build, use `build: false` on that target so only the script builds it.

The same findings stop the pre-push hook, `quality check`, `doctor`, `ci local`, `impact run`, `release check`,
`release publish` and `deploy plan`, `build` or `run` before work starts, including forced deployments.
With findings, `quality check` exits with status 1 and reports each error under
`deploy-audit` in the requested format, including `--sarif`. No configured task runs.
`quality doctor --format json` returns `ok: false` and a `deployment_findings` array
alongside the usual tool information. The array is omitted when the audit is clean.
Run `quality deploy audit` to check your fixes.

Quality also refuses a nested `quality check`, `quality ci local` or `quality impact run`
inside deploy steps. The audit cannot inspect arbitrary programs, dynamic commands
or remote actions. A clean audit alone does not establish that CI passed.

## Generate CI

Run `quality ci github` without arguments. A root pnpm lockfile selects the reusable
workflow when it covers the project's setup. Quality generates a platform workflow instead
when the project needs macOS, Rust, Java, Tilde or Swift analyzers, when its only Node.js
version file is `.nvmrc`, or when you pass `--install`.
Both use the CLI release that generated them. To pin a reviewed shared workflow commit
instead, use `quality ci github --shared-ref "$QUALITY_SHA"`.

The generated workflow checks changes against the pull request base and runs the
repository gate on main and merge queues. Explicit project commands take precedence.
Only the default branch saves the pnpm and Quality caches and, when the root contains
`turbo.json` or `turbo.jsonc`, the Turbo task cache. Existing workflow files stay untouched
unless you explicitly replace them.

## Retry an impact graph

Run `quality impact run --full` twice. The second run can reuse clean passes for nodes
with declared inputs. Changes to those inputs, global inputs, the graph, dependencies,
lockfiles or runtime pins invalidate reuse. Failed checks, nodes without inputs and
`always: true` nodes run again. Use `always: true` for live checks and tasks that must
produce files on every run. A cached pass cannot restore build output. Use
`--no-cache` to skip reading and writing the cache for one run.

`quality impact run --results results.json` still requires fresh evidence by default.
Explicit `--cache` selects the separate commit-bound cache. Release validation and
flakiness measurements stay fresh.

If a selected node must produce files, list them in `outputs` in
[`quality-impact.json`](impact-pipelines.md). For example, add
`"outputs": ["dist/bundle.txt"]` to a bundle node. Quality runs the command on
each selected build and checks that the file exists before running dependents.

## Reuse a static site in a deployment

Commit changes to tracked files before `quality deploy run`, even with
`--skip-build`. Both staged and unstaged edits stop deployment. Keep generated
artifacts in untracked or ignored paths.

Have the trusted build job run `quality deploy artifact create apps/site/dist` on the
tested site and pass the digest as a job output. Restore the complete directory by
artifact ID in a job on the same commit and workflow run. Set the target's
`revision_file` to `apps/site/dist/release.json` and write it before step one.

```yaml
- name: Publish the verified site
  env:
    QUALITY_ARTIFACT_DIGEST: ${{ needs.build.outputs.digest }}
    GH_TOKEN: ${{ github.token }}
  run: quality deploy run --target site --require-revision-check
```

With that trusted output, Quality verifies the directory containing the revision file
and skips the shared build. A changed file, different commit, different run or ambiguous
selection stops publication, including with `--skip-build`. Check the current production
ref and preserve environment approval and credential isolation. The digest binds bytes
to a commit and workflow run. Its trust comes from the job that supplied it.
