---
"quality": minor
---

A newer Quality release runs with a warning when `.quality-version` names an older release of the same major version, so you can inspect a project and move it forward before you change the pin. Hooks run under any newer release, so a merge or the commit that updates the pin is no longer blocked. Every refusal from a newer CLI now also shows the command that updates the pin. See [Pin the project version](https://quality.santi020k.com/getting-started/#pin-the-project-version).
