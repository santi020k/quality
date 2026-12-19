---
"quality": patch
---

Clearer `quality check` output: a skip reason mentions deleted files only when the change set has some; the generic parser no longer reads times such as `13:42:02` or `2026-12-17 20:16:27` in build and test logs as file locations; a report cut short by the output limit names the task's `max_output_bytes` setting; and the agent report's cache line counts reused results without a misspelled plural.
