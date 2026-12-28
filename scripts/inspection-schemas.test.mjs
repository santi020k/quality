import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import Ajv2020 from "ajv/dist/2020.js";

test("the CLI's inspection and import reports satisfy their public schemas", (t) => {
  const root = mkdtempSync(join(tmpdir(), "quality-inspection-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  writeFileSync(
    join(root, "package.json"),
    JSON.stringify({ packageManager: "pnpm@10.1.0", scripts: { check: "tsc --noEmit && biome check ." } }),
  );
  const ajv = new Ajv2020({ allErrors: true });
  for (const [name, ...args] of [
    ["hooks-status", "hooks", "status"],
    ["preset-inspection", "preset", "list"],
    ["preset-inspection", "preset", "show", "strict"],
    ["tasks-import", "tasks", "import", "--dry-run"],
  ]) {
    const schema = JSON.parse(
      readFileSync(new URL(`../apps/site/public/quality-${name}.schema.json`, import.meta.url), "utf8"),
    );
    const validate = ajv.getSchema(schema.$id) ?? ajv.compile(schema);
    const result = spawnSync(
      "cargo",
      ["run", "--locked", "--quiet", "--package", "quality", "--", "--root", root, ...args, "--format", "json"],
      { encoding: "utf8" },
    );
    assert.equal(result.status, 0, result.stderr);
    const data = JSON.parse(result.stdout);
    assert.equal(validate(data), true, JSON.stringify(validate.errors));
    assert.equal(validate({ ...data, ok: "true" }), false);
    assert.equal(validate({ ...data, schema_version: 99 }), false);
  }
});
