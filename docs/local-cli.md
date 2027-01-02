# Pinned versions on a local machine

A project pins Quality by writing one exact version to `.quality-version`. Before, a `quality`
binary of any other version either ran with a warning or refused the command, and a developer
who works on projects with different pins had to reinstall Quality between them. Quality 5 looks
for the exact pinned release first and hands the command to it. It never downloads anything, and
it runs only binaries it can trust.

## What happens when a command starts

Every project command, and every hook that a managed launcher starts, reads `.quality-version`
first. `quality stack`, `quality migrate` and `quality deploy audit` can inspect outdated pins
without switching binaries.

1. Without `.quality-version`, nothing changes: the running binary handles the command.
2. A pin that is empty or not `MAJOR.MINOR.PATCH` (with optional prerelease or build metadata)
   stops the command, as before. No other binary is looked for.
3. When the pin equals the running version, the running binary handles the command.
4. Otherwise Quality looks for a binary of exactly the pinned version, in this order:
   1. the binary named by `QUALITY_PIN_BINARY`, when it is set;
   2. the project's npm install of `@santi020k/quality`;
   3. the per-user cache, `$QUALITY_HOME/versions/<version>/quality`.
5. When it finds one, Quality replaces its own process with that binary and passes the same
   arguments, so the exit code, output and signals are the pinned release's own. On Windows,
   which cannot replace a process, Quality waits for the binary and exits with its status.
6. When it finds none, the earlier rules apply: a newer release of the same major version runs
   with a warning, a hook accepts any newer release with a warning, and everything else is
   refused. The message lists each candidate that was found and refused, and the command that
   installs the pinned release into the cache.

A newer binary that would have run with a warning now hands the command to the exact pin when
one is available. The pin is the project's choice, so an exact match wins.

### Commands and flags this binary does not know

The pinned release may know a command or flag that the running binary cannot parse. Such an
invocation follows the same rules as a parsed command of the same name. The binary reads the
command from the arguments it cannot parse, together with `--root` in either spelling, and
ignores everything after `--`. A word right after an unknown flag may be that flag's value, so
it is skipped when it names no subcommand at that point. This applies before the command and
between a command and its subcommand, as in `quality deploy --new-flag value migrate`.

- A trusted binary of the pinned version replaces the process, with the same arguments.
- Otherwise the parse error stays, with status 2, and the pin's diagnostic follows it on
  stderr. The diagnostic is the refusal with each refused candidate and how to install or cache
  the pinned release, an invalid `.quality-version`, or an invalid resolution setting. An older
  pin that a newer binary accepts adds its warning instead.
- Without a pin, or with a pin that matches the running version, the parse error appears alone.
  `QUALITY_PIN_RESOLUTION=off` only stops the handover. The pin is still judged.
- Arguments with no word that could name a command, such as a lone unknown flag, `--root`
  without a value, or `-- --`, keep the parse error alone. A word that names no known command
  counts as a command, so the pinned release may take it.

`quality stack`, `quality migrate`, `quality deploy audit`, `quality deploy migrate`,
`quality completions`, `quality help` and `quality instructions` without `--write` never consult
the pin, parsed or not. Their parse errors are never handed over, so a mistyped
`quality deploy migrate --write` cannot reach a Quality 5 release that still writes deploy
markers. Only the bare `--write` flag counts, because Quality accepts no value for it, so
`quality instructions --write=true` also keeps its parse error alone. `quality --help` and
`quality --version` always describe the running binary.

## Trust model

A binary that runs because someone cloned a repository and committed is a supply-chain risk.
Quality therefore checks every candidate before running it, and a candidate that fails a check
never runs. Checks fail closed: when Quality cannot confirm something, the candidate is refused.

Every candidate must:

- be a regular file that is executable, after following symbolic links;
- not be the running binary;
- answer `--version` within 10 seconds with exactly `quality <pin>`. The answer is read before
  the binary handles any command, so a mislabelled folder or manifest cannot run another version.

The project's npm install must also satisfy these:

