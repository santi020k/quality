---
"quality": patch
---

`quality ci github --shared-ref` now passes `quality-version` to the reusable pnpm workflow, from `.quality-version` or else the running release, so the generated caller installs Quality instead of running without it. A commit reference gets its release as a comment, which `quality stack check` reads.
