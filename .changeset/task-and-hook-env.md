---
"quality": minor
---

Tasks and hook steps accept `env`, a map of environment variables for their command, so a command such as `brew style` or a Swift build no longer has to run through `env` or `sh -c`, and `quality doctor` checks the real executable. A task's `env` can also override the `NO_COLOR=1` that Quality sets. See [tasks](https://quality.santi020k.com/configuration/#repository-tasks).
