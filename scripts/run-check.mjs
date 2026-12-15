import { spawnSync } from "node:child_process";

const { QUALITY_CHECK_REPORT: report, QUALITY_CHECK_FAIL_FAST: failFast, ...environment } = process.env;
const args = process.argv.slice(2);
if (failFast === "true" && !args.includes("--fail-fast")) args.push("--fail-fast");
if (report && !args.some((arg) => arg === "--report" || arg.startsWith("--report="))) {
  args.push("--report", report);
}
const result = spawnSync("cargo", ["run", "--locked", "--quiet", "--package", "quality-cli", "--", "check", ...args], {
  stdio: "inherit",
  env: {
    ...environment,
    QUALITY_CACHE_SALT: JSON.stringify({ inherited: process.env.QUALITY_CACHE_SALT ?? "", node: process.version }),
  },
});

if (result.error) {
  console.error(`Could not start the Quality check: ${result.error.message}`);
  process.exitCode = 1;
} else {
  process.exitCode = result.status ?? 1;
}
