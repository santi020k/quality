---
quality: major
site: minor
---

Version, tag, and publish packages with `quality release`.

It turns change files into versions, changelogs, annotated tags, GitHub Releases, and npm packages, keeps a release pull request up to date, and can be rerun safely. `quality release init` converts a Changesets configuration and keeps its pending change files. See the [releases guide](https://quality.santi020k.com/releases/).

Migration: existing configuration, commands, and reports work unchanged. Update `.quality-version`, the Action, and CI together before adding a `release` section, because Quality 3 rejects it. Follow [Upgrade to Quality 4](https://quality.santi020k.com/upgrading-to-quality-4/).
