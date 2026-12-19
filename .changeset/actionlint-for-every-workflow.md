---
"quality": minor
---

Actionlint runs in every repository that has GitHub Actions workflows. Before, it ran only with an actionlint configuration file or a workflow that mentioned it, so most repositories never checked their workflows. Found only through the workflows, it is optional, so a machine without actionlint is not blocked; set `required: true` under `tools.actionlint` to require it. `quality init` and `quality ci github` include it for such repositories.
