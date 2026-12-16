---
"@quality/cli": minor
"@quality/site": minor
---

Add experimental `quality release check`, `sync`, and `notes` commands. An optional `release` section in `quality.yml` names the version source, the files that must match it, the tag format, and the changelog. The commands work offline and never create tags or publish. Quality versions before this one reject the new section, so update pinned versions before adding it.
