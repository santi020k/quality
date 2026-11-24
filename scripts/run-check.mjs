import { spawnSync } from "node:child_process";

const result = spawnSync(
  "cargo",
  ["run", "--locked", "--quiet", "--package", "quality-cli", "--", "check", ...process.argv.slice(2)],
  {
    stdio: "inherit",
    env: {
      ...process.env,
      QUALITY_CACHE_SALT: JSON.stringify({ inherited: process.env.QUALITY_CACHE_SALT ?? "", node: process.version }),
    },
  },
);

if (result.error) {
  console.error(`Could not start the Quality check: ${result.error.message}`);
  process.exitCode = 1;
} else {
  process.exitCode = result.status ?? 1;
}
