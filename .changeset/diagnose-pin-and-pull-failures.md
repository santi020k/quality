---
"quality": patch
---

Explain the project's pin after a parse error when a project command did not reach the pinned release. Migration and deployment audit commands keep their parse errors and never reach the pinned release. `quality pull` exits with `2` when `git pull` fails after the gate passed, and names Git's status.
