import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import test from "node:test";

import Ajv2020 from "ajv/dist/2020.js";

const ajv = new Ajv2020({ allowUnionTypes: true });
for (const name of ["quality.schema.json", "quality-release.schema.json", "quality-commit.schema.json"]) {
  ajv.addSchema(JSON.parse(readFileSync(new URL(`../apps/site/public/${name}`, import.meta.url), "utf8")), name);
}
const validateConfig = ajv.getSchema("quality.schema.json");
const validateReport = ajv.getSchema("quality-release.schema.json");
const validateCommitReport = ajv.getSchema("quality-commit.schema.json");
assert.ok(validateCommitReport);
assert.ok(validateConfig);
assert.ok(validateReport);

const version = { file: "package.json" };

test("compact release settings reject conflicting fields", () => {
  const tag = { name: "v{version}", title: "App {version}", major: true };
  const cargo = { cargo_version: ["Cargo.toml", "alias/Cargo.toml"] };
  const valid = (fields) => validateConfig({ version: 1, release: { packages: { app: { version, ...fields } } } });
  assert.equal(valid({ tag, sync: [cargo] }), true, JSON.stringify(validateConfig.errors));
  for (const fields of [
    { tag, title: "Duplicate" },
    { tag, major_tag: false },
    { tag: { major: true } },
    { tag: { name: "invalid" } },
    { sync: [{ cargo_version: [] }] },
    { sync: [{ ...cargo, pattern: "{version}" }] },
  ]) {
    assert.equal(valid(fields), false, JSON.stringify(fields));
  }
});

test("the configuration schema accepts documented release sections", () => {
  for (const release of [
    { packages: { app: { version } } },
    { workspace: true },
    {
      workspace: { ignore: ["@x/*"], private: true, changelog: false, tag: "{directory}-v{version}" },
      packages: { "@x/a": { tag: false, changelog: "CHANGELOG.md", npm: [] } },
      fixed: [["@x/*"]],
      checks: ["ci.yml"],
    },
    {
      changes: ".changes",
      repository: "owner/name",
      packages: {
        app: {
          version: { file: "apps/web/package.json", pointer: "/version" },
          sync: [
            { file: "Cargo.toml", pattern: '^version = "{version}"$' },
            { file: "README.md", pattern: "v{version}", every: true },
          ],
          paths: ["apps/web", "packages/app"],
          changelog: "CHANGELOG.md",
          tag: "app@{version}",
          title: "App {version}",
          github_release: true,
          major_tag: true,
          latest: true,
          npm: ["packages/app"],
        },
        "@scope/lib": { version: { file: "packages/lib/package.json" } },
      },
      fixed: [["app", "@scope/lib"]],
      linked: [],
      after_version: [{ command: "pnpm", args: ["install", "--lockfile-only"] }],
      before_publish: [{ command: "make" }],
    },
  ]) {
    assert.equal(validateConfig({ version: 1, release }), true, JSON.stringify(validateConfig.errors));
  }
});

test("release and deployment paths accept one level of groups", () => {
  const config = (paths) => ({ release: { packages: { app: { version, paths } } } });
  const deploy = (paths) => ({
    deploy: { shared: paths, ignore: paths, targets: { web: { package: "web", inputs: paths } } },
  });
  for (const make of [config, deploy]) {
    assert.equal(validateConfig(make(["src", ["a", "b"]])), true);
    for (const paths of [[[]], [[""]], [[1]], [[["a"]]]]) {
      assert.equal(validateConfig(make(paths)), false);
    }
  }
});

test("replace_all accepts a file or files and excludes conflicting selectors", () => {
  const valid = (rule) => validateConfig({ release: { packages: { app: { version, sync: [rule] } } } });
  const one = { file: "README.md", replace_all: "v{version}" };
  assert.equal(valid(one), true);
  assert.equal(valid({ files: ["a.md", "b.md"], replace_all: "v{version}" }), true);
  for (const extra of [
    { every: false },
    { pattern: "v{version}" },
    { pointer: "/version" },
    { files: ["a"] },
    { replace_all: "" },
  ]) {
    assert.equal(valid({ ...one, ...extra }), false);
  }
});

