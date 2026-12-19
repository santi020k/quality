---
"quality": minor
---

`setup-pnpm` and the reusable pnpm workflow accept `cache-save: default-branch`, which saves the pnpm store only on the default branch. Other refs restore the store for their lockfile, or the newest default-branch store when the lockfile changed, and save nothing, so pull requests no longer push the default branch's caches out of the repository's limit. The default, `always`, keeps the current behavior. See [Recommended consumer workflow](https://quality.santi020k.com/github-actions/#recommended-consumer-workflow).
