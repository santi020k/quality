---
quality: major
---

Incremental CI no longer reads `INCREMENTAL_CI_FULL`. Pass `--full` to `plan` or set the Action's
`full` input to `true` to force a full run. The Action accepts only `true` or `false` for `full` and
passes it to `plan` as `--full`, so an inherited environment variable can no longer change the
selection. `plan` fails with guidance when `INCREMENTAL_CI_FULL` is set to anything other than an
empty value or `false`, so a requested full run is never silently skipped.
