---
"quality": patch
---

`actions/inspect-metadata` no longer fails with `santi-og: not found` when the job installed `@santi020k/og` only as a dependency of another package. It ignores the repository's `node_modules` and `.npmrc`, and still runs in the job's working directory.
