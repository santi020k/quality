# Release layer design

Status: the `quality release` commands are implemented for the next 3.x minor
release. The Action and the pilots are proposals.

Quality would check and prepare releases, and a separate Action in this
repository would create the tag and GitHub Release. Changesets keeps deciding
versions. Each repository keeps its own builds, package publishing and
deployments.

## Why

Thirteen repositories create GitHub Releases with their own workflow code. The
three pilots answer the same questions differently:

| Question                               | Quality              | Website                                       | Observatory            |
| -------------------------------------- | -------------------- | --------------------------------------------- | ---------------------- |
| What starts a release?                 | Version file on main | Version differs from the previous push        | Manual, version typed  |
| Version tag is on another commit       | Fail                 | Skip if that commit declares the same version | Fail                   |
| GitHub lookup fails for another reason | Fail                 | Treated as "not found"                        | Treated as "not found" |
| Tag type                               | Lightweight          | Annotated                                     | Annotated              |
| Release notes                          | From the changelog   | From the changelog, else generated            | Generated              |
| Pending Changesets                     | Fail                 | Not checked                                   | Fail                   |

The third row is the main correctness gap. A network or permission error should
never be read as "this version is unreleased".

## Scope

In scope:

- Check that version files, changelog, Changesets and tag agree.
- Copy one version into other version files.
- Extract the notes for one version.
- Create a tag and GitHub Release, with safe retries.

Out of scope:

- Choosing versions or writing changelogs. Changesets does this.
- Publishing to npm, Maven, app stores or extension marketplaces.
- Deploying, smoke tests, and moving major tags such as `v3`.
- Repositories that release several independently versioned packages.

## Configuration

An optional `release` section in `quality.yml`:

```yaml
release:
  version:
    file: crates/quality-cli/package.json
  sync:
    - file: packages/action/package.json
    - file: crates/quality-cli/Cargo.toml
      pattern: '^version = "([^"]+)"$'
  tag: v{version}
  changelog: CHANGELOG.md
  require_consumed_changesets: true
```

Rules:

- `version` is the only source. `sync` lists the files that must match it.
- Each entry reads a JSON `pointer`, which defaults to `/version`, or a `pattern`
  for any other text file. An entry cannot set both.
- A `pattern` has one capture group, treats `^` and `$` as line boundaries, and
  must match exactly once. Any other number of matches is an error.
- Paths are relative to the repository root and cannot leave it.
- `tag` defaults to `v{version}`.
- `changelog` and `require_consumed_changesets` are optional. Omitting
  `changelog` disables the notes command and the changelog rule.

This is an additive change, so it ships in a 3.x minor release. Binaries older
than that release reject the unknown key, which makes every command fail. Update
`.quality-version`, CI and local installations before adding the section.

## Commands

All three work offline, need no credentials, and never change Git state.

| Command                                 | Writes                 | Purpose                                      |
| --------------------------------------- | ---------------------- | -------------------------------------------- |
| `quality release check [--tag v1.2.3]`  | Nothing                | Verify that the checkout is ready to release |
| `quality release sync [--dry-run]`      | Files listed in `sync` | Copy the source version into them            |
| `quality release notes [--output PATH]` | Only `PATH`            | Print or save this version's notes           |

`check` reports every failure in one run:

- The source version is not valid SemVer.
- A `sync` file has a different version.
- The changelog has no section for the version, has two, or the section is empty.
- Changesets are pending and `require_consumed_changesets` is true.
- `--tag` does not match the version.

A changelog heading matches when it is `## <version>`, optionally followed by a
space and more text. This covers Quality's `## 3.0.0` and Observatory's
`## 0.6.0 - 2026-10-07`.

`sync` replaces only the version's own characters, so formatting and key order
survive. It validates every file before writing any of them.

Exit codes follow the CLI: `0` for success, `1` for failed checks, `2` for
configuration or runtime errors. `check --format json` includes
`schema_version`, `version`, `tag`, `prerelease`, `passed` and `findings`.

`quality check` does not run these rules. Pending Changesets are normal on a
feature branch. Run `release check` on release branches and before publishing.

## Release Action

`santi020k/quality/actions/release` is a Node Action that calls the GitHub API.
Like `actions/review`, it is built from `packages/action`. It does not install
the CLI or need a checkout, so the job with write access can stay small.

| Input          | Default               | Meaning                                                   |
| -------------- | --------------------- | --------------------------------------------------------- |
| `mode`         | `inspect`             | `inspect` only reads. `publish` creates what is missing.  |
| `tag`          | required              | Version tag                                               |
| `sha`          | `${{ github.sha }}`   | Commit that the tag must point to                         |
| `title`        | the tag               | Release title                                             |
| `notes-file`   | empty                 | Required in `publish` mode                                |
| `assets`       | empty                 | Newline-separated files to attach                         |
| `prerelease`   | `false`               | Mark as a prerelease                                      |
| `latest`       | `false`               | Mark as the latest release                                |
| `existing-tag` | `fail`                | `fail`, or `skip` when the tag is on another commit       |
| `version-file` | empty                 | JSON file used to verify a `skip`                         |
| `github-token` | `${{ github.token }}` | `inspect` needs `contents: read`, `publish` needs `write` |