- `node_modules/@santi020k/quality/package.json` is named `@santi020k/quality` and has the
  pinned version.
- The platform package, such as `@santi020k/quality-darwin-arm64`, is found beside it (npm),
  in pnpm's virtual store, or nested below it, and its manifest has the same version.
- Both package folders are inside a `node_modules` folder and Git tracks no file in them. A
  package manager writes `node_modules`; a checkout that commits a binary there does not get to
  run it. Outside a Git repository, Git cannot confirm this, so the npm install is not used.
- Quality runs the platform binary directly. It does not run the `node_modules/.bin` shim, does
  not need Node.js, and runs no package scripts.

The per-user cache must also satisfy these:

- The binary, after following symbolic links, is outside the project, so `QUALITY_HOME` cannot
  point into a checkout.
- On Unix, the binary and its folder belong to the current user or root, and neither is writable
  by every user.

`QUALITY_PIN_BINARY` is your explicit choice, so its location is not restricted. It must still
pass the checks every candidate passes. When it fails one, the command stops with the reason;
Quality does not fall back to the npm install or the cache.

A handed-over process carries `QUALITY_PIN_DELEGATED`, set to the pin and the project root. A
process that receives the mark for the same pin and project never hands over again, so a wrapper
script that claims the pin but runs another version is refused instead of looping. A nested
`quality` for another project still resolves its own pin.

## Configuration

All configuration is in environment variables, so a checkout cannot change it.

- `QUALITY_PIN_RESOLUTION`: `auto` (the default), `cache` to skip the npm install, or `off` to
  never hand over. Any other value stops the command.
- `QUALITY_PIN_BINARY`: the absolute path of the binary to run when the running version is not
  the pin. It cannot be combined with `off`.
- `QUALITY_HOME`: the absolute path of the per-user folder. It defaults to
  `$XDG_DATA_HOME/quality`, then `~/.local/share/quality`, and to `%LOCALAPPDATA%\quality` on
  Windows.

A relative `QUALITY_HOME` or `QUALITY_PIN_BINARY` stops the command rather than being resolved
against the current folder.

## Keeping a pinned release

### In the project, with npm or pnpm

For a project still pinned to 4.7.0, install that exact release with optional dependencies
enabled so the platform package is installed.

```sh
pnpm add -D --save-exact @santi020k/quality@4.7.0
```

Keep `.quality-version` and the dependency on the same version; Quality ignores an npm install
of another version and says so.

### In the per-user cache

Install the checksum-verified release into its version folder. The refusal message prints this
command with the right folder:

```sh
curl --proto '=https' --tlsv1.2 -fsSL https://raw.githubusercontent.com/santi020k/quality/v4.7.0/install.sh \
  | QUALITY_INSTALL_DIR="$HOME/.local/share/quality/versions/4.7.0" sh -s -- santi020k/quality v4.7.0
```

