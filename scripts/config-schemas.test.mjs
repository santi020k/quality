import assert from "node:assert/strict";
import { copyFile, mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";
import Ajv2020 from "ajv/dist/2020.js";
import { publishConfigSchemas } from "../apps/site/scripts/config-schemas.mjs";

test("schema promotion follows the CLI major and keeps the bundled policy unambiguous", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "quality-schema-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const current = join(dir, "quality.schema.json");
  const preview = join(dir, "quality-v6.schema.json");
  const output = pathToFileURL(`${dir}/`);
  await copyFile("apps/site/public/quality.schema.json", current);
  await publishConfigSchemas(output, "5.4.0");
  const ajv = new Ajv2020({ allowUnionTypes: true });
  const before = ajv.compile(JSON.parse(await readFile(current, "utf8")));
  const after = ajv.compile(JSON.parse(await readFile(preview, "utf8")));
  for (const config of [
    { custom: { example: { command: "lint" } } },
    ...["santi020k", "santi020k@1", "npm:@santi020k/way"].map((name) => ({ extends: name })),
  ]) {
    assert.equal(before(config), true, ajv.errorsText(before.errors));
    assert.equal(after(config), false);
  }
  for (const name of ["@santi020k/way", "@santi020k/way@1", "npm:@team/policy"]) {
    assert.equal(after({ extends: name, tasks: { example: { command: "lint", file_mode: "append" } } }), true);
  }
  await publishConfigSchemas(output, "6.0.0-rc.1");
  const schema = JSON.parse(await readFile(current, "utf8"));
  assert.deepEqual(schema, { ...JSON.parse(await readFile(preview, "utf8")), $id: schema.$id });
  assert.equal(Object.hasOwn(schema.$defs, "customTool"), false);
});