The `state` output is `absent`, `tagged`, `draft`, `released` or `skipped`.
`inspect` lets a workflow decide whether to build before it requests write
access.

| Tag                      | Release   | `publish` does                             |
| ------------------------ | --------- | ------------------------------------------ |
| Missing                  | Missing   | Creates an annotated tag, then the release |
| On `sha`                 | Missing   | Creates the release                        |
| On `sha`                 | Draft     | Uploads missing assets, then publishes     |
| On `sha`                 | Published | Nothing if assets match, otherwise fails   |
| On another commit        | Any       | Fails, or skips under the rule below       |
| Missing                  | Any       | Fails: the release has no tag to verify    |
| Lookup error (not a 404) | Any       | Fails without writing                      |

Releases start as drafts and are published after their assets are uploaded, so
an interrupted run never exposes a partial release. The Action never moves or
deletes a tag and never replaces an asset.

`existing-tag: skip` is for workflows that run on every push, such as website's.
After a release, later pushes carry the same version on a new commit, so the tag
is correctly somewhere else. Skipping requires `version-file` at the tagged
commit to declare the same version. Any other mismatch still fails.

A skip reports whether the GitHub Release exists, but does not require one.
Website's `v5.4.0` was tagged on a release branch and has no release. If a run
stops after creating the tag, rerun that same run. A later push would skip it.

Events created with the default workflow token do not start other workflows.
Repositories that react to a new tag or release must pass another token or call
the next workflow directly.

## Example

Website's release job would replace its two inline scripts with:

```yaml
- id: release
  run: |
    quality release check --format json > "$RUNNER_TEMP/release.json"
    echo "tag=$(jq -r .tag "$RUNNER_TEMP/release.json")" >> "$GITHUB_OUTPUT"
    quality release notes --output "$RUNNER_TEMP/notes.md"
- uses: santi020k/quality/actions/release@<full-commit-sha>
  with:
    mode: publish
    tag: ${{ steps.release.outputs.tag }}
    notes-file: ${{ runner.temp }}/notes.md
    latest: true
    existing-tag: skip
    version-file: package.json
```

When the current version is already tagged, the Action skips it, so comparing
against the previous push is no longer necessary. The Changesets step that
follows is unchanged. The job must also install the pinned CLI, as `build.yml`
already does.

## Pilots

| Order | Repository  | What it proves                               | Code it could delete                                        |
| ----- | ----------- | -------------------------------------------- | ----------------------------------------------------------- |
| 1     | Website     | Simple release, changelog notes, tag skip    | 104 workflow lines                                          |
| 2     | Quality     | Assets, prereleases, Cargo, split jobs       | 69 workflow lines and most of `prepare-release-notes.mjs`   |
| 3     | Observatory | Version sync, manual trigger, dated headings | 155 script lines, their 44-line test, and 32 workflow lines |

Website goes first because it already uses Quality 3.0.0 and has no assets.
Observatory goes last because it is still pinned to 1.2.0 and needs that upgrade
first.

Quality keeps `sync-release-version.mjs`, which also updates documentation
references and merges two changelogs. It also keeps major-tag promotion.
Quality must use the Action from its previous release, pinned by commit, so a
broken candidate cannot publish itself.

## Delivery

1. Add the configuration, schema, `check`, `sync` and `notes` in their own Rust
   module. The check runner must not depend on it.
2. Add the Action, with tests for every row of the state table.
3. Update the "does not publish packages" statement in
   [impact pipelines](impact-pipelines.md), add `actions/release/` to the impact
   inputs, and document both parts as experimental.
4. Ship them in a 3.x minor release. Existing users are unaffected.
5. Migrate one pilot at a time. Run `inspect` beside the old code for one release
   before switching to `publish`.

Keep each old workflow path in Git history until its pilot has completed one
normal release and one rerun. To roll back, revert the workflow commit. Tags and
releases already created remain valid.

## Continue or stop

Extend this beyond the pilots only if all of these hold:

- Each pilot has less release code than before, including its new configuration.
- Rerunning a completed release changes nothing.
- No pilot needed an input that only it uses, apart from `existing-tag`.

The new code in Quality will probably exceed what three pilots delete. The gain
comes from one tested failure policy and from later adopters. If the pilots fail
these tests, remove the experimental commands and keep the repository scripts.

Lumen stays out until the pilots finish. Split this into its own tool if people
want it without Quality, if it must store credentials or deployment state, or if
it regularly forces Quality releases.

## Decisions

Confirmed on 2026-12-16: the configuration lives in `quality.yml` under
`release`, not in a separate file.

Still open, and only relevant to the Action and the pilots:

1. Use annotated tags everywhere. Quality's version tags are lightweight today.
2. Require changelog notes. Observatory would stop using generated notes.
