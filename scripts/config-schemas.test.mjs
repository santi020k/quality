import assert from "node:assert/strict";
import test from "node:test";
import Ajv2020 from "ajv/dist/2020.js";
import schema from "../apps/site/public/quality.schema.json" with { type: "json" };

const ajv = new Ajv2020({ allowUnionTypes: true });
const validate = ajv.compile(schema);

test("the Quality 6 schema rejects removed sections and bundled aliases", () => {
  for (const config of [
    { custom: {} },
    { custom: { example: { command: "lint" } } },
    ...["santi020k", "santi020k@1", "npm:@santi020k/way"].map((name) => ({ extends: name })),
  ]) {
    assert.equal(validate(config), false, JSON.stringify(config));
  }
  assert.equal(Object.hasOwn(schema.$defs, "customTool"), false);
});

test("the Quality 6 schema accepts migrated tasks, Way pins and other installed policies", () => {
  for (const name of ["@santi020k/way", "@santi020k/way@1", "npm:@team/policy"]) {
    const config = { extends: name, tasks: { example: { command: "lint", args: ["scan"], file_mode: "append" } } };
    assert.equal(validate(config), true, ajv.errorsText(validate.errors));
  }
});

test("hook step inputs follow the CLI's repository-relative input rules", () => {
  const withInput = (input) => ({ hooks: { "pre-commit": [{ command: "lint", inputs: [input] }] } });
  for (const input of [
    "..",
    "../outside",
    "src/../../outside",
    "src/..",
    "./../outside",
    "src\\..\\outside",
    "/etc/passwd",
    "C:\\outside",
    "D:/outside",
    "\\outside",
    ":(glob)src",
    "!src",
    "-src",
    "",
    "   ",
    "src\nother",
    "src\rother",
    "src\u0000other",
  ]) {
    assert.equal(validate(withInput(input)), false, JSON.stringify(input));
  }
  for (const input of ["src", "src/**/*.ts", "file..txt", "src/..hidden", "src/name..", "...", "a/.../b", ".config"]) {
    assert.equal(validate(withInput(input)), true, `${JSON.stringify(input)}: ${ajv.errorsText(validate.errors)}`);
  }
});
