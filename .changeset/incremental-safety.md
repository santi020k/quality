---
quality: major
---

Incremental CI now refuses unsafe configurations. Every job must declare non-empty `paths`, map to an impact node with inputs, or set `fresh: true`. Display names must belong to exactly one job. The gate fails on an empty or malformed `jobs` selection. The `plan` and `gate` commands, their outputs and version 1 impact graphs are unchanged. See the migration table in `docs/incremental-ci.md`.
