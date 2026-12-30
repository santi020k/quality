# Quality 6 deployment preview

Use the [migration guide](migrate.md#prepare-for-quality-6) to update existing configurations.
Run `quality deploy audit` in an existing project before upgrading. It reads the checkout
without executing a project script, contacting GitHub or changing the pin. Add
`--format json` for the list of findings. Exit codes are 0 for no findings, 1 for findings
and 2 if the audit cannot run.

On the 5.4 development line, set `QUALITY_PREVIEW_V6=1` to test the defaults below.
A CLI built as version 6 applies them automatically. No policy file or profile is needed.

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
Actions jobs with direct publication commands. It flags common validation commands in
those places and a second build of a package that Turbo already builds for deployment.
Move source validation to the required job before removing the duplicate. If the deploy
script owns the build, use `build: false` on that target so only the script builds it.

The same findings stop `quality check`, `doctor`, `ci local`, `impact run`, `release check`,
`release publish` and `deploy plan`, `build` or `run` before work starts, including forced deployments.
With findings, `quality check` exits with status 1 and reports each error under
`deploy-audit` in the requested format, including `--sarif`. No configured task runs.
`quality doctor --format json` returns `ok: false` and a `deployment_findings` array
alongside the usual tool information. The array is omitted when the audit is clean.
Run `quality deploy audit` to check your fixes.

Quality also refuses a nested `quality check`, `quality ci local` or `quality impact run`
inside deploy steps. The audit cannot inspect arbitrary programs, dynamic commands
or remote actions. A clean audit alone does not establish that CI passed.

## Start a shared pnpm workflow

In a project with a root pnpm lockfile, set `QUALITY_SHA` to a reviewed Quality commit
that supports the shared workflow inputs.

```sh
quality ci github --shared-ref "$QUALITY_SHA"
```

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
