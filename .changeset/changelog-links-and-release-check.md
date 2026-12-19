---
"quality": patch
---

`quality release version` puts the pull request or commit link at the end of an entry's first paragraph, not after its first line, so a wrapped change file reads as one sentence, and it leaves out a link to a commit that no remote branch has, which a squash merge would discard. `quality release check --help` and the release guide say that `check` is for a prepared release and that pull requests use `release status --since` and `release sync --check`.
