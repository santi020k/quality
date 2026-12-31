# Quality

One deterministic code-quality workflow for multi-platform repositories. Quality runs the
analyzers a repository already uses, in one command, before a commit, before a push, and in CI.
The documentation is at [quality.santi020k.com](https://quality.santi020k.com).

## Install

Add it next to your other development tools, so that everyone on the project and CI run the same
version:

```sh
pnpm add -D @santi020k/quality
```

npm installs the binary for your platform from an optional dependency, like
`@santi020k/quality-darwin-arm64`, and runs no install script. There are binaries for macOS and
for Linux with glibc, on arm64 and x64, and for Windows on x64.

## Use

Run it from a script in `package.json`:

```json
{
  "scripts": {
    "quality": "quality check"
  }
}
```

To start, run `pnpm exec quality init`, which writes `quality.yml` from the files it finds, then
`pnpm exec quality doctor`. To try Quality without adding it, run `npx @santi020k/quality doctor`.
Pin the same release in `.quality-version` for CI. Git hooks prefer the exact pin. If it is
unavailable, the launcher can use a newer stable release. See
[Upgrading Git hooks](https://github.com/santi020k/quality/blob/main/docs/hook-upgrade.md#how-the-new-launcher-picks-a-binary).

## License

MIT