test("compact exceptions can inherit a reason only with a base policy", () => {
  for (const base of [{}, { extends: "team" }]) {
    const disabled = { enabled: false, reason: "The workspace runs these tests." };
    assert.equal(validateConfig({ ...base, tasks: { verify: ["make", "test"], "auto-cargo-test": disabled } }), true);
    assert.equal(validateConfig({ ...base, tools: { eslint: disabled } }), true);
    const blank = { enabled: false, reason: "  " };
    assert.equal(validateConfig({ ...base, tasks: { verify: blank } }), false);
    assert.equal(validateConfig({ ...base, tools: { eslint: blank } }), false);
    assert.equal(validateConfig({ ...base, tasks: { verify: "reported" } }), false);
    assert.equal(validateConfig({ ...base, tools: { eslint: "required" } }), true);
    // A preset can supply the exception or its reason, so only a local file must document both.
    const inherited = "extends" in base;
    for (const task of ["off", { enabled: false }, { command: "make", reason: "unused" }]) {
      assert.equal(validateConfig({ ...base, tasks: { verify: task } }), inherited, JSON.stringify(task));
      assert.equal(validateConfig({ ...base, tools: { eslint: task } }), inherited, JSON.stringify(task));
    }
    for (const verify of [[], [true], "make test", false, ["make", 1]]) {
      assert.equal(validateConfig({ ...base, tasks: { verify } }), false);
    }
  }
});

test("check: false, required: false and profile: minimal need a reason", () => {
  const reason = "The repository script runs it.";
  for (const base of [{}, { extends: "team" }]) {
    // With extends, the preset can supply the reason for a local exception.
    const inherited = "extends" in base;
    for (const exception of [{ check: false }, { required: false }, { check: false, required: false }]) {
      assert.equal(validateConfig({ ...base, tools: { eslint: { ...exception, reason } } }), true);
      assert.equal(validateConfig({ ...base, tools: { eslint: exception } }), inherited);
      assert.equal(validateConfig({ ...base, tools: { eslint: { ...exception, reason: " " } } }), false);
    }
    assert.equal(validateConfig({ ...base, tools: { eslint: "reported" } }), inherited);
    const enabled = { enabled: true, check: true, required: true, reason };
    assert.equal(validateConfig({ ...base, tools: { eslint: enabled } }), false);
    const enabledTask = { enabled: true, required: true, reason };
    assert.equal(validateConfig({ ...base, tasks: { e2e: { command: "make", ...enabledTask } } }), false);
    assert.equal(validateConfig({ ...base, tasks: { e2e: { command: "make", required: false, reason } } }), true);
    assert.equal(validateConfig({ ...base, tasks: { e2e: { command: "make", required: false } } }), inherited);
    assert.equal(validateConfig({ ...base, tasks: { e2e: { required: false, reason: " " } } }), false);
    assert.equal(validateConfig({ ...base, profile: "minimal", profile_reason: reason }), true);
    assert.equal(validateConfig({ ...base, profile: "minimal" }), inherited);
    assert.equal(validateConfig({ ...base, profile: "recommended" }), true);
    for (const policy of [
      { profile: "minimal", profile_reason: "  " },
      { profile: "strict", profile_reason: reason },
    ]) {
      assert.equal(validateConfig({ ...base, ...policy }), false, JSON.stringify(policy));
    }
  }
  // Only an inherited profile can make a reason without a local profile valid.
  assert.equal(validateConfig({ profile_reason: reason }), false);
  assert.equal(validateConfig({ extends: "team", profile_reason: reason }), true);
});

test("a null profile is accepted like an omitted one, as the CLI reads it", () => {
  const reason = "The repository script runs it.";
  for (const base of [{}, { extends: "team" }]) {
    assert.equal(validateConfig({ ...base, profile: null }), true, JSON.stringify(validateConfig.errors));
    // A null profile replaces an inherited one, so nothing is left for a reason to document.
    assert.equal(validateConfig({ ...base, profile: null, profile_reason: reason }), false);
  }
  assert.equal(validateConfig({ profile: "default" }), false);
});

test("hook and release steps accept literal argument lists alongside named commands", () => {
  const named = { name: "Build", run: ["make", "build"] };
  for (const step of [["make"], ["pnpm", "run", "verify", "true", ""]]) {
    const config = {
      hooks: { "pre-push": [step, named], "pre-commit": { steps: [step] } },
      release: { packages: { app: { version } }, after_version: [step], before_publish: [step] },
    };
    assert.equal(validateConfig(config), true, JSON.stringify(validateConfig.errors));
  }
  for (const step of [[], ["make", false], ["pnpm", 1], "make build"]) {
    assert.equal(validateConfig({ hooks: { "pre-push": [step] } }), false);
    assert.equal(validateConfig({ release: { packages: { app: { version } }, after_version: [step] } }), false);
  }
});

