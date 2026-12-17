---
"quality": patch
---

Hook steps no longer inherit the variables with which Git tells a hook where its repository is, such as `GIT_DIR` and `GIT_INDEX_FILE`. Git sets them in a linked worktree, so a step that ran Git in another directory, such as a test that creates a repository, changed the repository of the hook, and `git init` marked it bare. Each step now finds its repository from its own directory, as in CI.
