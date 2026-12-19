---
"quality": patch
---

The `santi-og` adapter runs only in a workspace that configures `@santi020k/og`, with an `og.config.*` file, `scripts/og.config.mjs`, `scripts/generate-og-images.mjs`, or a `santi-og` key in `package.json`. A workspace that only imports the library no longer fails `quality check` with "no config".
