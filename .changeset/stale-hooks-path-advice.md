---
"quality": patch
---

When `core.hooksPath` blocks `quality hooks install` or `quality hooks status`, the error names `git config --unset core.hooksPath`, and says when the folder no longer exists, as after removing Husky, so Git runs no hooks at all.
