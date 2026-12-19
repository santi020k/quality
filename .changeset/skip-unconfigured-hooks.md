---
"quality": patch
---

A managed hook passes with a note when the checkout it runs in does not configure that event in `quality.yml`, or has no `quality.yml`. Git shares one hooks directory between all worktrees, so a commit in a worktree of an older branch no longer fails with "hook is not configured".
