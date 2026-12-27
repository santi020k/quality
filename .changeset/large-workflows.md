---
"quality": minor
---

Incremental CI can now reuse results from workflow runs with up to 1000 jobs. The planner reads
job results in pages of 100. If the pages disagree on the job count, are incomplete or list a job
twice, it runs every job. Offline fixtures simulate the same pages.
