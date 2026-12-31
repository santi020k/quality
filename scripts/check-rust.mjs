import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

// The playground runs the locked debug binary on PRs. Pre-push, manual
// validation and publication still compile the optimized executable.
export function rustTasks(env) {
  const pr = env.GITHUB_ACTIONS === "true" && env.GITHUB_EVENT_NAME === "pull_request";
  return ["run", "check", "test", ...(pr ? [] : ["build"]), "--filter=@quality/cli"];
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const args = rustTasks(process.env);
  console.log("turbo", ...args);
  const child = spawnSync(process.execPath, [fileURLToPath(import.meta.resolve("turbo")), ...args], {
    stdio: "inherit",
  });
  if (child.error) throw child.error;
  process.exitCode = child.status ?? 1;
}
