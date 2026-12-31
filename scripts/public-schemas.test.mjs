import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import Ajv2020 from "ajv/dist/2020.js";
import { parse } from "yaml";

const repository = fileURLToPath(new URL("../", import.meta.url));
const names = {
  ciPlan: "quality-ci-plan.schema.json",
  checkPlan: "quality-check-plan.schema.json",
  commit: "quality-commit.schema.json",
  deployHistory: "quality-deploy-history.schema.json",
  doctor: "quality-doctor.schema.json",
  flaky: "quality-flaky.schema.json",
  localCi: "quality-local-ci.schema.json",
  migrate: "quality-migrate.schema.json",
  readiness: "quality-readiness.schema.json",
  release: "quality-release.schema.json",
  report: "quality-report.schema.json",
  repositories: "quality-repositories.schema.json",
  stack: "quality-stack.schema.json",
  taskPresets: "quality-task-presets.schema.json",
};
const ajv = new Ajv2020({ allErrors: true, allowUnionTypes: true, strict: true });
const validators = Object.fromEntries(
  Object.entries(names).map(([kind, filename]) => {
    const schema = JSON.parse(readFileSync(join(repository, "apps/site/public", filename), "utf8"));
    assert.equal(schema.$id, `https://quality.santi020k.com/${filename}`, `${filename}: $id`);
    return [kind, ajv.compile(schema)];
  }),
);

function valid(kind, value) {
  assert.equal(validators[kind](value), true, `${kind}: ${JSON.stringify(validators[kind].errors)}`);
}

function invalid(kind, value, description) {
  assert.equal(validators[kind](value), false, `${kind}: ${description}`);
}

/** Every outcome-bearing report requires its own schema version and a boolean ok, and rejects extras. */
function contract(kind, fixture) {
  valid(kind, fixture);
  invalid(kind, { ...fixture, schema_version: fixture.schema_version === 1 ? 2 : 1 }, "schema version");
  invalid(kind, { ...fixture, unexpected: true }, "unknown property");
  invalid(kind, { ...fixture, ok: "true" }, "ok must be a boolean");
  const withoutOk = structuredClone(fixture);
  delete withoutOk.ok;
  invalid(kind, withoutOk, "missing ok");
}

const commit = "a".repeat(40);

const readiness = {
  schema_version: 1,
  ok: false,
  workflows: {
    ".github/workflows/ci.yml": {
      schema_version: 1,
      command: "ci_diagnose",
      ok: false,
      revision: commit,
      evidence: { revision: commit, created_at: "2026-12-27T10:00:00Z", workflow: "CI", run_id: "1" },
      findings: [
        {
          code: "job-failed",
          severity: "error",
          subject: "Test",
          message: "Test failed.",
          reproduce: ["pnpm", "test"],
        },
      ],
      diagnosis: {
        upstream: [
          {
            name: "Test",
            status: "failure",
            failing_step: "Run tests",
            required: true,
            hosted_only: false,
            blocked_by: [],
            reproduce: ["pnpm", "test"],
          },
        ],
        downstream: [{ name: "Deploy", status: "skipped", required: true, hosted_only: true, blocked_by: ["Test"] }],
      },
    },
  },
};

const finding = {
  revision: commit,
  environment: "linux",
  suite: "unit",
  test: "parses",
  passed: 1,
  failed: 1,
  not_counted: 0,
  failure_rate: 0.5,
  classification: "unclassified",
  causes: { assertion: 0, timeout: 0, resource_contention: 0, unclassified: 1 },
  evidence: [
    { attempt: "1", status: "failed", duration_ms: 120 },
    { attempt: "2", status: "passed" },
  ],
};
const flaky = {
  schema_version: 1,
  ok: false,
  passed: false,
  counts: {
    samples: 2,
    duplicates: 0,
    results: 2,
    tests: 1,
    passed: 1,
    failed: 1,
    skipped: 0,
    cancelled: 0,
    infra_error: 0,
    flaky: 1,
    failures: 0,
    regressions: 0,
    infrastructure: 0,
    causes: { assertion: 0, timeout: 0, resource_contention: 0, unclassified: 1 },
  },
  flaky: [finding],
  failures: [],
  regressions: [],
  infrastructure: [],
};

const deployHistory = {
  schema_version: 1,
  ok: true,
  phases: [
    {
      repository: "owner/name",
      target: "web",
      phase: "build",
      cache: "miss",
      passed: 2,
      skipped: 0,
      failed: 0,
      retried_samples: 0,
      median_ms: 15,
      p95_ms: 20,
      trend: null,
    },
  ],
  repeated_work: [{ repository: "owner/name", revision: commit, phase: "build", workflows: ["ci.yml", "deploy.yml"] }],
};

