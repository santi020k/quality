---
"quality": minor
---

`quality deploy plan --head <ref>` plans for another commit than `HEAD`, so you can check what a past commit would deploy without a checkout. `quality deploy record --revision <ref>` records an earlier commit, such as the one production already serves when a repository adopts `quality deploy`. A target without a recorded deployment now says that this is its first deployment. See [Preview a deployment](https://quality.santi020k.com/deployments/#preview-a-deployment).
