---
"quality": minor
---

Incremental CI now reports how many jobs, lanes and steps it reran or reused, why each rerun was
needed, and an estimate of the runner time saved. The estimate uses the job and step durations
from the earlier run that allowed the reuse, and counts each job or lane only once. The plan adds a
`metrics` output, includes `metrics` in `selection`, and shows a summary under the reason table.
Existing outputs are unchanged.
