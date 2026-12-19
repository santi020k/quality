---
"quality": patch
---

`quality commit check --since` suggests fetching more history only in a shallow clone. In a full clone, a revision that does not exist, such as `HEAD~80` on a short branch, is reported as missing from the repository.
