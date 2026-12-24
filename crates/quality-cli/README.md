<p align="center">
  <a href="../../README.md">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="../../docs/assets/readme/hero-dark.svg">
      <img src="../../docs/assets/readme/hero-light.svg" alt="Quality by santi020k" width="536">
    </picture>
  </a>
</p>

<h1 align="center">Rust CLI</h1>

<p align="center">Tool discovery, deterministic checks, and normalized diagnostics.</p>

<p align="center">
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-MIT-13967e?style=flat-square" alt="License: MIT"></a>
  <a href="package.json"><img src="https://img.shields.io/badge/built_with-Rust-036b9f?style=flat-square" alt="Built With: Rust"></a>
</p>

**On this page:** [Install](#install) · [Responsibility](#responsibility) · [Development](#development) · [Resources](#resources)

## Install

```bash
cargo install quality --locked
```

`cargo binstall quality` downloads the release binary instead of building it. Then set up a
repository and run its checks:

```bash
quality init
quality doctor
quality check
```

[Getting started](https://quality.santi020k.com/getting-started/) covers npm, the installers for
macOS, Linux, and Windows, and version pins.

## Responsibility

This crate builds the `quality` executable. It owns command parsing, adapter execution, and
reporting. The [root README](../../README.md) is the complete user guide, and crates.io shows
this page for the `quality` crate.

Use the [CLI playground](../../playground/README.md) to explore checking, formatting, baselines,
changed-file selection, and SARIF with disposable data.

## Development

Use the Rust toolchain declared by the repository. Run from the repository root:

```bash
cargo check --package quality
cargo test --package quality
cargo run --package quality -- --help
```

The canonical `pnpm check` command runs the repository's own Quality configuration. Keep AI
features outside the deterministic checking path, and update the site documentation when a
command or configuration contract changes.

## Resources

[Source](src) · [Crate manifest](Cargo.toml) · [Documentation](../../apps/site/README.md) ·
[GitHub Action](../../packages/action/README.md) · [License](../../LICENSE)