test("the configuration schema rejects invalid release sections", () => {
  for (const release of [
    {},
    { packages: {} },
    { packages: { app: {} } },
    { packages: { app: { version, tag: "release" } } },
    { packages: { app: { version, tag: "v {version}" } } },
    { packages: { app: { version, tag: "{version}-{version}" } } },
    { packages: { app: { version, title: "App" } } },
    { packages: { app: { version, unknown: true } } },
    { packages: { app: { version: { file: "a.json", pointer: "version" } } } },
    { packages: { app: { version: { file: "a.json", pointer: "/version", pattern: "(a)" } } } },
    { packages: { app: { version: { file: "a.json", every: true } } } },
    { packages: { app: { version } }, after_version: ["pnpm install"] },
    { packages: { app: { version } }, repository: "name" },
    { workspace: false },
    { workspace: false, packages: { app: {} } },
    { workspace: true, packages: { app: { tag: false, title: "App {version}" } } },
    { workspace: { unknown: true } },
    { workspace: { tag: "{other}@{version}" } },
    { workspace: true, packages: { app: { tag: true } } },
    { workspace: true, checks: ["../ci.yml"] },
  ]) {
    assert.equal(validateConfig({ version: 1, release }), false, JSON.stringify(release));
  }
});

// The reports come from the CLI, so the schema cannot drift from its output.
for (const command of ["check", "status"]) {
  test(`the report schema describes release ${command}`, () => {
    const result = spawnSync(
      "cargo",
      ["run", "--locked", "--quiet", "--package", "quality", "--", "release", command, "--format", "json"],
      { encoding: "utf8" },
    );
    const report = JSON.parse(result.stdout);
    assert.equal(validateReport(report), true, JSON.stringify(validateReport.errors));
    assert.equal(validateReport({ ...report, unknown: true }), false);
  });
}

test("the report schema describes a publish plan", () => {
  const report = {
    schema_version: 2,
    ok: true,
    repository: "owner/name",
    commit: "a".repeat(40),
    dry_run: true,
    published: true,
    packages: [
      {
        name: "app",
        version: "1.0.0",
        prerelease: false,
        tag: "v1.0.0",
        state: "absent",
        npm: [{ name: "app", directory: "packages/app", published: false, tag: null, new: true }],
        publish: true,
      },
    ],
    waiting: [{ name: "next", version: "0.0.0", reason: "it is still at 0.0.0" }],
  };
  assert.equal(validateReport(report), true, JSON.stringify(validateReport.errors));
  assert.equal(validateReport({ ...report, ok: false }), false);
  const { ok, ...withoutOk } = report;
  assert.equal(ok, true);
  assert.equal(validateReport(withoutOk), false);
  report.packages[0].state = "unknown";
  assert.equal(validateReport(report), false);
});

test("release check reports keep ok equal to passed", () => {
  const report = { schema_version: 2, ok: true, passed: true, packages: [], findings: [] };
  assert.equal(validateReport(report), true, JSON.stringify(validateReport.errors));
  assert.equal(validateReport({ ...report, ok: false }), false);
  assert.equal(validateReport({ ...report, passed: false }), false);
});

test("the configuration schema accepts commit message rules", () => {
  for (const rules of [{}, { "header-max-length": [0] }, { "type-enum": [2, "always", ["feat", "fix"]] }]) {
    assert.equal(validateConfig({ version: 1, commit: { rules } }), true, JSON.stringify(validateConfig.errors));
  }
  for (const commit of [
    { types: ["feat"] },
    { rules: { "type-enum": "feat" } },
    { rules: { "type-enum": [3] } },
    { rules: { "type-enum": [2, "sometimes", []] } },
  ]) {
    assert.equal(validateConfig({ version: 1, commit }), false, JSON.stringify(commit));
  }
});

test("the report schema describes commit check", () => {
  for (const source of [
    ["--message", "Not conventional"],
    ["--since", "HEAD"],
  ]) {
    const result = spawnSync(
      "cargo",
      ["run", "--locked", "--quiet", "--package", "quality", "--", "commit", "check", ...source, "--format", "json"],
      { encoding: "utf8" },
    );
    const report = JSON.parse(result.stdout);
    assert.equal(validateCommitReport(report), true, JSON.stringify(validateCommitReport.errors));
    assert.equal(validateCommitReport({ ...report, unknown: true }), false);
  }
});
