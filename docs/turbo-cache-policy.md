# Turborepo cache policy

`scripts/turbo-cache-policy.mjs` checks every Turborepo project against one shared cache policy. It
reads local files only. It makes no network calls, runs no Git commands and never reads secret
values.

```sh
node scripts/turbo-cache-policy.mjs                      # the current folder as one project
node scripts/turbo-cache-policy.mjs --workspace ~/Projects # each Git repository directly inside it
node scripts/turbo-cache-policy.mjs --json               # machine-readable report
```

With `--workspace`, only direct children whose `.git` is a real folder are checked. Worktrees,
submodules, symbolic links and nested folders are not. A project without `turbo.json` or
`turbo.jsonc` is reported as skipped. The command exits with `1` when any error is found, `2` for an
unknown argument, and `0` otherwise. Warnings do not fail it.

## Rules

| Rule                                                                                  | Severity | Code                         |
| ------------------------------------------------------------------------------------- | -------- | ---------------------------- |
| `cacheMaxAge` is missing, `0`, invalid or longer than `7d`                            | error    | `cache-max-age-*`            |
| `cacheMaxAge` is shorter than `7d`                                                    | warning  | `cache-max-age-nonstandard`  |
| `cacheMaxSize` is missing, `0`, invalid or larger than `3GB`                          | error    | `cache-max-size-*`           |
| `cacheMaxSize` is not one of `250MB`, `500MB`, `1GB`, `3GB`                           | warning  | `cache-max-size-nonstandard` |
| A cached task is named for a side effect: `deploy`, `sign`, `publish` or `live`       | error    | `unsafe-cached-task`         |
| Task `outputs` include `.env*`, keys, certificates, `.npmrc` or credential files      | error    | `secret-in-outputs`          |
| `TURBO_TOKEN` is assigned a literal value in a workflow                               | error    | `hardcoded-turbo-token`      |
| A job caches `.turbo` or `cacheDir` with `actions/cache` and also uses `TURBO_TOKEN`  | warning  | `duplicate-turbo-cache`      |
| A workflow uses `TURBO_TOKEN` without `TURBO_TEAM` or `remoteCache.teamId`/`teamSlug` | warning  | `turbo-team-missing`         |
| The largest local cache archive is over 90MB                                          | warning  | `large-cache-archive`        |
| `turbo.json` cannot be parsed                                                         | error    | `turbo-config-invalid`       |

Settings under the `global` key, used by the `globalConfiguration` future flag, are read too.
Pick the smallest size tier that holds a normal build: Turbo evicts by age first, then by size,
at the start of each `turbo run`.

To avoid false positives:

- Task names are split into words, so `design`, `build:signature` and `deliver` are not side
  effects. Tasks with `"cache": false` or `"persistent": true` are never flagged.
- Negated outputs, such as `!.env.local`, and templates such as `.env.example` are allowed.
- YAML comments are ignored. A cache path given through an expression, such as
  `${{ inputs.cache-path }}`, cannot be resolved and is not flagged.
- A `workflow_call` secret declaration of `TURBO_TOKEN` is not a literal value.

## Reported without judgement

- **Remote Cache:** the workflows that reference `TURBO_TOKEN` and `TURBO_TEAM`, and whether a
  local `.turbo/config.json` link exists. Only names are matched; the file content is not read.
- **Local cache:** archive count and total size in `cacheDir` (default `.turbo/cache`). Without an
  explicit `cacheDir`, a Git worktree shares the main checkout's cache, so check that checkout.
- **Recent runs:** from the newest 20 summaries in `.turbo/runs`, written by
  `turbo run <task> --summarize`: cache hit rate, local and remote hits, and the time saved by hits.
  Unreadable summaries are skipped.

Missing cache folders, run summaries and workflows are normal and produce no findings.
