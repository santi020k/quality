---
"quality": minor
"site": patch
---

Prepare for Quality 6 with `QUALITY_PREVIEW_V6=1 quality migrate`. Preview and convert legacy `custom` adapters, bundled Way aliases and deployment revision steps together. Quality 5.4 warns about the older forms and keeps existing workflows working. The preview also writes version 2 local CI runs and enables impact caching for local retries. Use `--no-cache` for a fresh run.

Use `cargo install quality --locked` for new Rust installs. The `quality-cli` alias is deprecated. Upgrade CLI pins below 5 before using the v6 root Action.