const migrate = {
  schema_version: 1,
  ok: false,
  dry_run: true,
  written: [],
  target_major: 6,
  ready: false,
  findings: [
    { area: "pin", status: "ready", message: "Pinned." },
    { area: "cli", status: "action", message: "Uses --report.", fix: "Use --sarif." },
  ],
};

const suggestion = { kind: "task", location: "tasks.pawl", preset: "pawl", overrides: [] };
const taskPresets = {
  schema_version: 1,
  ok: true,
  adopted: [{ kind: "hook-step", location: "hooks.pre-push.steps[1]", preset: "quality" }],
  suggestions: [suggestion],
  applied: null,
  skipped: null,
};

const checkPlan = {
  schema_version: 1,
  ok: true,
  base: commit,
  selected: ["eslint"],
  skipped: ["tsc"],
  checks: [
    {
      id: "eslint",
      name: "ESLint",
      command: "eslint",
      args: ["."],
      working_directory: ".",
      requires_files: ["dist/index.js"],
      missing_files: ["dist/index.js"],
      required: true,
    },
  ],
};

test("new public schemas accept complete fixtures and enforce the outcome contract", () => {
  contract("readiness", readiness);
  contract("flaky", flaky);
  contract("deployHistory", deployHistory);
  const outcomes = {
    passed: 1,
    "no-op": 0,
    "publish-failed": 1,
    "verification-failed": 0,
    "metadata-failed": 0,
    failed: 0,
    cancelled: 0,
  };
  const hostedRun = {
    repository: "owner/name",
    workflow: "deploy.yml",
    target: "web",
    runs: 1,
    attempts: 2,
    first_attempt_passed: 0,
    eventually_passed: 1,
    retried_runs: 1,
    no_op_runs: 0,
    outcomes,
    median_attempt_ms: 5000,
    median_time_to_pass_ms: 30000,
  };
  const hostedAttempt = {
    repository: "owner/name",
    workflow: "deploy.yml",
    target: "web",
    run_id: 1,
    attempt: 1,
    revision: commit,
    outcome: "publish-failed",
    failed_phase: "publish",
    duration_ms: 4000,
  };
  contract("deployHistory", { ...deployHistory, runs: [hostedRun], attempts: [hostedAttempt] });
  invalid("deployHistory", { ...deployHistory, attempts: [{ ...hostedAttempt, outcome: "flaky" }] }, "unknown outcome");
  contract("migrate", migrate);
  invalid("migrate", { ...migrate, target_major: 5 }, "wrong migration target");
  contract("taskPresets", taskPresets);
  valid("taskPresets", { ...taskPresets, applied: [suggestion], skipped: [] });
  contract("checkPlan", checkPlan);
});

test("ok agrees with each report's own verdict", () => {
  invalid("flaky", { ...flaky, ok: true }, "ok differs from passed");
  invalid("migrate", { ...migrate, ok: true }, "ok differs from ready");
  invalid("migrate", { ...migrate, ok: true, ready: true }, "ready with a blocking finding");
  valid("migrate", { ...migrate, ok: true, ready: true, findings: [migrate.findings[0]] });
  invalid("migrate", { ...migrate, findings: [migrate.findings[0]] }, "not ready without a blocking finding");
  invalid("checkPlan", { ...checkPlan, ok: false }, "a plan always succeeds");
  invalid("deployHistory", { ...deployHistory, ok: false }, "timing summaries always succeed");
  invalid("taskPresets", { ...taskPresets, ok: false }, "suggestions never fail");
  const unknownCode = structuredClone(readiness);
  unknownCode.workflows[".github/workflows/ci.yml"].findings[0].code = "unknown";
  invalid("readiness", unknownCode, "unknown finding code");
  const localCi = {
    schema_version: 2,
    ok: true,
    hook: "pre-push",
    started_at_unix_ms: 1,
    duration_ms: 2,
    status: "passed",
    steps: [],
  };
  contract("localCi", localCi);
  valid("localCi", { ...localCi, ok: false, status: "skipped" });
  invalid("localCi", { ...localCi, ok: false }, "ok differs from a passed run");
  invalid("localCi", { ...localCi, status: "failed" }, "ok differs from a failed run");
});

