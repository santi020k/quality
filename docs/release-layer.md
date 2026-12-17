# Release design

Status: implemented in Quality 4. See the
[releases guide](../apps/site/src/content/docs/releases.md) for usage.

`quality release` owns the whole path from a change file to a published version.
It replaces Changesets, `changesets/action`, and the release scripts that each
repository wrote around them. Builds, deployments, and store submissions stay in
each repository.

## Why

Thirteen repositories created GitHub Releases with their own workflow code, and
answered the same questions differently: what starts a release, what happens when
the tag is on another commit, and whether a failed GitHub request means "not
released yet". The last one is a correctness problem. A network or permission
error must never be read as "this version is unreleased".

An earlier design kept Changesets for versions and added a separate Action for
tags. It left two tools, two configurations, and the glue between them.

## Principles

- **Write only the exceptions.** The workspace already lists the packages, so
  `quality.yml` holds what differs from the defaults. For 14 repositories with
  Changesets, `init` writes under 20 lines each.
- **One source.** Each package has one version file, and Quality keeps the places
  that repeat it in step.
- **The same change files.** The `.changeset` format is unchanged, so a
  repository can move in either direction without rewriting pending changes.
- **Plan offline, publish online.** Everything up to the release pull request
  works without network access or credentials. `pr`, `publish`, and `promote` use
  the repository's `git`, `gh`, and package manager, which hold the credentials.
- **Read before writing.** `publish` inspects every package first and writes only
  when all of them are in a known state. Only an explicit 404 means "absent".
- **Safe to rerun.** A finished release changes nothing. An interrupted one
  continues from its tag or draft.
- **Irreversible steps first.** npm comes before the tag, dependencies before the
  packages that need them, and Quality waits until npm serves each version. A tag
  never announces a package that is missing. `publish` first confirms that GitHub
  has the commit. Releases start as drafts, so nobody sees one without its files.
- **No stored tokens.** npm uses trusted publishing. GitHub holds checks on a pull
  request that a workflow opened, so `pr` starts them by name with the workflow's own
  token.
- **Pointers move forward.** The major tag and GitHub's latest release never go
  back to an older version, and equal versions on different commits fail.
- **Separate from checks.** `quality check` never runs any of this.

## Remote states

| Tag                                         | Release   | `publish`                                  |
| ------------------------------------------- | --------- | ------------------------------------------ |
| Missing                                     | Missing   | Creates an annotated tag, then the release |
| On this commit                              | Missing   | Creates the release                        |
| On this commit                              | Draft     | Uploads the files, then publishes          |
| On this commit                              | Published | Nothing if files match, otherwise fails    |
| On another commit that declares the version | Any       | Nothing: an earlier commit released it     |
| On another commit that does not             | Any       | Fails                                      |
| Missing                                     | Any       | Fails: the release has no tag to verify    |
| Lookup error other than 404                 | Any       | Fails without writing                      |

## Compared with Changesets

The planner was compared with Changesets 3.2 on copies of 15 repositories, using
their pending changes and about 240 generated scenarios. Versions, changelogs, and
dependency ranges matched except in one known, intended case: Changesets rewrites a peer
range with alternatives, such as `^4 || ^5`, to a single version. Quality leaves it
for a person to decide.

## Out of scope

- Building, signing, and deploying. `quality deploy` is separate and does not read the
  `release` section's packages.
- Registries other than npm, app stores, and extension marketplaces. Use
  `before_publish` or a workflow step.
- Storing credentials, or the state of deployments, which `quality deploy` keeps on GitHub.
