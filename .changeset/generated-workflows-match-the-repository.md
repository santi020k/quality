---
"quality": patch
---

Generated workflows fit the repository better. `quality ci github --install` and `quality release workflow` use the same `pnpm/action-setup` and `actions/setup-node` commits as `setup-pnpm`, and read Node.js from `.node-version` or `.nvmrc`. `quality release workflow` installs the Quality that `.quality-version` pins and no longer installs analyzers, such as actionlint, SwiftLint, or Tilde's languages, that a release job never runs.
