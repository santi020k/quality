# Repository lint policy

Pawl runs Biome with `@santi020k/pawl-policy`. The shared policy remains strict, locked rules stay locked, and existing diagnostics are fixed instead of recorded as a baseline. Run `pnpm lint`; use `pnpm lint:fix` for safe formatting and fixes. `pnpm check` includes this required task alongside the existing Rust, Astro, TypeScript, spelling, workflow and Open Graph checks.

The `pawl` task in `quality.yml` declares no `inputs`, `extensions` or `config_files`, so Quality runs it on every check, including Rust-only changes and changed-file runs, and never caches its result. The portable check entry point still appends the actual Node version to `QUALITY_CACHE_SALT`, preserving any upstream salt, so a task that declares `inputs` keys its cached result to the runtime. The full canonical gate remains required before release. Dependency security audits run freshly rather than using the result cache.

## Explicit boundaries

- The Open Graph manifest is generated and validated by the asset contract checks; Pawl never rewrites it. JSON schemas remain checked source files alongside their schema contract tests.
- `playground/fixture` deliberately contains failing code used to prove Quality diagnostics. The two GitHub Actions templates contain generator placeholders and become YAML only after rendering. Playground and template regression tests remain mandatory.
- Astro virtual imports and component default exports are resolved by Astro, which runs its own required check. Biome's unresolved-import rule is disabled only for the Astro source paths that need this resolver; normal Action and script imports retain it.
- Node test-runner files use assertions rather than Vitest's `expect`; the Vitest assertion-presence rule does not apply there. Playwright's conditional project skips remain valid. Browser interactions, stateful tests, deployment pagination and version-file writes intentionally execute in order.
- Turbo's environment-variable rule applies to cached tasks. The exact orchestration scripts and distributed GitHub Action entry point read runtime-only environment variables; they are not executed as cached Turbo tasks. The browser channel remains declared as a Turbo environment input.
- Shiki's dark-theme styles override generated inline colors, and reduced-motion rules must override animation declarations. Their `!important` values are retained in the site's stylesheet. The exact stylesheet boundary is documented in the policy instead of changing its accessibility behavior.

The scoped rules in `pawl.config.json` encode these boundaries. Root-relative scopes are compiled into the root Biome configuration; do not add nested Biome configs. Revisit each boundary when the corresponding engine gains the missing support. Detailed migration findings are collected for Pawl's post-rollout improvement document.
