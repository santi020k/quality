---
"quality": patch
---

`quality deploy audit` now allows validation on pull requests and publication on pushes in the same job when their step conditions are mutually exclusive. The audit still flags validation if any publisher could run with it.