On Windows, verify the release archive against its SHA-256 file and extract `quality.exe` into
`%LOCALAPPDATA%\quality\versions\4.7.0\`.

Keep your usual global install on `PATH` as well. Quality 5 can hand pinned projects to the
cache, and projects without a pin use it directly.

## Hooks

After updating the pin and migrating the configuration, run `quality hooks install`
once per clone with the Quality 5 binary. A launcher from Quality 4 can start an
older global binary that cannot resolve the new pin. Check `quality hooks status`
with Quality 5 to find those launchers.

The [upgraded launcher](hook-upgrade.md) looks for the pinned version in the project
install, per-user cache and on `PATH`. An explicit `QUALITY_PIN_BINARY` takes precedence
for pinned projects. Nested Quality commands use the selected release too.

## Migration

- **Projects without `.quality-version`** need no change, and nothing is looked up.
- **Projects with a pin** keep working. Developers who already run the pinned version see no
  difference. Others get the exact pinned release once it is in the project's npm install or the
  cache; until then the previous warning or refusal applies.
- **A team that switches between projects** can install each pinned release into the cache once
  and keep one global Quality on `PATH`, instead of reinstalling Quality for each project.
- **CI** installs the exact pinned release already, so the running version matches and nothing
  is looked up. Set `QUALITY_PIN_RESOLUTION=off` to disable automatic handover.
- **Vendored `node_modules`.** A repository that commits `node_modules` no longer has its Quality
  binary picked up automatically. Point `QUALITY_PIN_BINARY` at it after reviewing it, or install
  the release into the cache.
- **Pinned releases before Quality 5** do not resolve pins themselves, but they can be handed a
  command: they answer `--version` in the expected form.
- **Scripts that read a parse error** still get status 2 and the same first lines. When a project
  command is not handed to the pinned release, the pin's diagnostic now follows on stderr.
  Stdout stays empty.

## Troubleshooting

- **The command is refused although the release is installed.** The refusal lists each candidate
  it found and why it was refused, such as a version mismatch, a committed package, a folder that
  is writable by every user, or a binary inside the project.
- **The wrong binary seems to run.** Set `QUALITY_PIN_RESOLUTION=off` to see what the running
  binary reports on its own, and run the candidate with `--version`.
- **An npm install outside Git.** Quality cannot confirm that the package was not committed, so
  it uses the cache instead. Initialize the repository or use the cache.

## Checks that read the Git index

Staging a file can change what a check reads while leaving the working tree
unchanged. Quality runs the `pawl-changed` hook every time. Tasks and impact
nodes with an explicit `--changed`, `--changed=<base>`, `--since <ref>`,
`--since=<ref>` or `--staged` argument also run every time they are selected,
even with declared `inputs`. Moving the reference, such as `origin/main`, can
change the result without changing any input.

If a package script or shell wrapper chooses files from Git internally, set
`cache: false` on its task. For an impact node, use `always: true`,
which also selects that node in every plan. Use
`quality check --dry-run --explain` to see which tasks can reuse a pass.

A reused Pawl hook step must declare `.pawl/baseline.json` in its `inputs`
when the repository tracks it, because Pawl applies that baseline on every run.

## Parallel pre-push checks

Run `quality hooks parallel-helper > scripts/parallel-hooks.mjs` in a configured
repository and commit the module. This lets contributors use the same reviewed
helper with an older pinned CLI. Regenerate and review the diff when upgrading.

In a Node hook step, call `await parallelChecks(checks, run)` with a function
that resolves to each command's exit code. Return the group's exit code to
Quality. Two workers at most run by default. Pass a positive third argument
to set the limit. Keep producers in earlier steps and separate jobs that use
the same devices, ports or build outputs. A failure drains the group and
blocks later steps.

To shorten the group's wall time, pass `{estimate}` as the fourth argument, for
example `parallelChecks(checks, run, 2, {estimate: (check) => check.seconds})`.
Checks then start longest estimate first. Ties, and estimates that are missing,
invalid or throw, keep declaration order. Every check still runs, the worker
limit is unchanged and the returned exit code is still the first failure in
declaration order.

### Shared devices and prerequisites

The fourth argument also accepts three per-check functions:

- `name(check)` returns a unique, non-empty string for each check.
- `resources(check)` returns names of exclusive resources, such as
  `"ios-simulator"` or `"android-emulator"`. Two checks that share a name never
  run at the same time. Other checks keep filling the free workers.
- `needs(check)` returns the `name`s that must pass before the check starts.
  It requires `name`.

`resources` and `needs` may return `undefined` for none.

```js
const checks = [
  { name: "build", args: ["build"] },
  { name: "unit", args: ["test"], needs: ["build"] },
  { name: "ios", args: ["test:ios"], resources: ["ios-simulator"], needs: ["build"] },
  { name: "ios-snapshots", args: ["test:snapshots"], resources: ["ios-simulator"] },
  { name: "android", args: ["test:android"], resources: ["android-emulator"] },
];
process.exitCode = await parallelChecks(checks, runCheck, 3, {
  name: (check) => check.name,
  resources: (check) => check.resources,
  needs: (check) => check.needs,
});
```

When a prerequisite fails, every check that depends on it, directly or
indirectly, is skipped with a `Skipping …` line on stderr. Every check that does
not depend on the failure still runs. The group returns the exit code of the
first check in declaration order that ran and failed, as before. Ready checks
start in estimate order, or in declaration order without `estimate`.

With `name`, a group that has failures ends with one stderr line such as
`Failed parallel checks: cargo-test (exit 101), lint (exit 1)`. It lists each
check that ran and failed, in declaration order, so a failure stays visible
after long output from slower siblings. Control and formatting characters in names print as `?`.
Groups without `name` print no summary.

Validation fails closed. The group rejects before any check starts in these
cases: an unknown option, a non-function option, `needs` without `name`, or a
missing, blank or duplicate name. It also rejects non-string or blank entries,
duplicate entries, a selector that throws, an unknown or self prerequisite, and
a prerequisite cycle. Estimates stay advisory and never reject.

For checks that produce no required outputs, wrap the command in
`cachedCheck({directory, args, identity, maxAge}, run)`. Choose a private ignored
directory, unique command arguments and an expiry in milliseconds. Define
`identity` as a function returning
`pushKey({cwd, env: process.env, args, runtime, record, independent, independentFiles})`.
Enable `expose_push_range` and pass the original Git stdin string as `record`
for branch creation. Supply a function returning all relevant tool versions
and settings as `runtime`. Default reuse requires the same revision. Listing
unrelated repository directories in `independent` permits reuse when only
those files change. To omit single files instead, such as unrelated tests or
docs for a source-only check, pass their exact repository-relative paths as
`independentFiles`. Each entry uses only letters, digits and `_ . @ + -`
segments separated by `/`, with no globs, pathspec magic, `.` or `..`, and must
not repeat or lie inside an `independent` directory. Invalid entries throw, so
nothing is reused. If an entry is not a tracked regular file, the key keeps the
exact revision. Every other path stays an input, and omitting the option keeps
the existing key. Include all transitive inputs, including scripts and
fixtures. Keep audits, release decisions and output preparation live.

### Retrying safely with `cachedCheck`

Retry the whole hook, for example by pushing again, rather than calling a
failed command again inside the same group. A retry reuses only checks that
passed on the same identity before their expiry. Failed, skipped and changed
checks run live. Reuse is safe because of these rules:

- Every check gets its own `args`. Shared `args` share one record, so one check's
  pass could be reused for the other.
- Put every input that can change the result in `identity`. That includes the
  device or emulator image and the OS version, through `runtime`.
- Do not cache a check whose dependents read its outputs, such as a build. A
  reused pass produces no outputs, and the dependents would run against stale
  files. Cache the dependents only.
- Keep the `maxAge` short for checks that rely on external state, such as
  simulators. Remove the cache directory to force every check to run live.
- A pass is reused only while it is younger than a numeric `maxAge`. Pass
  `maxAge: null` explicitly to reuse verified evidence without expiry, for
  checks whose result depends only on the keyed inputs. Any other value keeps
  its existing behavior, and an omitted `maxAge` never reuses. A record with a
  zero, future or out-of-range time is never reused, whatever the window, and
  an unavailable identity always runs live.
- A cached pass counts as passed for `needs`. Only cache a prerequisite whose
  dependents need its result and not its files.

When a live check verifies older evidence, such as screenshots that Lumen's
retry reused, pass `passTime: () => capturedAt` in milliseconds. `cachedCheck`
calls it only after a live pass whose identities did not change, and records
that time instead of now, so `maxAge` counts from the oldest input. A throwing
callback or a time that is not a positive whole number, is in the future or has
already expired saves nothing and keeps the live result. With `maxAge: null` the
time must still be valid and in the past. Reuse never calls it.

When reused evidence must still be checked against current references, such
as Lumen comparing reused screenshots, pass
`cachedCheck({directory, args, identity, maxAge, onReuse}, run)`. A miss calls
only `run()`. A verified hit calls only `onReuse()`, with no arguments, instead
of returning 0 directly. The helper removes the record before calling it, and
saves it again only when the callback returns status 0, directly or through a
Promise, and the identities still match. The saved record keeps the original
pass time, so `maxAge` still counts from the last live run, and `passTime` is
never called on a hit. A non-zero status, a throw, a rejected Promise or a
changed identity leaves no record, so the next check runs live. Lineage
evidence moves to the new commit only after the callback succeeds. Without
`onReuse`, a hit returns 0 as before.

Pass `dependencies: [buildIdentity, toolchainIdentity]` to `cachedCheck` to
bind a result to additional input identities. Each function follows the same
contract as `identity`. Include every transitive dependency. Missing identities,
different revisions or changed keys prevent reuse. Scheduling with `needs`
only orders execution and does not infer cache inputs.

### Reusing passes across successive pushes with `lineage`

By default a key for a branch update includes the pushed base, so a pass never
carries over to the next push. For a check that reads the whole tree and never
the push range, pass `lineage: true` to `pushKey` to reuse its pass on the next
verified push to the same branch when only `independent` or
`independentFiles` paths changed.

```js
const identity = (explain) =>
  pushKey({ cwd, env: process.env, args, runtime, record, independent: ["docs"], lineage: true, explain });
