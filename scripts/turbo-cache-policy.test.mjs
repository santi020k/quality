import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, truncateSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import {
  checkTurboConfig,
  checkWorkflow,
  inspectProject,
  inspectWorkspace,
  main,
  parseDuration,
  parseJsonc,
  parseSize,
  summarizeRuns,
} from "./turbo-cache-policy.mjs";

const compliant = { cacheMaxAge: "7d", cacheMaxSize: "1GB", tasks: { build: { outputs: ["dist/**"] } } };
const codes = (findings) => findings.map((f) => `${f.severity}:${f.code}`).sort();

function fixture(t, files = {}) {
  const root = mkdtempSync(join(tmpdir(), "turbo-cache-policy-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  for (const [path, content] of Object.entries(files)) {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), typeof content === "string" ? content : JSON.stringify(content));
  }
  return root;
}

test("parses Turbo durations, sizes and JSONC", () => {
  assert.equal(parseDuration("7d"), 604_800_000);
  assert.equal(parseDuration("1w"), 604_800_000);
  assert.equal(parseDuration("0"), 0);
  assert.equal(parseDuration("7"), null);
  assert.equal(parseSize("250MB"), 250 * 1024 * 1024);
  assert.equal(parseSize("1.5gb"), 1.5 * 1024 ** 3);
  assert.equal(parseSize("lots"), null);
  assert.deepEqual(parseJsonc('{\n  // note\n  "a": "http://x", /* b */ "b": [1,],\n}'), { a: "http://x", b: [1] });
});

test("accepts a compliant configuration, including the global block", () => {
  assert.deepEqual(checkTurboConfig(compliant), []);
  assert.deepEqual(checkTurboConfig({ global: { cacheMaxAge: "1w", cacheMaxSize: "3GB" }, tasks: {} }), []);
});

test("reports age and size limits with the right severity", () => {
  assert.deepEqual(codes(checkTurboConfig({})), ["error:cache-max-age-missing", "error:cache-max-size-missing"]);
  assert.deepEqual(codes(checkTurboConfig({ cacheMaxAge: "0", cacheMaxSize: "0" })), [
    "error:cache-max-age-missing",
    "error:cache-max-size-missing",
  ]);
  assert.deepEqual(codes(checkTurboConfig({ cacheMaxAge: "14d", cacheMaxSize: "10GB" })), [
    "error:cache-max-age-too-long",
    "error:cache-max-size-too-large",
  ]);
  const nonstandard = checkTurboConfig({ cacheMaxAge: "3d", cacheMaxSize: "700MB" });
  assert.deepEqual(codes(nonstandard), ["warning:cache-max-age-nonstandard", "warning:cache-max-size-nonstandard"]);
  assert.match(nonstandard[1].message, /use 1GB/);
});

test("flags cached side-effect tasks without matching similar words", () => {
  const findings = checkTurboConfig({
    ...compliant,
    tasks: {
      deploy: {},
      "web#publish:npm": {},
      "sign-binaries": { outputs: [] },
      "test:live": {},
      "deploy:preview": { cache: false },
      "live-server": { persistent: true },
      design: {},
      "build:signature": {},
      deliver: {},
      oliver: {},
    },
  });
  assert.deepEqual(
    findings.map((f) => f.message.match(/"([^"]+)"/)[1]),
    ["deploy", "web#publish:npm", "sign-binaries", "test:live"],
  );
  assert.ok(findings.every((f) => f.severity === "error" && f.code === "unsafe-cached-task"));
});

test("flags secret files in outputs but not examples or exclusions", () => {
  const findings = checkTurboConfig({
    ...compliant,
    tasks: {
      build: {
        outputs: ["dist/**", ".env", "config/.env.production", "certs/*.pem", "!.env.local", ".env.example", "env.ts"],
      },
    },
  });
  assert.deepEqual(
    findings.map((f) => f.message.match(/caches "([^"]+)"/)[1]),
    [".env", "config/.env.production", "certs/*.pem"],
  );
});

test("detects a duplicate local Turbo cache only in jobs that use the Remote Cache", () => {
  const workflow = `
name: CI
jobs:
  remote:
    runs-on: ubuntu-latest
    env:
      TURBO_TOKEN: \${{ secrets.TURBO_TOKEN }}
      TURBO_TEAM: \${{ vars.TURBO_TEAM }}
    steps:
      - uses: actions/checkout@v6
      - name: Cache
        uses: actions/cache@abc # v6
        with:
          path: |
            ~/.pnpm-store
            .turbo/cache
          key: turbo
      - run: pnpm turbo build
  local-only:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/cache@v6
        with:
          path: .turbo
          key: turbo
  remote-other-cache:
    runs-on: ubuntu-latest
    env:
      TURBO_TOKEN: \${{ secrets.TURBO_TOKEN }}
    steps:
      - uses: actions/cache@v6
        with:
          path: ~/.cache/ms-playwright
          key: browsers
      # - uses: actions/cache@v6 with path .turbo
`;
  const { findings, references } = checkWorkflow(workflow, "ci.yml");
  assert.deepEqual(references, { token: true, team: true });
  assert.deepEqual(codes(findings), ["warning:duplicate-turbo-cache"]);
  assert.match(findings[0].message, /"remote"/);
});

test("applies workflow-level remote cache env and custom cacheDir to every job", () => {
  const workflow = `env:
  TURBO_TOKEN: \${{ secrets.TURBO_TOKEN }}
jobs:
  build:
    steps:
      - uses: actions/cache/restore@v6
        with:
          path:
            - "./build-cache/turbo/"
`;
  assert.deepEqual(codes(checkWorkflow(workflow, "ci.yml", "build-cache/turbo").findings), [
    "warning:duplicate-turbo-cache",
  ]);
  assert.deepEqual(checkWorkflow(workflow, "ci.yml").findings, []);
});

test("reports a literal TURBO_TOKEN without exposing its value", () => {
  const literal = checkWorkflow("jobs:\n  a:\n    env:\n      TURBO_TOKEN: abc123\n    steps: []\n", "ci.yml");
  assert.deepEqual(codes(literal.findings), ["error:hardcoded-turbo-token"]);
  assert.doesNotMatch(literal.findings[0].message, /abc123/);
  const declared = "on:\n  workflow_call:\n    secrets:\n      TURBO_TOKEN:\n        required: false\njobs: {}\n";
  assert.deepEqual(checkWorkflow(declared, "reusable.yml").findings, []);
});

test("skips projects without turbo.json and tolerates absent artifacts", (t) => {
  assert.equal(inspectProject(fixture(t, { "package.json": "{}" })).status, "skipped");
  const project = inspectProject(fixture(t, { "turbo.json": compliant }));
  assert.equal(project.status, "ok");
  assert.deepEqual(project.cache, { dir: join(".turbo", "cache"), archives: 0, totalBytes: 0, largest: null });
  assert.equal(project.runs.files, 0);
  assert.equal(project.runs.hitRate, null);
  assert.equal(project.remoteCache.localConfig, false);
});

test("reports an invalid turbo.json as an error instead of throwing", (t) => {
  const project = inspectProject(fixture(t, { "turbo.json": "{ nope" }));
  assert.deepEqual(codes(project.findings), ["error:turbo-config-invalid"]);
});

test("reports remote cache references, local link presence and large archives", (t) => {
  const root = fixture(t, {
    "turbo.jsonc": `// comment\n${JSON.stringify(compliant)}`,
    ".turbo/config.json": '{"teamId":"fixture"}',
    ".turbo/cache/small.tar.zst": "x",
    ".turbo/cache/big.tar.zst": "",
    ".github/workflows/ci.yml": `jobs:\n  a:\n    env:\n      TURBO_TOKEN: \${{ secrets.TURBO_TOKEN }}\n    steps: []\n`,
  });
  truncateSync(join(root, ".turbo/cache/big.tar.zst"), 91 * 1024 * 1024);
  const project = inspectProject(root);
  assert.equal(project.remoteCache.localConfig, true);
  assert.deepEqual(project.remoteCache.tokenWorkflows, [join(".github", "workflows", "ci.yml")]);
  assert.deepEqual(project.remoteCache.teamWorkflows, []);
  assert.deepEqual(codes(project.findings), ["warning:large-cache-archive", "warning:turbo-team-missing"]);
  assert.equal(project.cache.archives, 2);
  assert.equal(project.cache.largest.file, join(".turbo", "cache", "big.tar.zst"));
  assert.equal(project.status, "warning");
});

test("summarizes hit rates and time saved from the most recent run summaries", (t) => {
  const task = (status, source, timeSaved) => ({ taskId: "a#build", cache: { status, source, timeSaved } });
  const root = fixture(t, {
    ".turbo/runs/old.json": { tasks: [task("MISS", undefined, 0)] },
    ".turbo/runs/new.json": {
      tasks: [task("HIT", "LOCAL", 1500), task("HIT", "REMOTE", 500), task("MISS", undefined, 0), { taskId: "b" }],
    },
    ".turbo/runs/broken.json": "{",
  });
  utimesSync(join(root, ".turbo/runs/old.json"), 1, 1);
  const recent = summarizeRuns(root, 2);
  assert.deepEqual(recent, {
    files: 2,
    parsed: 1,
    tasks: 3,
    hits: 2,
    localHits: 1,
    remoteHits: 1,
    hitRate: 66.7,
    timeSavedMs: 2000,
  });
  assert.equal(summarizeRuns(root).tasks, 4);
});

test("inspects only real top-level Git roots in a workspace", (t) => {
  const workspace = fixture(t, {
    "turbo-app/.git/HEAD": "ref: refs/heads/main\n",
    "turbo-app/turbo.json": compliant,
    "plain/.git/HEAD": "ref: refs/heads/main\n",
    "worktree/.git": "gitdir: ../elsewhere\n",
    "worktree/turbo.json": {},
    "not-a-repo/turbo.json": {},
    "group/nested/.git/HEAD": "",
    "group/nested/turbo.json": {},
  });
  const projects = inspectWorkspace(workspace);
  assert.deepEqual(
    projects.map((p) => [p.name, p.status]),
    [
      ["plain", "skipped"],
      ["turbo-app", "ok"],
    ],
  );
  assert.deepEqual(inspectWorkspace(join(workspace, "missing")), []);
});

test("CLI prints text or JSON and sets the exit code from errors", (t) => {
  const ok = fixture(t, { "turbo.json": compliant });
  const text = main([], ok);
  assert.equal(text.code, 0);
  assert.match(text.stdout, /1 inspected, 0 skipped, 0 error\(s\), 0 warning\(s\)/);

  const bad = fixture(t, { "turbo.json": { tasks: { deploy: {} } } });
  const json = main(["--json"], bad);
  assert.equal(json.code, 1);
  const report = JSON.parse(json.stdout);
  assert.equal(report.schemaVersion, 1);
  assert.equal(report.summary.errors, 3);

  const workspace = fixture(t, { "app/.git/HEAD": "", "app/turbo.json": compliant });
  assert.equal(JSON.parse(main(["--workspace", workspace, "--json"], ok).stdout).summary.inspected, 1);
  assert.equal(main(["--nope"], ok).code, 2);
});

test("distinguishes the setup-pnpm fallback from duplicate storage", () => {
  const workflow = `jobs:
  test:
    env:
      TURBO_TOKEN: \${{ secrets.TURBO_TOKEN }}
    steps:
      - uses: santi020k/quality/actions/setup-pnpm@v5
        with:
          task-cache-path: .turbo/cache
`;
  assert.deepEqual(codes(checkWorkflow(workflow, "ci.yml").findings), ["warning:duplicate-turbo-cache"]);
  const fallback = workflow.replace(
    "task-cache-path: .turbo/cache",
    `task-cache-path: \${{ env.TURBO_TOKEN == '' && '.turbo/cache' || '' }}`,
  );
  assert.deepEqual(checkWorkflow(fallback, "ci.yml").findings, []);
});

test("keeps glob text intact and rejects malformed configuration", () => {
  assert.deepEqual(parseJsonc('{"value":",]","other":",}",}'), { value: ",]", other: ",}" });
  assert.throws(() => {
    parseJsonc("null");
  }, SyntaxError);
  assert.throws(() => {
    parseJsonc("{} /*");
  }, SyntaxError);
});
