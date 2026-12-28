---

title: Releases
description: Version, tag, and publish packages from change files with quality release, locally and in GitHub Actions.
---

`quality release` turns small change files into versions, changelogs, Git tags,
GitHub Releases, and npm packages. It replaces Changesets and the workflow
scripts around it, and it reads the change files that Changesets wrote.

Releases are optional. Nothing here runs during `quality check`, and a
repository without a `release` section is unaffected.

## How a release happens

:::flow[From a change file to a published release]

1. **Change file** in a pull request

   A pull request that users will notice adds one with `quality release add`. Its
   check shows what merging it would release.

2. **Release pull request** from `quality release pr`

   After each merge, the workflow prepares the next versions and changelogs on
   `release/next`, and updates its pull request as more changes land.

3. **Merge** the release pull request

   The workflow then runs `quality release publish` on the merged commit.

4. **Publish** each unreleased version, dependencies first
   1. npm packages
   2. Wait until npm serves them
   3. Annotated tag
   4. Draft GitHub Release with assets
   5. Make it public

5. **Promote** the new version

   The latest release mark, and the major tag when `major_tag` is on, move to it.
   They only ever move forward.

   > **With `--no-promote`**, `publish` stops after step 4. Test the published
   > files, then run `quality release promote`. Quality releases itself this way.

:::

Running the same step again is safe. Quality reads what already exists before it
writes, so a finished release changes nothing and an interrupted one continues.

## Set up a repository

Run these from the repository root. They need a `quality.yml`, which
`quality init` creates.

```bash
quality release init --dry-run   # Print the proposed section
quality release init             # Add it to quality.yml
quality release workflow         # Create .github/workflows/release.yml
quality release status           # Show what would be released
```

`workflow` installs the Quality release that `.quality-version` pins, or else the
running one, and sets up only what a release needs: the package manager, Node.js
from `.node-version` or `.nvmrc`, and Rust or Java when the project uses them. It
leaves out analyzers such as actionlint, SwiftLint, and Tilde's languages.

`init` follows the tags the repository already uses and converts
`.changeset/config.json` when there is one. It prints every package it found and
where each one is published, so review that list before you commit the section.

In an npm or pnpm workspace, the section holds only what differs from the
defaults. Often that is one line:

```yaml
release:
  workspace: true
```

Every public package then gets a changelog, a tag such as `@scope/name@1.2.0`, a
GitHub Release, and an npm release. Quality updates the lockfile after it changes
versions and runs the root `build` script before it publishes.

