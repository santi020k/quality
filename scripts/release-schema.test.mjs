import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import Ajv2020 from "ajv/dist/2020.js";

const ajv = new Ajv2020();
for (const name of ["quality.schema.json", "quality-release.schema.json"]) {
  ajv.addSchema(JSON.parse(readFileSync(new URL(`../apps/site/public/${name}`, import.meta.url), "utf8")), name);
}
const validateConfig = ajv.getSchema("quality.schema.json");
const validateReport = ajv.getSchema("quality-release.schema.json");
assert.ok(validateConfig);
assert.ok(validateReport);

test("the configuration schema accepts documented release sections", () => {
  for (const release of [
    { version: { file: "package.json" } },
    {
      version: { file: "apps/web/package.json", pointer: "/version" },
      sync: [{ file: "Cargo.toml", pattern: '^version = "([^"]+)"$' }],
      tag: "app@{version}",
      changelog: "CHANGELOG.md",
      require_consumed_changesets: true,
    },
  ]) {
    assert.equal(validateConfig({ version: 1, release }), true, JSON.stringify(validateConfig.errors));
  }
});

test("the configuration schema rejects invalid release sections", () => {
  const version = { file: "package.json" };
  for (const release of [
    {},
    { version, tag: "release" },
    { version, tag: "v {version}" },
    { version, tag: "{version}-{version}" },
    { version, unknown: true },
    { version: { file: "a.json", pointer: "version" } },
    { version: { file: "a.json", pointer: "/version", pattern: "(a)" } },
  ]) {
    assert.equal(validateConfig({ version: 1, release }), false, JSON.stringify(release));
  }
});

test("the report schema covers each finding", () => {
  const report = {
    schema_version: 1,
    version: "1.0.0",
    tag: "v1.0.0",
    prerelease: false,
    passed: false,
    findings: [{ rule: "version-mismatch", file: "Cargo.toml", message: "version is `0.9.0`" }],
  };
  assert.equal(validateReport(report), true, JSON.stringify(validateReport.errors));
  assert.equal(validateReport({ ...report, findings: [{ rule: "unknown", file: "a", message: "b" }] }), false);
});
