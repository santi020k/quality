---
"quality": minor
---

`quality-impact.json` accepts a `$schema` key, so editors can validate it, and `quality impact plan --github-output` writes `any`, `nodes`, and one `true` or `false` per node to `GITHUB_OUTPUT`, so a workflow no longer needs `jq` to decide which jobs run. A missing impact configuration names the file and where to read about it.
