---

title: Commands
description: Every Quality CLI command, from init and check to hooks, release, and deploy.
---

## `quality migrate`

Run `quality migrate` with Quality 6 before changing a 5.x pin, or with
Quality 5 before changing a 4.x pin. The audit checks the pin, configuration,
custom adapters, new automatic checks, disabled checks, deploy markers, Knip,
incremental CI, managed hook launchers, root npm dependencies and scripts,
and `santi020k/quality` workflow pins and inputs. It previews by default and
works even with an invalid pin. Use `quality migrate --write` to convert
`custom` adapters into tasks. In Quality 6, `--write` also converts old Way
aliases and recognized deploy marker steps.

| Exit code | What to do                                                |
| --------- | --------------------------------------------------------- |
| `0`       | Read any nonblocking `review` findings before proceeding. |
| `1`       | Resolve the `action` findings and repeat the audit.       |
| `2`       | Fix the error that prevented the audit from running.      |

```bash
quality migrate
quality migrate --format json
quality migrate --write
```

For automation, use `quality migrate --write --format json`. Check `written`
for edits and `ready` for remaining blockers. The command can convert
`quality.yml` successfully and still exit with code 1 while the pin names
Quality 5. Inspect `findings` for the next steps.

Migrations such as `quality migrate` and
`quality baseline migrate` preview unless you pass `--write`. Commands that write
by default, such as `quality init` and `quality preset apply`, take `--dry-run`
for a preview.

For step-by-step instructions, see [Upgrade to Quality 6](/upgrading-to-quality-6/).
For a 4.x pin, start with [Upgrade to Quality 5](/upgrading-to-quality-5/).

### Prepare for Quality 6

Quality 6 rejects legacy adapters and preset aliases. Run `quality migrate`
with the Quality 6 binary before updating the pin to `6.0.0` to preview the
following conversions.

- `custom` adapters become `tasks`.
- The Way aliases `santi020k`, `santi020k@1` and `npm:@santi020k/way` become
  `"@santi020k/way@1"`.
- Shell steps that write a deploy revision marker become `revision_file`.

The audit also lists the automatic checks that a `quality.yml` without
`profile` gains in Quality 6, with their commands, and runs none of them. It
flags each `enabled: false`, `check: false`, `required: false`, `off`,
`reported` and `profile: minimal` without a reason. `--write` never fills in a
reason.

Legacy adapters, removed aliases and missing reasons block the upgrade.
If a conversion needs a manual edit, `--write` leaves the whole file unchanged.
Make that edit first and rerun the command. Only `quality.yml` can change.
Update the pin, scripts and workflow references yourself.

