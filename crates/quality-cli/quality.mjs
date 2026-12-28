#!/usr/bin/env node
// Managed Git hooks prefer node_modules/.bin/quality. Build the current worktree
// even when the last installed release predates its configuration.
import { spawnSync } from "node:child_process";

const result = spawnSync(
  "cargo",
  ["run", "--locked", "--quiet", "--package", "quality", "--", ...process.argv.slice(2)],
  {
    stdio: "inherit",
  },
);
if (result.error) throw result.error;
process.exitCode = result.status ?? 1;
