---
"quality": minor
---

When `.quality-version` is invalid only because of a `v` prefix or leading zeros, the error now names the corrected version and the command that writes it, for example `5.0.0-rc.1` for `05.0.0-rc.01`.
