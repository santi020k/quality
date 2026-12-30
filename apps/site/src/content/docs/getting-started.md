---

title: Getting started
description: Install Quality and run the first repository check.
---

## Install Quality

These examples target Quality 5. Unpinned installs use the latest published
release. Check [available releases](https://github.com/santi020k/quality/releases)
before pinning a version, then run `quality --version` to verify the installation.
If your project still uses 4.x, follow the [upgrade guide](/upgrading-to-quality-5/)
before changing its pin. To get ready for Quality 6, see
[Prepare for Quality 6](/commands/#prepare-for-quality-6).

Quality is one native binary for Apple Silicon and Intel macOS, ARM64 and
x86-64 Linux with glibc, and x86-64 Windows. Install it with
[npm](#in-a-javascript-project) in a JavaScript project, with the installer
for [macOS and Linux](#macos-and-linux) or [Windows](#windows-x86-64)
anywhere else, or with [Cargo](#with-cargo).

### In a JavaScript project

Add it to the development dependencies, so that everyone on the project and CI
run the same version:

```bash
pnpm add -D @santi020k/quality
```

npm installs only the binary for your platform, from an optional dependency
such as `@santi020k/quality-darwin-arm64`, and runs no install script. Run it from
a `package.json` script, like `"quality": "quality check"`, or with
`pnpm exec quality`. To try it without adding it, run
`npx @santi020k/quality doctor`.

### macOS and Linux

The installer downloads the archive for your machine, verifies its SHA-256
checksum, and puts `quality` in `~/.local/bin`:

```bash
curl -fsSL https://quality.santi020k.com/install.sh | sh
```

It installs the latest release. To install a version, pass it to the script:

```bash
curl -fsSL https://quality.santi020k.com/install.sh | sh -s -- v5.3.0
```

Set `QUALITY_INSTALL_DIR` to use another directory. To run the installer from
the release itself, as `.quality-version` mismatch messages do, download it from
`https://raw.githubusercontent.com/santi020k/quality/v5.3.0/install.sh`.

### Windows x86-64

In PowerShell, the installer verifies the archive's SHA-256 checksum, puts
`quality.exe` in `%LOCALAPPDATA%\Quality\bin`, and adds that folder to your user
`Path`:

```powershell
irm https://quality.santi020k.com/install.ps1 | iex
```

It installs the latest release. To install a version, set it first, like
`$env:QUALITY_VERSION = "v5.3.0"`. Set `QUALITY_INSTALL_DIR` to use another
folder, or `QUALITY_NO_MODIFY_PATH=1` to leave `Path` as it is. Terminals that
were already open need a restart to see the new `Path`.

To install by hand, download `quality-x86_64-pc-windows-msvc.zip` and its
matching `.zip.sha256` file from
[the v5.3.0 release](https://github.com/santi020k/quality/releases/tag/v5.3.0).
Open PowerShell in the download folder and run the whole block to verify
the checksum before extracting the CLI.

```powershell
& {
  $ErrorActionPreference = 'Stop'
  $zip = 'quality-x86_64-pc-windows-msvc.zip'
  $checksum = (Get-Content -Raw -LiteralPath "$zip.sha256").Trim()
  $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash
  if ($checksum -ine "$hash  $zip") {
    throw 'Checksum mismatch. Download both files again.'
  }
  $bin = Join-Path $env:LOCALAPPDATA 'Quality\bin'
  Expand-Archive -LiteralPath $zip -DestinationPath $bin -Force
  $env:Path = "$bin;$env:Path"
  & (Join-Path $bin 'quality.exe') --version
}
```

This updates `PATH` for the current session. For new terminals, add
`%LOCALAPPDATA%\Quality\bin` to your user `Path` in **Environment Variables**.
Open a new PowerShell window and run `quality --version` to verify the installation.

### With Cargo

The `quality` crate on crates.io builds the command. The `quality-cli` alias
is deprecated and still installs it. Install the `quality` crate:

```bash
cargo install quality --locked
```

With [cargo-binstall](https://github.com/cargo-bins/cargo-binstall),
`cargo binstall quality` downloads the release binary instead of building it.
Add `--version` to either command to install a specific release.

### Build from source

When developing the CLI itself, install from a local checkout.

```bash
cargo install --path crates/quality-cli
```

## Pin the project version

Quality 2 and newer support an optional `.quality-version` in the project root.
Install the required release, then write its version without a leading `v`.
For example, run this in Bash from the repository root.

```bash
installed=$(quality --version) && printf '%s\n' "${installed#quality }" > .quality-version
```

In PowerShell, use ASCII so the file starts with the version number.

```powershell
$version = quality --version
if ($LASTEXITCODE -eq 0) {
  ($version -replace '^quality ', '') | Set-Content .quality-version -Encoding ascii
}
```

On a mismatch, Quality 5 looks for the exact version locally. It checks the
project’s npm install, then the per-user cache. It never downloads a missing
version. See [Pin the project CLI](/local-ci/#pin-the-project-cli) for the
lookup controls and fallback rules. A nested project selected with `--root`
needs its own pin.

Quality 5 validates the pin using the same rules as release versions. Remove
leading zeros from version numbers and numeric prerelease identifiers. For
example, change `05.0.0-rc.01` to `5.0.0-rc.1`. The major, minor, and patch
numbers must each fit in an unsigned 64-bit integer. If the release includes
build metadata such as `+build.01`, copy it exactly. When only a `v` prefix or
leading zeros make the pin invalid, the error prints the corrected version and
the command that writes it. See [Upgrade to Quality 5](/upgrading-to-quality-5/).

## Automatic checks

Quality can run the tests, builds, type checks and lint scripts that a
repository already declares. Only use automatic checks in repositories you
trust, because they run the repository's own scripts and build tools.

Without a `quality.yml`, `quality check` uses the `recommended` profile and
finds these checks on its own.

```bash
quality check --dry-run   # preview the discovered commands
quality check             # run them
```

For an existing policy, preview the additional checks before opting in.

```bash
quality init --upgrade           # preview the change
quality init --upgrade --write   # add profile: recommended
```

Use `quality check --quick` for a fast editing loop and `quality check --full`
for the complete project. See [profiles and automatic
checks](/configuration/#profiles-and-automatic-checks).

## Initialize a repository

To save the profile for your team, run `quality init`. Use `quality init --expanded`
to list detected tools explicitly. To also generate analyzer configuration and
install the recommended dependencies in a new project, preview the changes first.

```bash
quality init --install --dry-run
quality init --install
quality check
```

Git hooks and coding agent instructions are optional. Review `quality ci plan`
and `quality instructions` before running `quality hooks install` or
`quality instructions --write`.

Use `minimal` for essential checks or `strict` for tighter limits and
warning-free policies. Presets generate ordinary ecosystem configuration
files; checks remain deterministic and use repository-local tools.
The generated `.quality-preset.json` lets future releases safely preview and
apply catalog upgrades with `quality preset update`.

Preview the generated policy without writing a file with `quality init
--dry-run`.

`quality init` creates a minimal `quality.yml`. ESLint, Prettier, SwiftLint,
and SwiftFormat require evidence that the repository intends to use them, such
as configuration, a dependency, or a package script; language files alone do
not enable them.

If the root package already exposes `verify:quality`, `verify`, `validate`,
`check`, `pre-push`, or `prepush`, initialization preserves that canonical gate as a repository task.
Detected analyzers remain available for formatting and fixes without repeating
their checks alongside the canonical script.

When there is no composite gate, a root `typecheck` or `type-check` script is
imported as a change-aware task so existing workspace and Turborepo behavior is
preserved.

`quality doctor` explains which tools are enabled, where each executable resolves, and which required dependencies are missing.

## Check only your changes

For a quick local loop:

```bash
quality check --changed
```

To compare a branch with its base:

```bash
quality check --changed origin/main
```

File-capable tools receive relevant paths. Project analyzers such as Android Lint continue to run at project scope when Android files change.

## Next steps

- Explore [language-aware presets](/presets/) for your repository.
- Review [configuration](/configuration/) options.
- Add [GitHub Actions](/github-actions/) annotations and SARIF.
- Use a [baseline](/changed-files-and-baselines/) for an existing codebase.
