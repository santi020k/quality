import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createRequire } from "node:module";
import test from "node:test";

const action = new URL("../packages/action/", import.meta.url);
const loadAction = createRequire(new URL("package.json", action));

test("the Action checks with its pinned TypeScript 7 compiler and bundles with the legacy API", () => {
  const { devDependencies } = loadAction("./package.json");
  const version = execFileSync("pnpm", ["--silent", "run", "check", "--version"], {
    cwd: action,
    encoding: "utf8",
  }).trim();

  assert.match(version, /^Version 7\./);
  assert.equal(devDependencies["typescript-7"], `npm:typescript@${version.slice("Version ".length)}`);
  assert.equal(typeof loadAction("typescript").createSourceFile, "function");
});
