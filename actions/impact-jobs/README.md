# Run an impact graph in GitHub Actions

Use this optional Action when one runner executes several commands from an impact graph.
For ordinary jobs, use the incremental planner and gate directly. No helper scripts are required.

1. Check out the repository, install Quality and run the incremental planner with the workflow token
   and read access to Actions. Use the step ID `reuse`.
2. Run `quality impact plan --format json` with your PR base or `--full`. Select the full graph whenever
   the planner requests a full run. Save the JSON in the runner's temporary directory.
3. Assign the ordered nodes to jobs. Pass the resulting `jobs` output to the required incremental gate.
4. In each selected job, check out the same revision and install its toolchain. Run the nodes in order.

Substitute the reviewed v5 release commit for `QUALITY_SHA`. Here the plan job exposes both
`steps.select.outputs.jobs` and `steps.select.outputs.nodes` as job outputs.

```yaml
# In the plan job
- id: select
  uses: santi020k/quality/actions/impact-jobs@QUALITY_SHA
  with:
    command: select
    plan: ${{ runner.temp }}/quality-impact-plan.json
    jobs: ${{ steps.reuse.outputs.jobs }}

# In the web job, guarded by fromJSON(needs.plan.outputs.jobs).web
- uses: santi020k/quality/actions/impact-jobs@QUALITY_SHA
  with:
    command: run
    nodes: ${{ toJSON(fromJSON(needs.plan.outputs.nodes).web) }}
```

The default configuration is `.github/incremental-ci.json`. Set `config` on both steps to override it.
The `impact` field points to the graph. Assign each root node once using `node` or `nodes`.
Dependent nodes inherit their prerequisite's runner. Keep prerequisites and their consumers in the
same job. The Action rejects ambiguous ownership, missing prerequisites and duplicate nodes.

The run command executes programs declared in the checked-out graph. Use read-only permissions
for pull requests and keep credentials and release steps in separate trusted jobs.
