---
"quality": minor
---

Git hooks now run an installed release that satisfies `.quality-version`, even when an older Quality comes first on `PATH`. A project that pins 5.0.0 no longer fails every commit because 4.x is installed globally. The launcher tries the project's npm install, the per-user cache in `$QUALITY_HOME/versions/<pin>`, and then each `quality` on `PATH`. It skips binaries inside the checkout, a committed `node_modules`, and cached binaries that other users could replace. `quality hooks status` reports launchers written by older releases, `quality hooks install` reports them as `Updated`, and it removes a leftover managed `pre-pull` launcher, which Git never runs. Run `quality hooks install` once with Quality 5 to update existing launchers. See `docs/hook-upgrade.md`.
