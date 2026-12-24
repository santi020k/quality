---
"quality": patch
---

Workflows from `quality ci github` use `actions/setup-java` 6.3.0 and the current CodeQL Action. `setup-java` 6.3.0 no longer turns Java compiler output into annotations by itself; add `problem-matcher: true` to its step to keep them. The reusable deployment and review workflows now run the shared actions from Quality 4.5.1.