A new package needs no configuration. Give it a change file, and it is published
with the next release, not when its pull request merges. See [workspace settings](/configuration/#workspace-packages) to
change a default or leave a package out.

[Pawl](https://github.com/santi020k/pawl), for example, has two packages that
always release together under one tag:

```yaml
release:
  repository: santi020k/pawl
  workspace:
    tag: v{version}
  fixed:
    - ["@santi020k/pawl", "@santi020k/pawl-policy"]
```

They share one GitHub Release, with a section of notes for each package.

In GitHub, open **Settings → Actions → General** and allow GitHub Actions to
create pull requests.

### Run checks on the release pull request

GitHub holds the checks of a pull request that a workflow opened until a person
approves them. List the workflows that your branch rules require, and Quality
starts them on the release branch itself, without an extra token:

```yaml
release:
  checks: [ci.yml]
```

Each workflow needs a `workflow_dispatch` trigger, and its jobs must keep the names
that the rules require. Jobs that read `github.event.pull_request` need another
source for that value in a run started this way. Run
`quality release workflow --force` after you add `checks`, because the workflow then
needs the `actions: write` permission.

If a check did not start, select **Approve workflows to run** on the pull request.
With a `RELEASE_TOKEN` secret instead, checks start by themselves, so leave `checks`
out.

## Describe a change

```bash
quality release add
quality release add minor --message "Export reports as CSV."
quality release add patch --package api --package web --message "Fix time zones."
quality release add --empty
```

In a terminal, `add` asks for anything you leave out and suggests the packages
that changed on your branch. In a script, give the level and the message. Without
`--package`, it uses the packages that changed on the branch and prints them.

The command writes a Markdown file to `.changeset`. You can also write it by
hand. A package takes the highest level among its pending changes.

```md
---

api: patch
web: minor
---

Export reports as CSV.
```

`--empty` records that the work needs no release.

### Preview a pull request

On each pull request, the generated workflow writes a summary of what merging it
releases: the packages, their versions, and where they are published. It fails when
a package's files changed and the pull request adds or updates no change file at
all. As with Changesets, one change file passes the check, even when other changed
packages are not named in it, so review the summary for those. To do the same in
your own workflow, use the full Git history:

```bash
quality release status --since "origin/$GITHUB_BASE_REF" --format markdown >> "$GITHUB_STEP_SUMMARY"
```

## Prepare versions

The workflow runs `quality release pr`, which prepares versions on the
`release/next` branch and opens or updates its pull request. Quality owns that
branch and force-pushes it, so do not commit there. If another `release/*` pull
request is open, it does nothing.

To prepare a release yourself, run the same step locally:

```bash
quality release version --dry-run
quality release version
quality release check
```

`release check` is for a prepared release, such as the `release/next` branch: it
fails while a change file is left, which is the normal state of a feature branch.
In pull request CI, run `quality release status --since origin/main` to require
change files, and `quality release sync --check` to keep the `sync` files in step
with the versions.

`version` updates each version file, the places listed in `sync`, and the
changelogs. With `repository` set, each entry ends its first paragraph with a link
to the pull request that added the change file, or to its commit. A commit that no
remote branch has yet, which a squash merge would discard, gets no link. It removes the change files it used, then runs your `after_version`
commands to refresh lockfiles and generated files.

Packages that install a released package through `dependencies`,
`optionalDependencies`, or `peerDependencies` get a patch release when the new
version leaves their range. Quality leaves two kinds of range as you wrote them:
alternatives such as `^4 || ^5`, and a range that already excludes the version in
this repository.

### Prereleases

```bash
quality release version --prerelease rc   # 2.0.0-rc.0, then 2.0.0-rc.1
quality release version                   # 2.0.0
```

Change files stay until the stable version, so its changelog covers everything.
A prerelease is marked as one on GitHub, published to npm under its own tag such
as `rc`, and never becomes the latest release. Packages that received a
prerelease because they depend on another one become stable with it.

## Publish

```bash
quality release publish --dry-run   # Read the remote state only
quality release publish
```

With `--format json`, `published` says whether the run published anything, or in a
dry run whether it would, so a workflow that gates later steps on it should also
check `dry_run`.

For each package whose version is not released yet, `publish`:

1. Publishes its npm packages, each one after the packages it depends on. An older
   line, such as 1.0.1 after 1.1.0, goes to an npm tag such as `release-1.0`
   instead of `latest`.
2. Waits until npm serves every new version, for up to five minutes. npm versions
   cannot be replaced, so a tag never announces a package that is missing. Set
   `QUALITY_NPM_WAIT_SECONDS` to change the limit.
3. Creates an annotated tag on the current commit.
4. Creates a draft GitHub Release with the changelog section as its notes,
   uploads any `--assets`, then makes it public.
5. Moves the major tag when `major_tag` is on, and marks the latest release.
   Both only move forward.

It uses your `gh`, `git`, and `npm` or `pnpm`, which hold the credentials. It
stops without writing when:

- GitHub or npm cannot be read. Only an explicit "not found" counts as unreleased.
- The tag exists on a commit that declares another version.
- Version files or changelogs do not agree.
- Tracked files have uncommitted changes, or the commit is not on GitHub.
- A package has a `workspace:` range and the repository does not use pnpm, which
  is the only package manager Quality uses that replaces those ranges.
- npm does not have the package yet and the workflow has only trusted publishing,
  which cannot create one.
- `--package` leaves out a package that the chosen one needs and npm does not have.

A new package that joins a shared tag waits for the next release, and the others go
out without it. Released packages that share a tag but differ in version wait
together until a release aligns them. The output and the `waiting` list in the JSON
report name each one.

Quality reads npm without credentials under trusted publishing, so a package with
restricted access also needs a token that can read it.

A change file that lands after the version was prepared does not block it. It
waits for the next release.

The generated workflow asks for `id-token: write` when a package goes to npm, so
you can use [npm trusted publishing](https://docs.npmjs.com/trusted-publishers)
instead of a stored token. Add the repository and `release.yml` as a trusted
publisher for each package. Publish the first version of a new package by hand.

Quality publishes with `pnpm publish` in a pnpm repository and `npm publish`
otherwise. Trusted publishing needs npm 11.5.1 or later; pnpm before 11 hands the
upload to the npm on the PATH, so install a recent npm in the job, for example
`npm install --global npm@11`, unless the job uses pnpm 11 or later.

### Attach binaries

Build and test first, then publish the files together with the release:

```bash
quality release publish --package cli --assets dist --no-promote
# Test the published files, then:
quality release promote --package cli
```

`--no-promote` leaves the major tag and the latest release where they are until
`promote`. Without `--package`, `promote` skips packages that were released from an
earlier commit. Quality publishes itself this way. See its
[release workflow](https://github.com/santi020k/quality/blob/main/.github/workflows/release.yml).

### Recover

Run the failed workflow again on the same commit. Quality finds the tag or draft
and continues from there. Never move a version tag. If the code needs a fix,
release a new version.

Before it writes, `publish` reads the tag and the GitHub Release of each version,
and skips npm versions that are already published. This is what a run does in each
state:

| Version tag                                 | GitHub Release  | What `publish` does                         |
| ------------------------------------------- | --------------- | ------------------------------------------- |
| Missing                                     | Missing         | Creates an annotated tag, then the release  |
| On this commit                              | Missing         | Creates the release                         |
| On this commit                              | Draft           | Uploads the files, then makes it public     |
| On this commit                              | Public          | Nothing if the files match, otherwise fails |
| On another commit that declares the version | Any             | Nothing: an earlier commit released it      |
| On another commit that does not             | Any             | Fails                                       |
| Missing                                     | Draft or public | Fails: the release has no tag to verify     |
| Cannot be read                              | Any             | Fails without writing                       |

Releases created with the default workflow token do not start other workflows.
If one must react to a new tag, use `RELEASE_TOKEN` or call it directly.

## Move from Changesets

1. Install Quality 4 everywhere the repository runs it. Quality 3 rejects the
   `release` section.
2. Run `quality release init`. It converts `fixed`, `linked`, ignored packages,
   and the changelog repository. The root `build` script runs before npm packages
   are published. Check that this covers everything your old release script did
   before `changeset publish`, and set `before_publish` if it does not.
3. Run `quality release status` and compare it with `pnpm changeset status`.
4. Run `quality release workflow --force` to replace the old release workflow, or
   edit it by hand if it also builds or deploys.
5. Remove `@changesets/cli`, its changelog package, `.changeset/config.json`, and
   the scripts that called them. Keep the pending change files.

| Changesets                 | Quality                                   |
| -------------------------- | ----------------------------------------- |
| `changeset`                | `quality release add`                     |
| `changeset status --since` | `quality release status --since`          |
| `changeset version`        | `quality release version`                 |
| `changeset pre enter rc`   | `quality release version --prerelease rc` |
| `changeset publish`, `tag` | `quality release publish`                 |
| `changesets/action`        | `quality release pr`                      |
| A version-sync `--check`   | `quality release sync --check`            |

Versions come out the same except in one known case: Quality does not rewrite a
range with alternatives, such as `^4 || ^5`, when a dependency moves past it. Edit
that range yourself.

## Command summary

| Command    | Writes                                    | Network |
| ---------- | ----------------------------------------- | ------- |
| `init`     | `quality.yml`                             | No      |
| `workflow` | `.github/workflows/release.yml`           | No      |
| `add`      | One change file                           | No      |
| `status`   | Nothing                                   | No      |
| `version`  | Version files, changelogs, change files   | No      |
| `check`    | Nothing                                   | No      |
| `sync`     | Files listed in `sync`                    | No      |
| `notes`    | Nothing, or the `--output` file           | No      |
| `pr`       | A branch and its pull request             | Yes     |
| `publish`  | npm packages, tags, and GitHub Releases   | Yes     |
| `promote`  | The major tag and the latest release mark | Yes     |

`version` can use the network through your `after_version` commands.

See [release configuration](/configuration/#releases) for every setting and the
[report schema](/quality-release.schema.json) for `--format json` with `check`,
`status`, and `publish`. `init`, `version`, `sync`, and `notes` also accept
`--format json`. `check`, `status` and `publish` use `schema_version: 2`.
`init`, `version`, `sync` and `notes` use version 1. All seven include `ok`.
