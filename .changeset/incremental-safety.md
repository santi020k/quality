---
quality: major
---

Incremental CI now requires each job to declare input paths, map to impact nodes with inputs or
set `fresh: true`. Give each job and matrix lane a unique display name. The gate rejects empty
or malformed selections.

Jobs covering several nodes can use `"nodes": ["rust", "site-build"]` to combine their inputs.
An always-run prerequisite forces a fresh run. Keep `node` for single mappings. The existing
`plan` and `gate` commands, outputs and version 1 graphs still work. See the migration table in
`docs/incremental-ci.md`.
