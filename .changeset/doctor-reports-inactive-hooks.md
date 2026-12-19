---
"quality": minor
---

`quality doctor` warns when `quality.yml` configures Git hooks that are not installed, and shows `quality hooks install`, so a fresh clone no longer looks ready while no hook runs. The warning keeps the exit status and is left out when `CI=true`. In a repository that Pawl manages, the plain report shows Biome, Oxlint, ESLint, and Prettier as run by Pawl instead of not detected.
