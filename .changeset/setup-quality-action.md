---
"quality": minor
---

The new `santi020k/quality/actions/setup-quality` action installs the release that `.quality-version` pins, checks its SHA-256 checksum and its `--version`, and works on Linux, macOS, and Windows runners. Projects that copied a `setup-quality` action into `.github/actions` can use the shared one instead. See [Install the pinned Quality](https://quality.santi020k.com/github-actions/#install-the-pinned-quality).
