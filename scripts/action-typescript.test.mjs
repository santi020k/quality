import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createRequire } from "node:module";
import { posix } from "node:path";
import test from "node:test";

const action = new URL("../packages/action/", import.meta.url);
const loadAction = createRequire(new URL("package.json", action));

test("the Action checks with its pinned TypeScript 7 compiler and bundles with the legacy API", () => {
  const { devDependencies, scripts } = loadAction("./package.json");
  const compiler = loadAction("typescript-7/package.json");
  const bin = posix.join("node_modules/typescript-7", compiler.bin.tsc);

  assert.equal(devDependencies["typescript-7"], `npm:typescript@${compiler.version}`);
  assert.match(compiler.version, /^7\./);
  assert.equal(scripts.check, `node ${bin} --noEmit`);

  const version = execFileSync(process.execPath, [bin, "--version"], {
    cwd: action,
    encoding: "utf8",
  }).trim();

  assert.equal(version, `Version ${compiler.version}`);
  const api = loadAction("typescript");
  assert.match(api.version, /^6\./);
  assert.equal(typeof api.createSourceFile, "function");
});
