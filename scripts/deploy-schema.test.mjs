import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

import Ajv2020 from "ajv/dist/2020.js";

const ajv = new Ajv2020({ allowUnionTypes: true });
for (const name of ["quality.schema.json", "quality-deploy.schema.json"]) {
  ajv.addSchema(JSON.parse(readFileSync(new URL(`../apps/site/public/${name}`, import.meta.url), "utf8")), name);
}
const validateConfig = ajv.getSchema("quality.schema.json");
const validatePlan = ajv.getSchema("quality-deploy.schema.json");
assert.ok(validateConfig);
assert.ok(validatePlan);

const check = { revision_url: "https://example.com/release.json" };
const revision_url = check.revision_url;
const steps = [{ command: "wrangler", args: ["deploy"] }];

test("the configuration schema accepts documented deploy sections", () => {
  for (const deploy of [
    { targets: { web: { package: "@app/web" } } },
    { targets: { docs: { inputs: ["manual"], steps } } },
    { targets: { docs: { inputs: ["manual"], steps: [["wrangler", "deploy"]] } } },
    { targets: { web: { package: "a", check: { urls: ["https://example.com/"] } } } },
    { targets: { web: { package: "a", check, revision_file: "dist/release.json" } } },
    { targets: { web: { package: "a", check, external_revision: true } } },
    { targets: { web: { package: "a", revision_file: "dist/release.json", steps } } },
    { targets: { web: { package: "a", revision_file: "dist/release.json", revision_before_step: 1, steps } } },
    { targets: { web: { package: "a", worker: "apps/web" } } },
    { targets: { web: { package: "a", worker: true } } },
    { targets: { web: { package: "a", open_next: "apps/web" } } },
    { targets: { web: { package: "a", open_next: true } } },
    { targets: { docs: { inputs: ["manual"], worker: true } } },
    {
      targets: { web: { package: "a", revision_url, check: ["/", "/docs/?a=1"], revision_file: "dist/release.json" } },
    },
    { targets: { web: { package: "a", revision_url, revision_file: "dist/release.json" } } },
    { targets: { web: { package: "a", check: { origin: "https://example.com", urls: ["/"] } } } },
    { targets: { web: { package: "a", revision_url, external_revision: true } } },
    { targets: { web: { package: "a", revision_url: "https://example.com/", check: ["/"], external_revision: true } } },
    {
      shared: ["brand"],
      ignore: ["**/*.test.ts"],
      targets: {
        api: {
          package: "@app/api",
          build: false,
          steps: [{ name: "Upload", ...steps[0], working_directory: "apps/api" }],
        },
        web: { package: "@app/web", inputs: ["content/**"], after: ["api"], build: "bundle" },
      },
    },
  ]) {
    assert.equal(validateConfig({ version: 1, deploy }), true, JSON.stringify(validateConfig.errors));
  }
});

