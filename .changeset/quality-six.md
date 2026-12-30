---
"quality": major
"site": major
---

Quality 6 assigns repeated source checks to CI, enforces deployment policy and reuses passing checks with unchanged inputs. Run `quality deploy audit` to find source validation or duplicate builds in publication jobs. Move those checks to required CI before upgrading. The generated CI workflow enables caches automatically. Deployment verifies a restored site's digest against the checkout and workflow run before reusing it.
