# Upgrading Git hooks to Quality 5

`quality hooks install` writes small launchers into `.git/hooks`. Launchers from Quality 4
start the first `quality` on `PATH`. After a project moves `.quality-version` to 5.x, a
global 4.x install that comes first on `PATH` refuses the newer pin, so every commit fails:

```text
this project requires quality 5.0.0 from .quality-version, but quality 4.x is running
```

Quality 4 cannot hand the hook over to Quality 5. Fix it by running `quality hooks install`
with Quality 5 once in each clone.

## Upgrade once per clone

Run Quality 5 explicitly, since `quality` may still resolve to 4.x:

```sh
# The project's npm install
pnpm exec quality hooks install

# A per-user copy of the pinned release
"${XDG_DATA_HOME:-$HOME/.local/share}/quality/versions/5.0.0/quality" hooks install

# Any other Quality 5 binary
/path/to/quality-5/quality hooks install
```

The command replaces only launchers that carry `# Managed by quality. Do not edit.` and
prints `Updated <event>` for each one it changes. It stops without writing anything if
another tool owns a hook, or if `core.hooksPath` points Git elsewhere. It never bypasses
either case. Then confirm the result:

```sh
quality hooks status
```

`hooks status` shows a warning for each launcher written by an older release, with the
advice to run `quality hooks install`. The old launcher still runs, so the status still passes.

## Reinstall launchers before Quality 6

Some launchers written by older releases rely on `GIT_EXEC_PATH` to run Git.
Replace them before you move to Quality 6. Run the same two commands with
Quality 5.4 or later in each clone:

```sh
quality hooks install
quality hooks status
```

See [Prepare for Quality 6](migrate.md#prepare-for-quality-6) for the other
changes in that release.

## How the new launcher picks a binary

The launcher contains no absolute paths. It keeps working after you upgrade or move
Quality, in another clone, and from Git for Windows. With a pin and an explicit
`QUALITY_PIN_BINARY`, the launcher requires that absolute executable to report the
pin. Combining it with `QUALITY_PIN_RESOLUTION=off` fails. Otherwise the launcher
considers these locations in order.

1. **The project's npm install**: `node_modules/.bin/quality`. It is used only when
   Node.js is available and the repository does not commit `node_modules`.
2. **The per-user cache**: `$QUALITY_HOME/versions/<pin>/quality`. Without
   `QUALITY_HOME`, this is `$XDG_DATA_HOME/quality` or `~/.local/share/quality`, and
   `%LOCALAPPDATA%\quality` on Windows. The binary must be a regular file, not a link,
   and must be outside the checkout. On Unix, it and its folder must be owned by you or
   root and must not be writable by every user.
3. **Every `quality` on `PATH`**: The launcher skips relative entries, such as `.`, and
   folders inside the checkout. The selected folder comes first for nested Quality commands.

When the project has no `.quality-version`, the first candidate runs, as before. With a
pin, each candidate answers `quality --version`, and the launcher runs:

- the first one that reports the pin exactly, or
- otherwise, the first stable release later than the pin. That release accepts an older
  pin for hooks and hands the hook to the exact pin when it finds that release.

A prerelease never counts as later. The launcher does not download anything.

## When no installed release satisfies the pin

The launcher still runs the first candidate, so that release decides and explains its
refusal. First, it prints a note like this:

```text
quality: .quality-version pins quality 5.0.0, but no installed quality reports it or a
later release; /usr/local/bin/quality reports 4.9.0. Install quality 5.0.0 on PATH or in
$QUALITY_HOME/versions/5.0.0, then retry.
```

To recover, choose one:

- Install the pinned release with the checksum-verified installer from the Quality 5
  release and put it on `PATH`.
- Keep it only for pinned projects, in the per-user cache:

  ```sh
  curl --proto '=https' --tlsv1.2 -fsSL https://raw.githubusercontent.com/santi020k/quality/v5.0.0/install.sh \
    | QUALITY_INSTALL_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/quality/versions/5.0.0" sh -s -- santi020k/quality v5.0.0
  ```

- Run `pnpm install` so the project's npm package supplies it.
- Remove the stale 4.x binary from `PATH`.

If the launcher finds no `quality` outside the checkout at all, the hook fails with
`no installed quality was found` and exit status 127.

## Leftovers that the upgrade cleans up

- Git never runs a `pre-pull` hook; `quality pull` runs that gate. `quality hooks install`
  and `quality hooks uninstall` remove a managed `.git/hooks/pre-pull` launcher left by an
  older install. A `pre-pull` file that another tool wrote stays.
- Launchers for events that the current `quality.yml` no longer configures stay. All
  worktrees share one hooks directory, and another branch may still use them. Those
  launchers skip their event with a note. Run `quality hooks uninstall` from a checkout
  that configures them to remove them.
- Launchers from Quality 4.1 and earlier do not set `QUALITY_HOOK`. Quality 5 still
  recognizes them as launched by Git. Reinstalling replaces them with the current
  launcher.