test("the configuration schema rejects invalid deploy sections", () => {
  for (const deploy of [
    {},
    { targets: {} },
    { targets: { web: {} } },
    { targets: { docs: { inputs: ["manual"] } } },
    { targets: { any: { package: "a" } } },
    { targets: { Web: { package: "a" } } },
    { targets: { web: { package: "a", build: "a#build" } } },
    { targets: { web: { package: "a", steps: ["wrangler deploy"] } } },
    { targets: { web: { package: "a", check: {} } } },
    { targets: { web: { package: "a", check } } },
    { targets: { web: { package: "a", check, external_revision: false } } },
    { targets: { web: { package: "a", external_revision: true } } },
    { targets: { web: { package: "a", check, external_revision: true, revision_file: "dist/release.json" } } },
    { targets: { web: { package: "a", check, external_revision: true, revision_before_step: 2 } } },
    { targets: { web: { package: "a", check: { urls: ["http://example.com/"] } } } },
    { targets: { web: { package: "a", unknown: true } } },
    { targets: { web: { package: "a", revision_file: "dist/release.txt" } } },
    { targets: { web: { package: "a", revision_before_step: 1 } } },
    ...["worker", "open_next"].flatMap((mode) =>
      [false, "", 1, null, ["apps/web"], { directory: "apps/web" }].map((value) => ({
        targets: { web: { package: "a", [mode]: value } },
      })),
    ),
    { targets: { web: { package: "a", worker: true, steps } } },
    { targets: { web: { package: "a", open_next: true, steps } } },
    { targets: { web: { package: "a", worker: true, open_next: true } } },
    { targets: { web: { package: "a", worker: "apps/web", open_next: true } } },
    // The target-level revision_url needs the same marker settings as the long form.
    { targets: { web: { package: "a", revision_url } } },
    { targets: { web: { package: "a", revision_url, check: ["/"] } } },
    { targets: { web: { package: "a", revision_url, external_revision: true, revision_file: "dist/release.json" } } },
    // Mixed and malformed shorthand.
    { targets: { web: { package: "a", check: ["/"], revision_file: "dist/release.json" } } },
    { targets: { web: { package: "a", revision_url, check, revision_file: "dist/release.json" } } },
    {
      targets: {
        web: {
          package: "a",
          revision_url,
          check: { urls: ["https://example.com/"] },
          revision_file: "dist/release.json",
        },
      },
    },
    { targets: { web: { package: "a", revision_url, check: [], revision_file: "dist/release.json" } } },
    ...["//other.host", "https://example.com/", "relative", "/\\x", "/a b", 1].map((path) => ({
      targets: { web: { package: "a", revision_url, check: [path], revision_file: "dist/release.json" } },
    })),
    ...[
      "http://example.com/release.json",
      "https://example.com",
      "https://example.com@other.host/release.json",
      "https://example.com:8443/release.json",
      "https://example.com//release.json",
      "/release.json",
    ].map((url) => ({ targets: { web: { package: "a", revision_url: url, revision_file: "dist/release.json" } } })),
  ]) {
    assert.equal(validateConfig({ version: 1, deploy }), false, JSON.stringify(deploy));
  }
});

// The plan comes from the CLI, so the schema cannot drift from its output.
test("the plan schema describes quality deploy plan", () => {
  const root = mkdtempSync(join(tmpdir(), "quality-deploy-"));
  const run = (command, args) => {
    const result = spawnSync(command, args, { encoding: "utf8" });
    assert.equal(result.status, 0, result.stderr);
    return result.stdout;
  };
  const git = (...args) =>
    run("git", ["-C", root, "-c", "user.name=Test", "-c", "user.email=test@example.com", ...args]);
  const commit = (message) => {
    git("add", "--all");
    git("-c", "commit.gpgsign=false", "-c", "core.hooksPath=", "commit", "--quiet", "--message", message);
  };
  const quality = ["run", "--locked", "--quiet", "--package", "quality", "--", "--root", root];
  const plan = (...args) => run("cargo", [...quality, "deploy", "plan", "--format", "json", ...args]);
  try {
    git("init", "--quiet");
    const config = { version: 1, deploy: { targets: { docs: { inputs: ["manual"], steps } } } };
    writeFileSync(join(root, "quality.yml"), JSON.stringify(config));
    commit("Start");
    writeFileSync(join(root, "manual"), "changed");
    writeFileSync(join(root, "README.md"), "changed");
    config.deploy.targets.docs.steps = [{ command: "true" }];
    writeFileSync(join(root, "quality.yml"), JSON.stringify(config));
    commit("Change");

    const changed = JSON.parse(plan("--base", "HEAD~1"));
    assert.equal(validatePlan(changed), true, JSON.stringify(validatePlan.errors));
    assert.deepEqual(changed.targets[0].causes, [{ kind: "input", path: "manual" }, { kind: "settings" }]);
    assert.deepEqual(changed.unused, ["README.md"]);
    assert.equal(validatePlan(JSON.parse(plan("--force"))), true, JSON.stringify(validatePlan.errors));
    assert.equal(validatePlan({ ...changed, unknown: true }), false);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