const status = await cachedCheck(
  { directory, args, identity, maxAge: 30 * 60000, explain: true, diagnostics: true },
  run,
);
```

The exported `inputs(cwd, head, independent, independentFiles)` computes the
same tracked source identity for other local checks. Supply a verified commit
and reviewed exclusions. It does not check the working tree, runtime, branch
or push range. Keep using `pushKey` for push verification.

A lineage key replaces the push range with the destination branch and keeps
the command `args`, `runtime`, `independent`, `independentFiles` and every other
tracked input. It is produced only for one ref in `record`, either a branch
creation without an exported range, or a fast-forward update whose base and
head match `QUALITY_PUSH_BASE` and `QUALITY_PUSH_HEAD`, which requires
`expose_push_range: true`. The helper confirms again that the base is an
ancestor of `HEAD`. Its identity also carries `lineage: true` and the verified
`base`.

The exported `verifiedPushBranch(cwd, env, record)` returns the destination
branch, such as `refs/heads/topic`, only for that verified fast-forward update
in the pre-push hook, and `undefined` otherwise, including for a branch
creation. Use it to share captures across local branch names. It is not proof
of clean inputs by itself, so keep a `pushKey` or `inputs` identity alongside.

Use `verifiedPush(cwd, env, record)` for the pair `{ head, target }` on a
verified branch creation or fast-forward. It returns `undefined` for an
unverified update. As with `verifiedPushBranch`, verify inputs separately.

Lineage passes are stored by command and input key in the chosen directory.
Use a directory under Git's common directory to share passes across linked
worktrees. An attempt with different inputs or a different destination leaves
the previous pass available for a matching retry. Plain checks still use one
record per command.

A lineage pass records the commit it verified and the push base. Reuse requires
a matching key and an unexpired pass. The new push must have the same base
(a retry, possibly with an unrelated fix) or start from the recorded commit
(the next fast-forward push). Reuse moves
the record to the new commit but keeps the original pass time, so `maxAge` still
counts from the last live run. A mismatched base, an unverified push or any
changed shared input runs the check live. Without independent paths the key
keeps the exact revision, so every new commit runs live.

Keep push-range checks on the default key. If a check selects work dynamically,
include the complete selection and its comparison revision in `runtime`.
When either cannot be verified, return `undefined` to run live.
Put any fixed selection, such as a package filter, in `args`, and
every setting that changes the result, including environment variables, in
`runtime`.

With `explain: true`, `cachedCheck` prints one stdout line per check:
`Running <args>: <reason>` for a live run, such as `no previous pass is
recorded`, `the previous pass expired`, `the previous pass has an invalid
timestamp` or `inputs, command or runtime changed since the last pass`, or `Reusing passed <args>: <reason>`. It passes a reason
sink to `identity`, and `pushKey({explain})` reports why no key was produced,
such as `the working tree has uncommitted or untracked files`. Without
`explain`, only lineage reuse adds its reason to the existing
`Reusing passed <args>` line. Reasons never change a result.

Add `diagnostics: true` to report elapsed time and estimate the time saved on
a hit from the previous successful run. For changed inputs, the helper can
name relevant paths. These estimates describe individual checks. Concurrent
checks overlap, so adding the estimates overstates the wall time saved.

### Local performance and background checks

Use `quality perf dashboard <directory>` with the directory passed to
`cachedCheck`. Relative paths start at the project directory specified by
`--root`, which defaults to the current directory. The dashboard reads
local diagnostic records with Node. It
reports hit counts, failures, median live and reuse times, common reasons for
reruns and the checks that consumed the most time. Totals count concurrent
work separately. The helper retains up to 50 measurements per label. Use
`recordPerformance(directory, { label, outcome, ms })` for other checks,
with a public label and an outcome of `hit`, `miss` or `failed`. Keep credentials
out of command arguments and labels. History cannot authorize reuse.

Export the optional modules from the checkout of Quality that provides them.

```sh
quality hooks validation-helper > scripts/validation-helper.mjs
quality hooks screenshot-helper > scripts/screenshot-helper.mjs
```

In a post-commit hook, call `startValidation({cwd, command, args, prepare, cacheDir})`
from the validation helper. The optional `prepare` array starts with the executable,
for example `["pnpm", "install", "--offline", "--frozen-lockfile"]`.
Choose local checks that can run in a clean clone without credentials.
Set `QUALITY_BACKGROUND_VALIDATION=1` to opt in. A detached worker checks out the
commit in a temporary local clone, runs at low priority and shares only local
Turbo artifacts. It removes its clone on completion. The default timeout is
30 minutes. Only one worker runs per Git common directory. Its log and status
are under `quality/background` there. Run all foreground checks as usual.

Use the same `cacheDir`, CI setting and `turboRuntime()` value in both builds.
Key Turbo tasks on the runtime value through `globalEnv`. If no runtime can
be resolved, refuse reuse. The key includes Node, pnpm, platform and architecture.
At the start of pre-push call `beginPush({cwd})` and call its returned cleanup
function in a finally block. A direct child of the hook runner can instead pass
`owner: process.ppid` and let the marker expire with the runner. A push cancels
speculative work. Background status alone never certifies a pass.

For deterministic pages, call `checkScreenshot({directory, name, baseline,
identity, fresh, capture, compare})` after live page assertions. Supply the
baseline path, a unique name, a function returning the rendering key, the
original fresh assertion, a PNG capture callback and a comparator accepting
a PNG buffer. Include the page, shared assets, fonts, browser, viewport,
theme and runtime. Return no key for uncertain inputs. Only captures identical
to the current baseline after a successful assertion can be reused. A hit
still calls the comparator. Keep interactive and dynamic scenarios live.

### Checking a hook against a time budget

`quality ci history --hook pre-push --budget-seconds 900` compares each local
pre-push run with a 15-minute target. Only complete passing runs count.
Runs that reach or exceed the limit show the slowest step and its share of
elapsed time. Use the ID of a known retry because the history records no reason
for the run. The flag requires `--hook` and pretty output. See the
[local CI guide](../apps/site/src/content/docs/local-ci.md).

### Check GitHub access before expensive checks

For HTTPS pushes using the same GitHub CLI OAuth account as Git, call
`checkGitHubPush({repository: "owner/project", workflows: true})` from the
exported helper before starting the group. Use `false` only when the push
does not change workflows. The helper reads repository permissions with
`gh api` and throws if it cannot confirm push access or the requested OAuth
workflow scope. It never changes credentials or pushes. Branch rules and
server-side checks still apply. Leave this probe out for SSH, GitHub Apps
and fine-grained tokens whose permissions cannot be verified this way.