test("existing reports require ok", () => {
  for (const [kind, value] of Object.entries({
    ciPlan: {
      schema_version: 2,
      ok: true,
      hook: "pre-push",
      local_steps: [],
      workflow_steps: [],
      summary: { local_steps: 0, covered: 0, github_only: 0, uncovered: 0 },
    },
    commit: { schema_version: 2, ok: true, passed: true, messages: [] },
    doctor: { schema_version: 2, ok: true, root: "/repo", config: "quality.yml", tools: [] },
    report: {
      schema_version: 2,
      ok: true,
      results: [],
      suppressed: 0,
      summary: {
        tools: 0,
        passed: 0,
        failed: 0,
        missing: 0,
        diagnostics: 0,
        errors: 0,
        warnings: 0,
        info: 0,
        files: [],
        rules: {},
      },
    },
    repositories: {
      schema_version: 2,
      ok: true,
      parent: "/repos",
      repositories: [],
      summary: {
        total: 0,
        with_improvements: 0,
        configured: 0,
        needs_configuration: 0,
        invalid: 0,
        missing_toolchains: 0,
        created: 0,
      },
    },
    stack: {
      schema_version: 2,
      ok: true,
      quality_version: "5.0.0",
      root: "/repo",
      passed: true,
      tools: [],
      summary: { ready: 0, missing: 0, unknown: 0, needs_attention: 0 },
    },
  })) {
    contract(kind, value);
  }
  invalid("release", { schema_version: 2, changes: [], releases: [], prepared: [], missing: [] }, "status without ok");
  valid("release", { schema_version: 2, ok: true, changes: [], releases: [], prepared: [], missing: [] });
});

// The reports come from the CLI, so the schemas cannot drift from its output.
test("CLI JSON reports conform to their public schemas", () => {
  const root = mkdtempSync(join(tmpdir(), "quality-public-schemas-"));
  const excluded = new Set([
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
  ]);
  const environment = Object.fromEntries(Object.entries(process.env).filter(([key]) => !excluded.has(key)));
  function quality(...args) {
    const output = spawnSync(
      "cargo",
      ["run", "--locked", "--quiet", "--package", "quality", "--", "--root", root, ...args, "--format", "json"],
      { cwd: repository, encoding: "utf8", env: environment, maxBuffer: 16 * 1024 * 1024 },
    );
    assert.ok(
      output.status === 0 || output.status === 1,
      `${args.join(" ")}: ${output.error?.message ?? output.stderr}`,
    );
    /** @type {unknown} */
    const report = JSON.parse(output.stdout);
    assert.ok(report !== null && typeof report === "object" && !Array.isArray(report));
    return { report: Object.fromEntries(Object.entries(report)), status: output.status };
  }
  function conforms(kind, ...args) {
    const { report, status } = quality(...args);
    valid(kind, report);
    if ("ok" in report) {
      assert.equal(report.ok, status === 0, `${args.join(" ")}: ok must match the exit status`);
    }
    return report;
  }
  try {
    writeFileSync(join(root, "quality.yml"), "version: 1\n");
    writeFileSync(
      join(root, "package.json"),
      JSON.stringify({ scripts: { lint: "quality check --report lint.sarif" } }),
    );
    conforms("doctor", "doctor");
    conforms("report", "check");
    conforms("checkPlan", "check", "--dry-run");
    conforms("taskPresets", "tasks", "presets");
    const config = join(root, "quality.yml");
    const legacy = "version: 1\nextends: santi020k@1 # shared\ncustom:\n  example:\n    command: ./lint\n";
    writeFileSync(config, legacy);
    const migration = conforms("migrate", "migrate");
    assert.equal(migration.dry_run, true);
    assert.equal(migration.target_major, 6);
    assert.equal(migration.ok, false);
    assert.ok(migration.findings.some(({ area, status }) => area === "custom" && status === "action"));
    assert.ok(!migration.findings.some(({ area }) => area === "severity"));
    assert.equal(readFileSync(config, "utf8"), legacy);
    writeFileSync(join(root, "package.json"), "{}");
    const converted = conforms("migrate", "migrate", "--write");
    assert.equal(converted.ok, true);
    assert.equal(converted.written.length, 2);
    const yaml = readFileSync(config, "utf8");
    assert.deepEqual(parse(yaml), {
      version: 1,
      extends: "@santi020k/way@1",
      tasks: { example: { command: "./lint", file_mode: "append" } },
    });
    assert.match(yaml, /# shared/u);
    assert.deepEqual(conforms("migrate", "migrate", "--write").written, []);
    assert.equal(readFileSync(config, "utf8"), yaml);
    assert.equal(conforms("migrate", "migrate").ok, true);
    const history = [
      { revision: commit, environment: "linux", suite: "unit", test: "parses", attempt: "1", status: "failed" },
      { revision: commit, environment: "linux", suite: "unit", test: "parses", attempt: "2", status: "passed" },
    ];
    writeFileSync(join(root, "history.json"), JSON.stringify(history));
    assert.equal(conforms("flaky", "ci", "flaky", "--history", "history.json").ok, false);
    writeFileSync(join(root, "history.json"), JSON.stringify(history.slice(1)));
    assert.equal(conforms("flaky", "ci", "flaky", "--history", "history.json").ok, true);
    const timings = [1, 2, 3].map((duration_ms) =>
      JSON.stringify({ phase: "build", duration_ms, repository: "owner/name", revision: commit, workflow: "ci.yml" }),
    );
    writeFileSync(join(root, "timings.jsonl"), `${timings.join("\n")}\n`);
    conforms("deployHistory", "deploy", "history", "timings.jsonl");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
