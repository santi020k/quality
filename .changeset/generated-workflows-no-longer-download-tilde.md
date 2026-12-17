---
"quality": patch
---

Generated workflows no longer download Tilde when the root package.json lists @santi020k/tilde and the workflow installs dependencies from a lockfile. They run `tilde install` with the package manager instead, for example `pnpm exec tilde install`, so the lockfile is the only source of Tilde's version. Yarn repositories that use Plug'n'Play keep the download, because it writes no `node_modules/.bin`.
