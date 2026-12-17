---
"quality": minor
---

Raise the output limit for one task or custom adapter with `max_output_bytes`. Quality keeps the larger of it and `--max-output-bytes`, so a structured report that grows with the repository, such as `santi-og audit --json` on a large site, is not cut short. See [tasks](https://quality.santi020k.com/configuration/#repository-tasks).
