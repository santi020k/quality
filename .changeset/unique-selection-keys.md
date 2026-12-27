---
quality: major
---

Incremental CI rejects job, lane, step and matrix keys that differ from a sibling only by case,
such as `Lint` and `lint`. GitHub Actions treats them as the same output or expression key. `plan`
and the matrix key `lane` are reserved in any case. The gate also rejects selections that repeat
a job id in a different case. Unique mixed-case ids still work. See the migration table in
`docs/incremental-ci.md`.