Check your configuration with the [`quality.yml` schema](/quality.schema.json),
also published as [`quality-v6.schema.json`](/quality-v6.schema.json).
Quality 6 rejects `custom` and the old aliases in normal commands.
`quality migrate` still reads them to convert the file. `"@santi020k/way"` and
`"@santi020k/way@1"` keep working. `quality deploy migrate` is removed in
Quality 6. Reinstall hook launchers that rely on `GIT_EXEC_PATH` with
`quality hooks install`, then run `quality hooks status`. See
[Prepare for Quality 6](https://github.com/santi020k/quality/blob/main/docs/migrate.md#prepare-for-quality-6)
for history, Cargo, Action and incremental CI changes.

## `quality init`

Detect intentionally configured analyzers and write a starter `quality.yml`.
Existing configuration is not overwritten implicitly. A root
`verify:quality`, `verify`, `validate`, `check`, `pre-push`, or `prepush`
package script becomes the repository gate without duplicating analyzer
checks. A serial chain such as `pnpm run lint && pnpm run test` becomes one
task per named script, with `depends_on` keeping the original order. Other
gates run as one `repository-check` task in the package manager's script
environment. For split gates, the generated file and command output point to
`quality tasks import --independent-known --force` and declaring `inputs` as
the next steps toward parallel, cached runs.
Otherwise, a root `typecheck` or `type-check` script becomes a change-aware
task.

Plain `quality init` writes only `quality.yml`. Preview or apply the complete
setup with these commands.

```bash
quality init --dry-run                      # preview every part, write nothing
quality init --setup                        # apply every part
quality init --setup --skip pin,hooks       # leave out selected parts
```

The setup has four parts. `policy` is `quality.yml`, `pin` is
`.quality-version`, `instructions` is the managed section of `AGENTS.md` and
`hooks` installs the Git hooks. `--skip` takes a comma-separated list of parts.
`--dry-run` prints the policy on standard output and the other details on
standard error. `--setup` checks every part first and writes nothing when one
would overwrite unmanaged instructions or hooks. It preserves an existing
policy unless you pass `--force` and refuses to replace a different pin.

Choose the canonical repository gate explicitly when a project exposes both a
fast local workflow and a complete release workflow:

```bash
quality init --gate fast
quality init --gate full
```

A `quality.yml` without `profile` already runs the
[automatic checks](/configuration/#profiles-and-automatic-checks). Record the
profile explicitly with these commands.

```bash
quality init --upgrade                              # print the result and the discovered checks
quality init --upgrade --write                      # save profile: recommended
quality init --upgrade --profile minimal --write    # opt out of automatic checks
```

`--upgrade` previews by default and leaves the rest of the file as written. It
adds a root `profile` key when the file has none. When the file already sets a
profile, `--profile` must match it. `--write` requires `--upgrade`, and
`--upgrade` conflicts with `--force`, `--install`, `--expanded`, `--gate`,
`--setup` and `--skip`.

## `quality preset`

Inspect or apply built-in, language-aware analyzer policies:

```bash
quality preset list
quality preset show recommended
quality preset apply recommended --dry-run
quality preset apply recommended
quality preset apply strict --install
quality preset diff
quality preset update --dry-run
quality preset update --install
quality preset setup
quality preset setup --install
```

The profiles are `minimal`, `recommended`, and `strict`. Automatic detection
covers JavaScript/TypeScript/Astro, Python, Rust, Swift, Kotlin/Android, and GitHub
Actions. Use `--only javascript,rust` to limit generation, `--force` to replace
differing target files after review, and `--gate fast|full` to select an
existing root package script for the generated `quality.yml`.

Application performs a full conflict check before writing anything. Files with
the intended contents are left unchanged. Without `--install`, the CLI prints
the pinned package-manager command needed by JavaScript presets; with it, only
missing dependencies are installed.

Applying a preset writes `.quality-preset.json`, which records the preset
catalog version and generated-file fingerprints. `preset diff` exits with
status 1 when files, dependency pins, or the catalog differ. `preset update`
refreshes untouched generated files, merges `quality.yml`, and replaces only
the marked Kotlin block in `.editorconfig`; edited whole-file targets require
an explicit `--force`.

JavaScript setup installs [Pawl](https://pawl.santi020k.com) and the exact Biome
version it needs. `preset setup` prints native installation or Gradle/SwiftPM
guidance, while `preset setup --install` executes supported platform commands.

`preset list`, `preset show` and `preset diff` accept `--format json` for scripts.
The [preset schema](/quality-preset.schema.json) describes the applied-preset record.

## `quality config`

Inspect the full policy or preview a shorter file. Neither command writes files.

```sh
quality config show
quality config show --format json
quality config simplify
quality config simplify --extends @santi020k/way@1
quality config simplify --compact --extends @santi020k/way@1
```

For a [team preset](/configuration/#share-a-preset-through-an-npm-package)
already installed in the project, preview adoption with
`quality config simplify --extends @team/quality-preset`. The `npm:` prefix
is optional for scoped packages. To preview removing it from an existing
reference, run the same command and review the printed YAML.

`show` includes automatic checks and hooks. `simplify` removes redundant
defaults and uses matching task and hook presets. It rejects a
[shared configuration](/configuration/#shared-configuration) that changes
the effective policy. Add `--compact` for [short workflow forms](/configuration/#compact-workflows).
This preview rewrites formatting and keeps only header comments. Review the
preview before replacing your file.

## `quality doctor`

Validate configuration and explain enabled, available, optional, and missing
tools. For applied presets, doctor also reports whether the catalog and pinned
dependencies are current, need an update, or are incompatible.

```bash
quality doctor --format agent
```

The agent format summarizes required action and the checks available for the
next run. Doctor retains the same exit status in every output format. It does not
write SARIF, because it reports setup rather than code findings; use
`--format json` for a machine-readable result.

Doctor also warns when `quality.yml` configures Git hooks that are not
installed, and names `quality hooks install`. The warning does not change the
exit status, and doctor leaves it out when `CI=true`, because CI does not
install hooks. In a repository that Pawl manages, Biome, Oxlint, ESLint, and
Prettier show as run by Pawl rather than not detected.

## `quality check`

Run all applicable analyzers concurrently and normalize their diagnostics.

Unless `quality.yml` sets `profile: minimal`, the run also includes
[automatic checks](/configuration/#profiles-and-automatic-checks) and picks its
scope from the branch:

```bash
quality check           # compare a feature branch with origin/HEAD, or check everything
quality check --quick   # uncommitted changes against HEAD, without discovered tasks
quality check --full    # the entire project
```

`--full` conflicts with `--quick` and `--changed`. Automatic checks run the
repository's scripts, so use them only in repositories you trust. With
`quality-impact.json`, the report also lists the CI nodes your change affects.
Quality plans them and runs none.

Human, agent and JSON check reports include a validation section. It tells you whether the run
covered the whole applicable gate.

| Coverage     | Meaning                                                                     |
| ------------ | --------------------------------------------------------------------------- |
| `complete`   | Every applicable check ran and produced a result                            |
| `quick`      | `--quick` left out tests and builds                                         |
| `narrowed`   | An explicit filter limited the run or `--fail-level error` allowed warnings |
| `empty`      | No check ran                                                                |
| `incomplete` | A check failed, was missing, did not start or had truncated output          |

A regular `quality check` follows the automatic scope and can be complete.
A run you narrow yourself is always partial. The report suggests a next step,
usually `quality check` or `quality doctor`. The section also lists
disabled checks with their reasons and marks those disabled since the comparison
base when Quality can read it. JSON reports carry the same data in `validation`,
with `complete`, `coverage`, `reasons`, `next_command`, `disabled`,
`comparison_base` and `impact`. Run `quality check` before handoff and confirm
it is complete.

Preview the exact invocation inputs without starting analyzers:

```bash
quality check --dry-run
quality check --dry-run --explain --changed origin/main
quality check --dry-run --explain --only eslint,astro-check
```

The text plan displays executables, argument arrays, working directories, and
analyzer-specific environment overrides. Add `--explain` to see changed inputs,
including deleted paths, selection and skip reasons, and whether an applicable
check retains its full configured scope or receives changed-file arguments.
Changed inputs are the Git change set; each command determines the actual
analyzer scope. Tasks participate in the same plan.

No analyzers run, no baseline is applied, and no report is written. A successful
preview means planning succeeded, not that tools are installed or checks pass.
Use `quality doctor` and `quality check` for verification. `--require-checks`
retains its normal policy: no configured selected checks is an error, but a
changed-file run can legitimately skip every configured check.

`--explain` implies `--dry-run`. A preview cannot write `--sarif`. It prints text
with `--format pretty`, the default. For a script or a workflow, print the plan as
JSON, or write it to `GITHUB_OUTPUT`:

```bash
quality check --dry-run --format pretty    # the text plan, named explicitly
quality check --dry-run --format json      # selected and skipped IDs, and each command
quality check --changed "$BASE" --dry-run --github-output
```

`--github-output` writes `any`, `checks` (a JSON array of the selected IDs), and one
`true` or `false` per check, so a later step can, for example, install a browser only
when the `web` task runs: `if: steps.plan.outputs.web == 'true'`. A check ID that
names a summary output, `any` or `checks`, fails `--github-output`; rename the task. The JSON plan lists
`selected` and `skipped` check IDs and, for each selected check, its command, arguments,
working directory, `depends_on`, and whether it is required.

```bash
quality check --format github --sarif quality.sarif
quality check --format agent
quality check --changed origin/main
quality check --fail-level error
quality check --strict
quality check --fail-fast
quality check --jobs 4 --timeout-seconds 120
quality check --jobs 2 --job-budget 6
quality check --max-output-bytes 1048576
quality check --strict --require-checks
quality check --only eslint --only astro-check
quality check --exclude cargo-clippy
```

`--sarif PATH` writes a SARIF 2.1.0 log alongside the console output.
`format` and `fix` accept it too. Use `--job-budget` to cap the worker budget
that analyzers share with nested Cargo, Turbo and Vitest runs. See
[worker counts](/configuration/#control-diagnostics-and-worker-counts).

`--report-level` controls which diagnostics are displayed and written to SARIF. `--fail-level` independently controls which severities fail the command.
Both default to `warning`. A diagnostic at or above `--fail-level` fails the
command even when its analyzer exits successfully. `--strict` conflicts with both flags. It shows and fails on
every diagnostic, including information, and on a missing analyzer or truncated
result.

JSON output includes `schema_version: 2`, `ok`, and an aggregate `summary` with tool
states, severity counts, affected files, and counts by rule. The published
[`quality` report schema](/quality-report.schema.json) defines the complete
machine-readable contract.

`--format agent` emits bounded Markdown intended for coding-agent context. It
groups findings by file, distinguishes environment and toolchain failures,
includes focused rerun commands, and retains only short unstructured output
when an adapter did not produce diagnostics. Use JSON rather than the agent
format when completeness or a versioned machine contract is required.

`--format editor` prints one line per finding in the shape compilers print,
`path:line:column: severity: message [rule]`, which editor problem matchers,
Vim's quickfix list, and Emacs's compilation mode read. A required tool that is
missing, or a failure without a file, prints as `quality: error: ...` so it
stays visible; `quality doctor --format editor` prints only those records, one
for each missing required tool. A finding whose path or rule contains a line
break prints as an escaped `quality:` record, so every record stays on one line.
For Pawl 1 findings, configure the [Pawl task](/adapters/#pawl-integration) with the `pawl-json` parser.

### Output for people and coding agents

Without `--format`, a person at a terminal gets the pretty report with colors,
a live list of the tools while they run, and each diagnostic with the line of
code it points at. In a pipe or a log the report keeps its plain text. When a
coding agent runs Quality, `check`, `format`, `fix`, and `doctor` default to
`--format agent`, and `--help` has no colors. `check`, `format`, and `fix` keep
a machine-readable `output` from `quality.yml`, such as `json` or `sarif`;
`doctor` does not read that setting. Quality recognizes Claude Code, Cursor, Codex, Gemini CLI, Amp, Qwen
Code, Augment, Cline, OpenCode, and Antigravity by the variables they set, and
the shared `AGENT` and `AI_AGENT`.

| Variable          | Effect                                            |
| ----------------- | ------------------------------------------------- |
| `QUALITY_AGENT=0` | A person is running Quality, whatever else is set |
| `QUALITY_AGENT=1` | A coding agent is running Quality                 |
| `NO_COLOR`        | No colors; the layout for people stays            |
| `FORCE_COLOR=1`   | Colors and the layout for people, even in a pipe  |

Use repeatable `--only ID` or `--exclude ID` flags to select built-in adapters,
or repository tasks. Comma-separated IDs are also accepted. The
selection is recorded in JSON and SARIF output so automated reports retain the
exact execution scope.

`--jobs` bounds concurrent analyzer processes and defaults to the machine's
available parallelism. `--timeout-seconds` overrides configured adapter
timeouts. Analyzer output is drained safely while only the first
`--max-output-bytes` bytes are retained, or a task's larger `max_output_bytes`;
JSON reports mark truncated output.
Use `--require-checks` in CI to reject an empty policy. Changed-file mode may
still complete successfully with zero executed tools when configured checks
exist but none apply to the changed files.

Tasks that declare `inputs` reuse their last clean pass while those inputs are
unchanged. `--no-cache` disables reuse and storage for this run. It leaves
`--changed` selection in effect. Human output marks reused tasks as `cached`,
lists tasks skipped because a dependency
did not pass, and ends with the run's wall time next to the summed task time.
JSON reports carry `duration_ms` per result and for the run, `cached`, and
`skipped`. Inside GitHub Actions, readable and `github` output both append a
per-adapter timing table, slowest first, to the job summary. See
[configuration](/configuration) for `depends_on`, `inputs`, and the cache.

## `quality cache`

```sh
quality cache dir
quality cache prune [--max-age-days 30] [--max-entries 5000] [--dry-run]
quality cache clear
```

`dir` prints the resolved cache directory (`QUALITY_CACHE_DIR`, then
`cache.directory`, then `.quality/cache`). `prune` removes task results that
were neither written nor reused within the age limit, then the least recently
used results beyond the entry limit; reusing a result refreshes it. `clear`
removes recognized task-cache records and ESLint cache files in a directory
created with Quality's ownership marker. Cleanup never recursively deletes a
configured directory: unrelated files, damaged records, interrupted temporary
files and legacy unmarked ESLint caches remain untouched. Symlinked cache
subdirectories are refused. Review retained files manually before removing them.

## `quality tasks import`

```sh
quality tasks import [SCRIPT] [--dry-run] [--independent ID,...] [--independent-known] [--force] [--gate auto|fast|full] [--format pretty|json]
```

Splits a serial package script into one task per step, preserving its order with
`depends_on`. Without `SCRIPT`, the script `quality init` would import is used.
`--dry-run` prints the plan without writing; `--force` replaces tasks that
already use the same IDs. `--format json` prints the plan and its result as JSON. See [configuration](/configuration) for the rules.
When the plan contains direct commands, keep the original gate if they rely on
its package-script environment, such as `npm_lifecycle_event`.

## `quality tasks presets`

```sh
quality tasks presets                 # List tasks and hook steps that match a preset
quality tasks presets --format json
quality tasks presets --write         # Name the preset in quality.yml, keeping overrides
```

Finds tasks and hook steps that run exactly what a `uses` preset runs. Without
`--write`, nothing changes. See
[task and hook presets](https://github.com/santi020k/quality/blob/main/docs/ecosystem-presets.md).

## `quality format`

Apply configured formatters:

```bash
quality format
```

Verify formatting without changing files:

```bash
quality format --check
quality format --only prettier
quality format --check --sarif quality.sarif
```

Enable one formatter per file type. Prettier and the Biome formatter both write
JavaScript and TypeScript, so enabling both makes `quality format` race; see
[Choosing a JavaScript linter and formatter](/adapters/#choosing-a-javascript-linter-and-formatter).

## `quality fix`

Apply safe fixes exposed by configured analyzers:

```bash
quality fix --changed
quality fix --exclude swiftformat
```

## `quality baseline create`

Record current, fully parsed findings so adoption can focus on new regressions:

```bash
quality baseline create
quality baseline create --force
quality baseline create --max-output-bytes 4194304 --timeout-seconds 120
```

A task whose `depends_on` prerequisite fails with findings the baseline records
still runs, so its own findings are recorded too, and later checks treat that
prerequisite as passed. Creation is refused when a task could not run or did not
report complete file findings. Use `--output PATH` to write somewhere other than
the configured baseline.

After an analyzer renames rules, verify the renames against fresh findings:

```bash
quality baseline migrate --tool unused-code          # Dry run
quality baseline migrate --tool unused-code --write  # Replace the baseline
```

See [baselines](/changed-files-and-baselines/) for details.

## `quality completions`

Generate completions for Bash, Zsh, Fish, PowerShell, or Elvish:

```bash
quality completions zsh
```

## `quality instructions`

Preview the recommended instructions or update the managed Quality section
in the project’s `AGENTS.md`.

```bash
quality instructions --format agents  # Print Markdown without writing
quality instructions --write          # Create the file or update the section
```

Keep custom guidance outside the managed section. See
[Add repository instructions](/ai-agents/#add-repository-instructions)
for existing files and marker errors.

## `quality hooks`

Install the Git hook launchers declared in `quality.yml`, verify their status,
or remove only launchers managed by quality:

```bash
quality hooks install
quality hooks status
quality hooks status --format json
quality hooks uninstall
```

By default, Quality adds `pre-commit` running
`quality check --quick` and `pre-push` running `quality check --full` for
events that `hooks` does not configure. See [default
hooks](/configuration/#default-hooks).

By default, a pinned launcher looks for an exact match in the project’s
untracked `node_modules/.bin/quality`, the per-user version cache and then
`PATH` entries outside the checkout. If no exact match exists, it prefers
a newer release. See [pinning the CLI](/local-ci/#pin-the-project-cli).
`quality hooks status` warns about launchers written by an older release. Run
`quality hooks install` once with the current release to update them; it reports each one as
`Updated` and removes a leftover managed `pre-pull` launcher, which Git never runs.
Launchers that rely on `GIT_EXEC_PATH` need the same reinstall before
[Quality 6](#prepare-for-quality-6).
See [Upgrading Git hooks](https://github.com/santi020k/quality/blob/main/docs/hook-upgrade.md).

Git calls `quality hooks run <event>` through the managed launchers. Hook steps
run in order, stop at the first failure, report per-step and total wall time,
and can receive Git's hook arguments with `pass_hook_args: true`. The timed
report includes a focused rerun command when a step fails.

Git shares one hooks directory between all worktrees of a repository. When the
checkout that Git runs a launcher in has no `quality.yml`, or its `quality.yml`
does not configure that event, as on an older branch, the hook prints a note and
passes. A launcher marks the event it runs with `QUALITY_HOOK`; one that Quality
4.1 or another hook manager installed counts when Git runs it. Run directly, such
as from CI, `quality hooks run` fails for an event that `quality.yml` does not
configure and lists the configured ones, so a misspelled event cannot pass.

Each step finds its repository from its own directory, as it would in CI. Git
tells a hook where its repository is with variables such as `GIT_DIR`, which it
sets in a linked worktree. Steps don't inherit them, so a step that runs Git in
another directory, such as a test that creates a repository, can't change the
repository of the hook. One exception: for `git commit -a` or
`git commit <paths>`, Git gives `pre-commit` a temporary index with what the
commit will contain, and steps keep `GIT_INDEX_FILE` as Git gave it. A step
that runs Git in another repository during such a commit should unset
`GIT_INDEX_FILE` itself.
A work tree whose repository is elsewhere, such as a bare repository with a
separate work tree, needs each step's command, such as a script, to set
`GIT_DIR` and `GIT_WORK_TREE` itself.

## `quality commit check`

Check commit messages against the Conventional Commits rules, without Node.js:

```bash
quality commit check .git/COMMIT_EDITMSG          # The file that Git passes to commit-msg
quality commit check --message "feat: add search" # Text, such as a pull request title
quality commit check --since origin/main          # Every commit on the branch, for CI
printf 'feat: add search' | quality commit check - # Standard input
```

For a message file, the comment lines that Git drops and the `git commit --verbose`
diff are ignored. Comment lines that Git keeps are checked, such as with
`commit.cleanup=whitespace` or `git commit -m`. Other input is checked exactly as given. Merge, revert, `fixup!`, and
`squash!` messages that Git writes are accepted. In CI, `--since` needs the
branch's history, so use a full checkout.

To run it as a hook, add this step and run `quality hooks install`:

```yaml
hooks:
  commit-msg:
    steps:
      - name: Validate commit message
        command: quality
        args: [commit, check]
        pass_hook_args: true
```

Results match Commitlint 21.3. The command exits `1` when a message breaks a rule
and `2` when the configuration or input cannot be read. `--format json` prints a
[versioned report](/quality-commit.schema.json). See
[commit message rules](/configuration/#commit-messages) to change them, and
[when to use Commitprompt](/overview/#commit-messages) for guided commits.

## `quality pull`

Run the configured `pre-pull` checks and then pull from Git. Pass Git options and a remote after `--`.

```bash
quality pull -- --ff-only origin main
```

Configure the gate under `hooks.pre-pull`. To run just its checks, use `quality ci local --hook pre-pull`. [Pre-pull configuration](/local-ci/#check-before-pulling)

A failed gate exits with `1` before Git runs. When the gate passes and `git pull` fails, Git prints its own error and the command exits with `2`. The message names Git's exit status, or the signal that stopped it. A missing gate or invalid configuration also exits with `2`. See [exit codes](/compatibility/#exit-codes) to keep Git's own status in a script.

## `quality ci plan` and `quality ci local`

Inspect pull-request workflow coverage, then run the configured `pre-push`
gate locally:

```bash
quality ci plan
quality ci plan --strict
quality ci local
quality ci local --step 2
quality ci local --hook pre-commit
quality ci local --json reports/local-ci.json
quality ci history --hook pre-push
quality ci show latest --hook pre-push
quality ci compare --hook pre-push
```

`ci plan` reports exact command coverage from the selected hook. `--strict`
exits with code 1 when a plain, locally reproducible workflow command is not
covered. GitHub-hosted actions and steps containing GitHub expressions or
conditions are identified as GitHub-only instead of being treated as locally
verified. A wrapper step can explicitly list equivalent workflow commands under
`covers`; the planner never infers that relationship from script names.

`ci local` runs each hook step sequentially, captures at most 1 MiB of combined
output per step by default, stops after the first failure, and reports wall
time, exit status, normalized diagnostics, a concise tail of failure output,
and a focused rerun command. Override the capture limit with
`--max-output-bytes`.

The 20 most recent metadata-only runs per hook are kept in the Git directory at
`quality/local-ci/` unless `--no-history` is passed; linked worktrees keep their
own history. `ci history`, `ci show`, and `ci compare` inspect
status and timing changes. Automatic history omits command output and diagnostics. An explicit
`--json PATH` report retains bounded output and follows the published
[`quality local CI report schema`](/quality-local-ci.schema.json); do not commit
reports from commands that may print sensitive information. JSON plans follow
the [`local CI plan schema`](/quality-ci-plan.schema.json).

## `quality ci incremental`

Plan which pull request jobs need to run, enforce the required gate, and test
the rules offline. These commands need Node.js 20 or later.

```bash
quality ci incremental plan                          # Select jobs; writes GitHub outputs
quality ci incremental plan --full                   # Require fresh results for every job
quality ci incremental gate                          # Validate INCREMENTAL_CI_NEEDS
quality ci incremental test                          # Built-in examples
quality ci incremental test --fixtures ci/scenarios.json
```

`plan` reads `.github/incremental-ci.json` and needs read access to Actions and
contents. Successful results stay reusable for `maxAgeHours`, from 1 to 168 and
four by default. With Quality 6, prefer `baseFromPlanStep` to
`baseFromRunName`, which stays supported. See [incremental CI](/github-actions/#test-before-pushing) and
the [configuration reference](https://github.com/santi020k/quality/blob/main/docs/incremental-ci.md).

## `quality ci readiness`, `ci parity`, `ci diagnose` and `release doctor`

```bash
quality ci readiness --workflow .github/workflows/ci.yml  # Preview a policy
quality ci readiness --write                              # Save quality-readiness.json
quality ci parity                                         # Compare local tools with policy pins
quality ci parity --evidence jobs.json                    # Against observed CI versions
quality release doctor --pr 154                           # Check release readiness
quality ci diagnose --pr 154                              # Failing jobs and rerun commands
quality ci diagnose --evidence jobs.json --format json
```

`readiness` generates a policy from workflow definitions. Review its notes for
conditional jobs and runtime names. If discovery omits a workflow, select
workflows explicitly with repeated `--workflow` flags before writing.
Add `--force` with `--write` to replace a policy. `--pr` reads the pull request through the authenticated GitHub CLI.
`--policy PATH` selects another policy file. A job with `"required": false` is
diagnosed with its rerun command but only warns when it fails. Required jobs that
it blocks still fail the report. Generation never marks a job optional.
These reports never run checks or
change a pull request. Exit code 1 means blocking findings, 2 an input or
collection error. See
[release readiness](https://github.com/santi020k/quality/blob/main/docs/release-readiness.md).

## `quality release validate` and `quality ci flaky`

```bash
(
  out=$(mktemp -d) || exit 1
  result=0
  quality release validate --full --repeat 2 --environment linux-x64-node22 \
    --history "$out/history.json" || result=$?
  quality ci flaky --history "$out/history.json" --format json || result=1
  exit "$result"
)
```

Use a fresh history path outside the checkout for each run. To select only
affected checks, replace `--full` with `--base "$LAST_VALIDATED"`, where
`LAST_VALIDATED` names the last successful ancestor on this branch.

`release validate` runs the checks from `quality-validation.json` on a clean
commit, repeats each selected check up to 10 times, and records every test
attempt. A failure always fails the run, and command timeouts are recorded.
`ci flaky` finds tests with both passing and failing attempts on the same
revision and environment, and reports infrastructure causes separately.
See
[continuous validation](https://github.com/santi020k/quality/blob/main/docs/continuous-validation.md).

## `quality impact run`

```sh
quality impact run --base origin/main --plan plan.json --results results.json
quality impact run --full --cache --jobs 4
```

Computes the same plan as `quality impact plan` and runs its selected nodes in
dependency order through the worker pool. Dependents of a failed node are
skipped and the run fails. `--plan` and `--results` write the inputs of
`quality impact verify`. In 5.x, pass `--cache` to reuse clean passes for nodes
whose inputs, global inputs and impact configuration are unchanged. Quality 6
enables reuse by default unless you request `--results`.
Use `--no-cache` to disable reads and writes for a run. Nodes with `always`
and nodes without inputs run every time.

`--results` requires a clean committed checkout at the planned HEAD both before
execution and before writing artifacts. Tracked edits, unexpected untracked
files, hidden index flags, submodule changes, or a command that changes HEAD
prevent commit-bound results from being written. Only the designated plan and
results artifacts and ignored build outputs are allowed. Omit `--results` for
local checks of uncommitted work; those checks do not produce commit-bound
validation evidence. With `--results`, Quality saves cached passes only after
the final check succeeds and it writes all requested artifacts.
`--plan` and `--results` must name distinct files. Quality checks each
destination in its own Git worktree and refuses to replace tracked files or
symlinks, even when `--root` points to a subdirectory.

## `quality impact plan` and `quality impact verify`

Quality plans committed-source validation graphs without executing commands:

```bash
quality impact plan --base origin/main --head HEAD --format json > plan.json
quality impact plan --base LAST_DELIVERED_SHA --comparison direct --format json
quality impact plan --full --format json
quality impact plan --base origin/main --github-output
quality impact verify --plan plan.json --results results.json --format json
```

Declare nodes and their inputs, dependencies, and commands in
`quality-impact.json`. It may start with `"$schema":
"https://quality.santi020k.com/quality-impact.schema.json"` for editors. Match
exact paths or directory prefixes ending in `/`. `--github-output` also writes
`any`, `nodes` (a JSON array of the selected nodes), and one `true` or `false`
per node to `GITHUB_OUTPUT`, so a job can run only when its node is selected.
A node named `any` or `nodes` would overwrite a summary output, so
`--github-output` fails until it is renamed.
Unknown inputs and unavailable comparisons select the full configured graph;
invalid configuration fails. Independent execution batches are included in the
plan for a trusted workflow to schedule. Turbo and native tools retain their
existing execution and cache responsibilities.

Verification binds results to the source revision, committed configuration, and
complete selected graph. Missing, duplicate, failed, cancelled, or skipped
selected results cannot pass. Plan identities do not authenticate arbitrary
result files. Keep full release gates while qualifying affected selection.

See the [impact pipeline guide](https://github.com/santi020k/quality/blob/main/docs/impact-pipelines.md)
for the configuration and result contracts, cache boundaries, and migration.

## `quality release`

Version, tag, and publish packages from change files. The
[releases guide](/releases/) walks through the whole flow, and the
[`release` section](/configuration/#releases) configures it.

```bash
quality release init                      # Add the section, converting Changesets
quality release workflow                  # Create the GitHub workflow
quality release add                       # Describe a change, with questions in a terminal
quality release add minor -m "Add CSV."   # Describe a change in one line
quality release status --since main       # Preview versions and require change files
quality release version --prerelease rc   # Apply the changes; omit the flag for a stable version
quality release check --tag "$TAG"        # Verify versions, notes, changes, and the tag
quality release sync --check              # Compare the files that repeat a version
quality release notes --output notes.md   # Extract the current version's notes
quality release pr                        # Open or update the release pull request
quality release publish --dry-run         # Read the remote state, then omit the flag to publish
quality release promote                   # Move the major tag and the latest release
```

With several packages, `add`, `check`, `publish`, and `promote` accept a
repeatable `--package`, and `notes` requires one. `init`, `version`, `check`,
`status`, `sync`, `notes`, and `publish` support `--format json`, and `status` also
supports `--format markdown` for a pull request summary.

`status --since`, `check`, and `sync --check` exit `1` when they find a problem.
Invalid configuration, unreadable files, and failed requests exit `2`.
`quality check` never runs any of these commands.

## `quality deploy`

Deploy only the targets that changed since each one was last deployed. The
[deployments guide](/deployments/) explains the setup and the GitHub workflow, and the
[`deploy` section](/configuration/#deployments) configures the targets.

```bash
quality deploy plan                      # Show which targets need a deployment, and why
quality deploy plan --base main~5        # Compare with a commit instead of the history
quality deploy plan --base A --head B    # Plan for commit B instead of HEAD
quality deploy plan --github-output      # Also write the selection for later workflow steps
quality deploy build                     # Build those targets in one Turbo run
quality deploy run                       # Build, deploy, and record them
quality deploy run --skip-build          # Deploy what `build` already built
quality deploy run --target web --force  # Deploy one target without comparing it
quality deploy record --target web       # Record a deployment made by other means
quality deploy record --target web --revision <sha>  # Record an earlier commit
```

Every command accepts a repeatable `--target` and an `--environment`, which defaults to
`production`. `plan`, `build`, `run`, and `record` support `--format json`. `run` deploys independent targets at the
same time, and `--jobs` limits how many. `--no-record` leaves the history unchanged, so
the next run deploys the same targets again.

`run --require-revision-check` refuses to deploy a selected target without a
production revision check.

`build` and `run` exit `1` when a build or a target fails. Invalid configuration and
failed GitHub requests exit `2`. `quality check` never runs any of these commands.

Supporting commands:

```bash
quality migrate                          # Preview revision marker conversions
quality migrate --write                  # Convert recognized steps to revision_file
quality deploy artifact create dist      # Bind a built site to this revision and run
quality deploy artifact verify dist      # Verify it before deploying in another job
quality deploy history today.jsonl       # Summarize phase timings and repeated work
quality deploy cache-key --dependency wrangler --importer .  # Key a deploy tool cache
```

See [migrate revision checks](/deployments/#migrate-revision-checks-to-quality-5)
and the [deployments guide](/deployments/) for each one. In Quality 6,
`quality migrate` converts the same marker steps. `quality deploy migrate` is
removed in [Quality 6](#prepare-for-quality-6).

## `quality ci github`

Quality 3 requires the `github` subcommand. If a script uses `quality ci --install`
or `quality ci --shared-ref`, insert `github` before the first option. The
[Quality 3 upgrade guide](/upgrading-to-quality-3/) lists the other changes.

Generate a GitHub Actions workflow with an explicit installation command:

```bash
quality ci github --install \
  'cargo install --git https://github.com/santi020k/quality --tag v6.0.1 --locked'
```

The generator selects Linux or macOS from the detected platforms and adds
package-manager setup, frozen dependency installation, and detected native
toolchain setup before running `quality doctor`.

For a pnpm repository, generate a thin caller for the versioned reusable workflow:

```bash
quality ci github \
  --shared-ref '<reviewed-release-commit-sha>' \
  --command 'pnpm run verify'
```

The generated caller retains repository-owned triggers and permissions while the
shared workflow owns checkout, the repository-declared pnpm version, Node.js,
frozen dependency installation and command execution. Pin a reviewed full commit
SHA so updates remain explicit.

## `quality repositories`

Audit every immediate Git repository under a parent folder without changing it:

```bash
quality --root ~/Projects repositories audit
quality --root ~/Projects repositories audit --format json
quality --root ~/Projects repositories audit --fail-on invalid
quality --root ~/Projects repositories audit --fail-on missing-configuration,missing-toolchain
```

Audits are report-only and exit successfully by default, even when they find a
problem. Use the repeatable, comma-separated `--fail-on` option to make an audit
exit unsuccessfully when it finds `invalid`, `missing-configuration`, or
`missing-toolchain`. The selected exit policy does not change pretty or JSON
report contents.

To plan a rollout of shared Quality Actions and reusable workflows, supply a reviewed
40-character commit SHA. For example, from a local checkout of Quality:

```bash
quality --root ~/Projects repositories audit --action-target "$(git rev-parse HEAD)"
```

For each repository, the audit lists direct `uses` references to `santi020k/quality`,
their workflow paths, and whether each reference needs updating. Tags and branches
always need updating to adopt an exact SHA. JSON output includes `action_target`
and each repository’s `action_pins`. A repository whose workflows cannot be read
reports `action_pins_error` instead, and the audit continues with the others. The
comparison uses local workflow files and has no effect on the adoption exit policy.

Create `quality.yml` only in repositories that do not already have one. Existing
configuration is never replaced:

```bash
quality --root ~/Projects repositories apply --dry-run
quality --root ~/Projects repositories apply --format json
```

The adoption report includes readiness state, detected adapters, generated
tasks, the exact IDs of missing toolchains, invalid configurations, and created
files for every repository. Pretty output prints missing IDs below the affected
repository, while JSON exposes them through `missing_toolchains`.

Find identical package scripts, script files and workflows across the
repositories, with suggested shared replacements:

```bash
quality --root ~/Projects repositories duplicates --format json
```

## `quality stack`

Compare a repository with the recommended santi020k tools and versions:

```bash
quality stack check                # Versions and setup; exits 1 when something needs attention
quality stack check --format json
quality stack list                 # The recommended tools and versions
quality stack update --dry-run     # Preview raising outdated versions
quality stack update               # Write them; exits 1 when something is left to do by hand
quality stack update pawl lumen    # Only these tools
quality stack update --format json # The changes and what is left, for scripts
```

`check` and `list` are offline and change no files. `update` edits manifests, pnpm catalogs,
`.quality-version`, exact Quality pins in `quality-readiness.json`, and workflows.
It asks GitHub only for the commit of a release tag. See [the santi020k stack](/stack/) for the
tools, what the check reads, and what each status means.

All commands accept `--root PATH` when the target repository is not the current directory.

See [compatibility and support](/compatibility/) for stable-contract rules,
published JSON schemas, platform coverage, and the documented exit codes.
