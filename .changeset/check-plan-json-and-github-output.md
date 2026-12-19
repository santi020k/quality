---
"quality": minor
---

`quality check --dry-run --format json` prints the check plan as JSON, and `--dry-run --github-output` writes `any`, `checks`, and one `true` or `false` per check to `GITHUB_OUTPUT`, so a workflow can prepare only what the selected checks need instead of searching the text plan. `--explain` now implies `--dry-run`. See [`quality check`](https://quality.santi020k.com/commands/#quality-check).
