---

title: Compatibility and support
description: Understand Quality's stable contracts, exit codes, supported platforms, and upgrade policy.
---

## Stable contracts

`quality.yml` has its own integer `version`. A release rejects configuration
versions it cannot interpret instead of silently changing their meaning.

Read `schema_version` for each JSON result. Quality 6 uses version 2 for
`check`, `format`, `fix`, `doctor`, `repositories`, `stack check`, `ci plan`,
`ci local`, `ci show`, `impact verify`, `commit check`, `release check`,
`release status` and `release publish`. These reports require a boolean `ok`.
Other reports, including `check --dry-run`, keep version 1. A version 1 report can also have
`ok` if the command introduced JSON output in Quality 5.

`ci show` reads retained version 1 runs and prints version 2 JSON without
rewriting the saved files. Quality 6 writes new private run files with schema
version 2. The history list and comparisons stay at version 1.
For other saved Quality 4 reports, use the schema from the producing release and
read the original outcome fields. Published schemas validate the exact current producer
contract. Forward-compatible report readers should validate the fields they
consume and tolerate newly added report fields. Configuration and impact
verification inputs reject unknown fields.

SARIF output follows SARIF 2.1.0 and always contains a `runs` array. A SARIF log
that Quality reads, such as the review Action's `sarif` input, must contain
`runs` too.

Published schemas describe the current contract:

- [`check`, `format`, and `fix` reports](/quality-report.schema.json)
- [`doctor` reports](/quality-doctor.schema.json)
- [`repositories` reports](/quality-repositories.schema.json)
- [`stack check` reports](/quality-stack.schema.json)
- [`.quality-preset.json` metadata](/quality-preset.schema.json)
- [`local CI plans`](/quality-ci-plan.schema.json)
- [`local CI run reports`](/quality-local-ci.schema.json)
- [`local CI history`](/quality-local-ci-history.schema.json)
- [`local CI comparisons`](/quality-local-ci-comparison.schema.json)
- [`impact configuration`](/quality-impact.schema.json)
- [`impact plans`](/quality-impact-plan.schema.json)
- [`impact execution results`](/quality-impact-results.schema.json)
- [`impact verification reports`](/quality-impact-verification.schema.json)
- [`commit check` reports](/quality-commit.schema.json)
- [`deploy plan` reports](/quality-deploy.schema.json)
- [`release check`, `release status`, and `release publish` reports](/quality-release.schema.json)
- [Check previews](/quality-check-plan.schema.json)
- [Migration audits](/quality-migrate.schema.json)
- [Stack updates](/quality-stack-update.schema.json)
- [Hook status](/quality-hooks-status.schema.json)
- [Preset inspection](/quality-preset-inspection.schema.json)
- [Task preset suggestions](/quality-task-presets.schema.json)
- [Task imports](/quality-tasks-import.schema.json)
- [Flaky test reports](/quality-flaky.schema.json)
- [Readiness reports](/quality-readiness.schema.json)
- [Deployment history](/quality-deploy-history.schema.json)
- [Deployment operations](/quality-deploy-run.schema.json)
- [Local release operations](/quality-release-local.schema.json)
- [`quality.yml`](/quality.schema.json)

Impact configuration and execution results also use `schema_version: 1`. Their
schemas validate the JSON structure and value constraints. `impact verify`
additionally checks the committed source, complete dependency graph, plan
identity, and one result per selected node. A schema-valid result file alone
does not prove that its checks ran. Plans must be verified by the same Quality
version that generated them; regenerate plans after upgrading.

Within a stable CLI major release, existing command names, flags, built-in
adapter IDs, GitHub Action input and output names, and fields required by the
published report schemas remain compatible. New optional fields, adapters, and
flags may be added. Removing or changing the meaning or type of an existing
contract requires a new CLI major release or report schema version.

The `agent` format is a bounded human- and model-readable Markdown presentation,
not a versioned machine contract. Its headings and limits may evolve within a
major release. Integrations that require stable fields or complete diagnostics
must use JSON or SARIF.

Preset output is intentionally upgradeable. A minor release may update pinned
analyzer versions or generated policy, but `quality preset diff` and
`quality preset update --dry-run` expose the change before files are replaced.

## Exit codes

| Code | Meaning                                                                                                                                               |
| ---: | ----------------------------------------------------------------------------------------------------------------------------------------------------- |
|  `0` | The command completed and its selected policy was satisfied.                                                                                          |
|  `1` | The command completed but found diagnostics, missing required tools, failed configured checks, preset drift, or selected repository-audit conditions. |
|  `2` | The command could not complete because its invocation, configuration, project discovery, or I/O was invalid.                                          |

Do not parse human-readable output to distinguish results. Use JSON or SARIF
and inspect normalized statuses, `failure_kind`, diagnostics, and summaries.

`quality pull` follows this table. A failed `pre-pull` gate is `1`. A `git pull` that fails
after the gate passed is `2`, and the message names Git's status. Earlier releases exited with
Git's own status, which could be `1` and read as a failed gate. Status `2` also covers a missing
gate, invalid configuration and invalid arguments. A script that needs Git's own status can run
the gate and the pull as two commands:

```bash
quality ci local --hook pre-pull -- --ff-only origin main && git pull --ff-only origin main
```

Arguments after `--` reach steps with `pass_hook_args: true`, as they do with `quality pull`.

An invocation that this binary cannot parse still exits with `2`. When the project pins another
version, Quality first tries to hand a project command to the pinned release, which may know it.
If that release does not run, the pin's diagnostic follows the parse error on stderr. Arguments
that name no command, and commands that run under any pin, keep the parse error alone. See
[local CLI resolution](https://github.com/santi020k/quality/blob/main/docs/local-cli.md).

## Supported platforms

Prebuilt releases support:

- macOS on Apple Silicon and Intel
- Linux on ARM64 and x86-64 with glibc
- Windows on x86-64

The CLI and GitHub Action are tested on Linux, macOS, and Windows. Individual
analyzers retain their own platform requirements; for example, Swift checks
normally require macOS and Android checks require a compatible JDK and Android
toolchain.

The latest stable major release receives fixes. Older major releases may receive
critical security fixes when explicitly announced. Analyzer compatibility is exercised by
the repository's real-adapter CI using pinned representative versions, while
repository-local command and argument overrides remain available when an
upstream analyzer requires a different invocation.

## Upgrade and rollback

Pin exact release tags in CI for reproducibility. Review the changelog, update the pinned version, then run `quality doctor` and the full
repository gate. Keep the previous binary and configuration available. To
[roll back](/upgrading-to-quality-6/#roll-back), restore the working
`quality.yml`, scripts and version pins together, then rerun the full gate.

To upgrade from 5.x, run `quality migrate` with the Quality 6 binary before
changing your pin. Follow [Upgrade to Quality 6](/upgrading-to-quality-6/).
The Quality 6 root Action requires CLI 5.0.0 or later.

For a 4.x repository, follow [Upgrade to Quality 5](/upgrading-to-quality-5/).
To move from 3.x, follow [Upgrade to Quality 4](/upgrading-to-quality-4/). From
2.x, start with [Upgrade to Quality 3](/upgrading-to-quality-3/).
