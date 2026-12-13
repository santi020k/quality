import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join, resolve } from "node:path";
import test from "node:test";

const script = resolve(import.meta.dirname, "run-check.mjs");

test("the canonical check preserves arguments, upstream salt and a failing CLI exit", (t) => {
  const root = mkdtempSync(join(tmpdir(), "quality-check-runtime-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const output = join(root, "invocation.json");
  writeFileSync(
    join(root, "cargo"),
    `#!/usr/bin/env node
const fs = require("node:fs");
fs.writeFileSync(process.env.CHECK_TEST_OUTPUT, JSON.stringify({ args: process.argv.slice(2), salt: JSON.parse(process.env.QUALITY_CACHE_SALT) }));
process.exitCode = 7;
`,
    { mode: 0o755 },
  );
  const destination = join(root, "review findings.sarif");
  for (const { report, extra, expected, failFast = "false" } of [
    { report: "", extra: [], expected: [] },
    { report: "", extra: [], expected: ["--fail-fast"], failFast: "true" },
    { report: "", extra: ["--fail-fast"], expected: ["--fail-fast"], failFast: "true" },
    { report: destination, extra: [], expected: ["--report", destination] },
    { report: destination, extra: ["--report", "explicit.sarif"], expected: ["--report", "explicit.sarif"] },
    { report: destination, extra: ["--report=explicit.sarif"], expected: ["--report=explicit.sarif"] },
  ]) {
    const args = ["--only", "pawl", "--format", "json"];
    const result = spawnSync(process.execPath, [script, ...args, ...extra], {
      cwd: root,
      env: {
        ...process.env,
        PATH: `${root}${delimiter}${process.env.PATH ?? ""}`,
        CHECK_TEST_OUTPUT: output,
        QUALITY_CACHE_SALT: "upstream-runtime",
        QUALITY_CHECK_REPORT: report,
        QUALITY_CHECK_FAIL_FAST: failFast,
      },
      encoding: "utf8",
    });
    assert.equal(result.status, 7, result.stderr);
    assert.deepEqual(JSON.parse(readFileSync(output, "utf8")), {
      args: ["run", "--locked", "--quiet", "--package", "quality-cli", "--", "check", ...args, ...expected],
      salt: { inherited: "upstream-runtime", node: process.version },
    });
  }
});

test("the canonical check fails clearly when Cargo cannot start", () => {
  const result = spawnSync(process.execPath, [script], {
    env: { ...process.env, PATH: "" },
    encoding: "utf8",
  });
  assert.equal(result.status, 1);
  assert.match(result.stderr, /Could not start the Quality check:.*ENOENT/);
});
