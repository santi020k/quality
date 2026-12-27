---
quality: minor
---

Run `quality migrate --dry-run` to see what a repository needs before it moves from Quality 4 to 5.
It checks the `.quality-version` format, previews the deploy revision conversion, validates
`quality.yml`, checks the installed Knip version, and validates `.github/incremental-ci.json`
with the bundled planner. It never changes files, and it runs even when the pin is invalid or
names Quality 4. Add `--format json` for machine-readable output. It exits with 1 while any
action remains.
