import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import test from "node:test";
import {
  formatDuration,
  gate,
  githubApi,
  globToRegExp,
  loadConfig,
  outputLines,
  parseArguments,
  plan,
  plannerInputs,
  pullRequestContext,
  summaryMarkdown,
} from "../crates/quality-cli/templates/incremental-ci.mjs";

const repository = "fixture/lumen";
const prefix = `/repos/${repository}`;
const head = "a".repeat(40);
const base = "b".repeat(40);
const previous = "c".repeat(40);
const older = "d".repeat(40);
const runsPath = `${prefix}/actions/workflows/ci.yml/runs?event=pull_request&branch=feature&per_page=30`;
const inputs = [
  ".github/incremental-ci.json",
  ".github/workflows/ci.yml",
  "crates/quality-cli/templates/incremental-ci.mjs",
];

const config = loadConfig({
  workflow: "ci.yml",
  shared: ["pnpm-lock.yaml", ".nvmrc"],
  ignore: ["**/*.md"],
  jobs: {
    lint: { paths: ["src/**", "eslint.config.js"] },
    test: { name: ["Test (20)", "Test (22)"], paths: ["src/**", "tests/**"] },
    docs: { name: "Docs", paths: ["docs-site"] },
    publish: { name: "Publish dry run", fresh: true },
  },
});

const context = {
  eventName: "pull_request",
  repository,
  runId: 900,
  number: 7,
  headSha: head,
  headRef: "feature",
  headRepo: repository,
  baseSha: base,
  labels: [],
  force: false,
};

function run(id, sha, overrides = {}) {
  return {
    id,
    head_sha: sha,
    event: "pull_request",
    path: ".github/workflows/ci.yml",
    head_branch: "feature",
    head_repository: { full_name: repository },
    created_at: new Date().toISOString(),
    pull_requests: [{ number: 7, head: { sha }, base: { sha: base } }],
    ...overrides,
  };
}

function jobs(sha, conclusions) {
  return { jobs: Object.entries(conclusions).map(([name, conclusion]) => ({ name, conclusion, head_sha: sha })) };
}

const allPassed = {
  lint: "success",
  "Test (20)": "success",
  "Test (22)": "success",
  Docs: "success",
  "Publish dry run": "success",
};

function compare(status, files = [], from = previous) {
  return {
    [`${prefix}/compare/${from}...${head}`]: { status, files: files.map((filename) => ({ filename })) },
  };
}

function fixture(responses) {
  const requested = [];
  const api = (path) =>
    Promise.resolve().then(() => {
      requested.push(path);
      assert.ok(Object.hasOwn(responses, path), `Unexpected API request: ${path}`);
      return responses[path];
    });
  return { api, requested };
}

function scenario({ runs = [run(800, previous)], jobResults = { 800: jobs(previous, allPassed) }, comparison }) {
  const responses = { [runsPath]: { workflow_runs: runs }, ...comparison };
  for (const [id, result] of Object.entries(jobResults)) {
    responses[`${prefix}/actions/runs/${id}/jobs?filter=latest&per_page=100`] = result;
  }
  return fixture(responses);
}

test("an absolute config path remains shared even when JSON files are ignored", async () => {
  const ignoredJson = loadConfig({ workflow: "ci.yml", ignore: ["**/*.json"], jobs: { lint: { paths: ["src/**"] } } });
  const path = ".github/ci.json";
  const { api } = scenario({ comparison: compare("ahead", [path]) });
  const shared = plannerInputs(process.cwd(), resolve(path), ignoredJson.workflow);
  const result = await plan({ config: ignoredJson, context, api, inputs: shared });
  assert.equal(result.jobs.lint, true);
  assert.match(result.reasons.lint, /Shared input \.github\/ci\.json changed/u);
});

test("globs match segments, deep paths and directory prefixes", () => {
  assert.ok(globToRegExp("src/**").test("src/a/b.ts"));
  assert.ok(globToRegExp("**/*.md").test("README.md"));
  assert.ok(globToRegExp("**/*.md").test("docs/a/b.md"));
  assert.ok(!globToRegExp("*.md").test("docs/a.md"));
  assert.ok(globToRegExp("docs-site").test("docs-site/index.astro"));
  assert.ok(globToRegExp("docs-site").test("docs-site"));
  assert.ok(!globToRegExp("docs-site").test("docs-site-old/x"));
  assert.ok(globToRegExp("a?.json").test("ab.json"));
  assert.ok(!globToRegExp("a.json").test("a-json"));
});

test("configuration is validated strictly", () => {
  assert.deepEqual(config.jobs.lint, { names: ["lint"], paths: ["src/**", "eslint.config.js"], fresh: false });
  assert.equal(config.maxRuns, 30);
  assert.deepEqual(config.fullLabels, ["ci:full"]);
  assert.throws(() => loadConfig({ workflow: "ci.yml", jobs: {} }), /at least one/u);
  assert.throws(() => loadConfig({ workflow: "../ci.yml", jobs: { a: {} } }), /workflow/u);
  assert.throws(() => loadConfig({ workflow: "ci.yml", jobs: { plan: {} } }), /selectable/u);
  assert.throws(() => loadConfig({ workflow: "ci.yml", jobs: { a: { path: [] } } }), /unknown field path/u);
  assert.throws(() => loadConfig({ workflow: "ci.yml", jobs: { a: { paths: ["/src"] } } }), /relative/u);
  for (const path of ["../src/**", "src/../secrets", ".."]) {
    assert.throws(() => loadConfig({ workflow: "ci.yml", jobs: { a: { paths: [path] } } }), /relative/u, path);
  }
  assert.throws(() => loadConfig({ workflow: "ci.yml", jobs: { a: { paths: ["  "] } } }), /non-empty/u);
  assert.throws(() => loadConfig({ workflow: "ci.yml", shared: ["\t"], jobs: { a: { fresh: true } } }), /non-empty/u);
  assert.throws(() => loadConfig({ workflow: "ci.yml", jobs: { a: { name: " ", fresh: true } } }), /name is empty/u);
  assert.throws(() => loadConfig({ workflow: "ci.yml", jobs: { a: { name: ["A", " "], fresh: true } } }), /non-empty/u);
  assert.throws(() => loadConfig({ workflow: "ci.yml", maxRuns: 101, jobs: { a: { fresh: true } } }), /maxRuns/u);
  assert.equal(config.maxAgeHours, 4);
  assert.equal(loadConfig({ workflow: "ci.yml", jobs: { a: { fresh: true } } }).maxAgeHours, 4);
  for (const maxAgeHours of [1, 168]) {
    assert.equal(
      loadConfig({ workflow: "ci.yml", maxAgeHours, jobs: { a: { fresh: true } } }).maxAgeHours,
      maxAgeHours,
    );
  }
  for (const maxAgeHours of [0, 169, 1.5, "24", null]) {
    assert.throws(
      () => loadConfig({ workflow: "ci.yml", maxAgeHours, jobs: { a: { fresh: true } } }),
      /maxAgeHours must be a whole number of hours from 1 to 168/u,
      String(maxAgeHours),
    );
  }
});

test("sibling keys must differ by more than case", () => {
  const load = (entries) => loadConfig({ workflow: "ci.yml", jobs: entries });
  const lane = (matrix) => ({ name: "Lane", fresh: true, ...(matrix && { matrix }) });
  for (const id of ["Plan", "PLAN"]) assert.throws(() => load({ [id]: { fresh: true } }), /selectable/u, id);
  assert.throws(
    () => load({ Lint: { fresh: true }, lint: { name: "lint 2", fresh: true } }),
    /jobs lists the job id "lint" and "Lint", which differ only by case/u,
  );
  assert.throws(
    () => load({ a: { lanes: { Linux: lane(), linux: { ...lane(), name: "Lane 2" } } } }),
    /jobs\.a\.lanes lists the lane id "linux" and "Linux"/u,
  );
  assert.throws(
    () => load({ a: { fresh: true, steps: { Build: {}, build: { name: "build 2" } } } }),
    /jobs\.a\.steps lists the step id "build" and "Build"/u,
  );
  assert.throws(
    () => load({ a: { lanes: { linux: lane({ OS: "ubuntu", os: "linux" }) } } }),
    /jobs\.a\.lanes\.linux\.matrix lists the matrix key "os" and "OS"/u,
  );
  for (const key of ["Lane", "LANE"]) {
    assert.throws(() => load({ a: { lanes: { linux: lane({ [key]: "x" }) } } }), /cannot set/u, key);
  }
  const mixed = load({
    Lint: { fresh: true },
    buildApp: { lanes: { LinuxX64: lane({ OS: "ubuntu" }) }, steps: { RunTests: {} } },
  });
  assert.deepEqual(Object.keys(mixed.jobs), ["Lint", "buildApp"]);
  assert.deepEqual(mixed.jobs.buildApp.lanes.LinuxX64.matrix, { OS: "ubuntu" });
  assert.deepEqual(Object.keys(mixed.jobs.buildApp.steps), ["RunTests"]);

  const needs = (selection, extra = {}) => ({
    plan: { result: "success", outputs: { jobs: JSON.stringify(selection) } },
    ...extra,
  });
  assert.deepEqual(
    gate(needs({ Lint: true, lint: true }, { Lint: { result: "success" }, lint: { result: "success" } })),
    [`The selection lists "lint" and "Lint", which differ only by case. List each job id once.`],
  );
  assert.deepEqual(gate(needs({ Plan: true }, { Plan: { result: "success" } })), [
    `The selection lists "Plan", which is not a selectable job id.`,
  ]);
  assert.deepEqual(gate(needs({ Lint: true }, { Lint: { result: "success" } })), []);
});

test("reusable jobs must declare inputs or opt into fresh runs", () => {
  for (const job of [{}, { paths: [] }, { fresh: false }, { name: "A" }]) {
    assert.throws(
      () => loadConfig({ workflow: "ci.yml", jobs: { a: job } }),
      /jobs\.a declares no inputs.*"paths".*"node".*"fresh": true/u,
      JSON.stringify(job),
    );
  }
  assert.equal(loadConfig({ workflow: "ci.yml", jobs: { a: { fresh: true } } }).jobs.a.fresh, true);
  assert.deepEqual(loadConfig({ workflow: "ci.yml", jobs: { a: { paths: ["src/**"] } } }).jobs.a.paths, ["src/**"]);
  assert.throws(
    () => loadConfig({ workflow: "ci.yml", jobs: { a: { node: "build" } } }),
    /requires a top-level "impact"/u,
  );
});

test("display names must identify exactly one job", () => {
  const load = (entries) => loadConfig({ workflow: "ci.yml", jobs: entries });
  assert.throws(
    () => load({ a: { name: "Build", paths: ["a"] }, b: { name: "Build", paths: ["b"] } }),
    /jobs\.b and jobs\.a both use the display name "Build"/u,
  );
  assert.throws(
    () => load({ lint: { paths: ["a"] }, other: { name: ["lint"], paths: ["b"] } }),
    /display name "lint"/u,
  );
  assert.throws(() => load({ a: { name: ["X (1)", "X (1)"], paths: ["a"] } }), /lists "X \(1\)" twice/u);
  assert.throws(
    () => load({ a: { name: "Shared", fresh: true }, b: { name: "Shared", fresh: true } }),
    /cannot be told apart/u,
  );
});

test("non pull request events, force and labels run every job without API calls", async () => {
  const { api, requested } = fixture({});
  await Promise.all(
    [{ eventName: "push" }, { force: true }, { labels: ["ci:full"] }].map(async (changed) => {
      const result = await plan({ config, context: { ...context, ...changed }, api, inputs });
      assert.equal(result.full, true);
      assert.deepEqual(result.jobs, { lint: true, test: true, docs: true, publish: true });
    }),
  );
  assert.deepEqual(requested, []);
});

test("an unchanged head reuses every passed job but keeps fresh jobs", async () => {
  const { api } = scenario({ comparison: compare("identical") });
  const result = await plan({ config, context, api, inputs });
  assert.equal(result.full, false);
  assert.deepEqual(result.jobs, { lint: false, test: false, docs: false, publish: true });
  assert.match(result.reasons.lint, /Reusing the success of ccccccc in run 800/u);
});

test("changed paths select only the jobs that read them", async () => {
  const { api } = scenario({ comparison: compare("ahead", ["tests/a.test.ts", "README.md"]) });
  const result = await plan({ config, context, api, inputs });
  assert.deepEqual(result.jobs, { lint: false, test: true, docs: false, publish: true });
});

test("renamed files count under their previous name", async () => {
  const comparison = compare("ahead");
  comparison[`${prefix}/compare/${previous}...${head}`].files = [
    { filename: "notes/eslint.md", previous_filename: "eslint.config.js" },
  ];
  const { api } = scenario({ comparison });
  const result = await plan({ config, context, api, inputs });
  assert.deepEqual(result.jobs, { lint: true, test: false, docs: false, publish: true });
});

test("base branch changes count because the merge result is tested", async () => {
  const { api } = scenario({
    runs: [run(800, previous, { pull_requests: [{ number: 7, base: { sha: older }, head: { sha: previous } }] })],
    comparison: compare("ahead"),
  });
  const result = await plan({ config, context, api, inputs });
  assert.deepEqual(result.jobs, { lint: true, test: true, docs: true, publish: true });
});

test("run.pull_requests proves a base only while it still names the run's own head", async () => {
  // The live Actions API reports the pull request's current head and base on every earlier run.
  const live = { pull_requests: [{ number: 7, head: { sha: head }, base: { sha: base } }] };
  const { api } = scenario({ runs: [run(800, previous, live)], comparison: compare("identical") });
  const result = await plan({ config, context, api, inputs });
  assert.deepEqual(result.jobs, { lint: true, test: true, docs: true, publish: true });
  assert.match(result.reasons.lint, /against the same base/u);
});

test("baseFromRunName reads the base each run recorded in its name", async () => {
  assert.equal(config.baseFromRunName, false);
  for (const value of ["true", 1, null]) {
    assert.throws(
      () => loadConfig({ workflow: "ci.yml", baseFromRunName: value, jobs: { a: { fresh: true } } }),
      /baseFromRunName must be true or false/u,
    );
  }
  const named = loadConfig({
    workflow: "ci.yml",
    baseFromRunName: true,
    ignore: ["**/*.md"],
    jobs: { lint: { paths: ["src/**"] }, publish: { name: "Publish dry run", fresh: true } },
  });
  const live = (title) => ({
    display_title: title,
    pull_requests: [{ number: 7, head: { sha: head }, base: { sha: older } }],
  });
  const outcome = async (title, files = ["README.md"]) =>
    (
      await plan({
        config: named,
        context,
        api: scenario({ runs: [run(800, previous, live(title))], comparison: compare("ahead", files) }).api,
        inputs,
      })
    ).jobs.lint;
  assert.equal(await outcome(`CI · PR 7 · base ${base}`), false);
  assert.equal(await outcome(`CI · PR 7 · base ${older}`), true);
  const invalid = ["Add lint", `base ${base} and more`, `base ${base}x`, undefined];
  await Promise.all(invalid.map(async (title) => assert.equal(await outcome(title), true, String(title))));
  // A pull request title shaped like the run name came from a workflow without the run-name.
  assert.equal(await outcome(`base ${base}`, [".github/workflows/ci.yml"]), true);
});

test("the planner warns on stderr without changing selections for older workflows", (t) => {
  const directory = mkdtempSync(resolve(tmpdir(), "quality-base-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const planner = resolve(import.meta.dirname, "../crates/quality-cli/templates/incremental-ci.mjs");
  const configs = [{ baseFromRunName: true }, { baseFromPlanStep: true }];
  for (const source of configs) {
    const policy = { workflow: "ci.yml", jobs: { test: { fresh: true } }, ...source };
    writeFileSync(resolve(directory, "ci.json"), JSON.stringify(policy));
    const result = spawnSync(process.execPath, [planner, "plan", "--full", "--config", "ci.json"], {
      cwd: directory,
      env: { GITHUB_OUTPUT: resolve(directory, "output") },
      encoding: "utf8",
    });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stderr.includes("deprecates baseFromRunName"), !!source.baseFromRunName);
    assert.doesNotMatch(result.stdout, /deprecates/u);
    assert.match(readFileSync(resolve(directory, "output"), "utf8"), /^jobs=\{"test":true\}$/mu);
    writeFileSync(resolve(directory, "output"), "");
  }
});

test("baseFromPlanStep is a boolean and excludes baseFromRunName", () => {
  assert.equal(config.baseFromPlanStep, false);
  const policy = (fields) => loadConfig({ workflow: "ci.yml", ...fields, jobs: { a: { fresh: true } } });
  for (const value of ["true", 1, null]) {
    assert.throws(() => policy({ baseFromPlanStep: value }), /baseFromPlanStep must be true or false/u);
  }
  assert.throws(
    () => policy({ baseFromRunName: true, baseFromPlanStep: true }),
    /baseFromRunName and baseFromPlanStep cannot both be true/u,
  );
  assert.equal(policy({ baseFromPlanStep: true }).baseFromPlanStep, true);
  assert.equal(policy({ baseFromRunName: true, baseFromPlanStep: false }).baseFromRunName, true);
  assert.equal(policy({ baseFromRunName: false, baseFromPlanStep: true }).baseFromRunName, false);
});

test("baseFromPlanStep reads the base from exactly one successful proof step on the run's head", async () => {
  const stepConfig = loadConfig({
    workflow: "ci.yml",
    baseFromPlanStep: true,
    ignore: ["**/*.md"],
    jobs: { lint: { paths: ["src/**"] }, publish: { name: "Publish dry run", fresh: true } },
  });
  const proof = (sha = base, conclusion = "success") => ({ name: `Record PR base ${sha}`, conclusion });
  const planRecord = (steps = [proof()], overrides = {}) => ({
    name: "Plan",
    conclusion: "success",
    head_sha: previous,
    steps: [{ name: "Set up job", conclusion: "success" }, ...steps],
    ...overrides,
  });
  const records = (...extra) => ({
    jobs: [...jobs(previous, { lint: "success", "Publish dry run": "success" }).jobs, ...extra],
  });
  // GitHub reports the current pull request on every run, and the readable run name has no SHA.
  const runJobsPath = `${prefix}/actions/runs/800/jobs?filter=latest&per_page=100`;
  const live = {
    display_title: "CI · PR 7 · Readable title",
    pull_requests: [{ number: 7, head: { sha: head }, base: { sha: older } }],
  };
  const outcome = async (jobResult, files = ["README.md"]) => {
    const { api, requested } = scenario({
      runs: [run(800, previous, live)],
      jobResults: { 800: jobResult },
      comparison: compare("ahead", files),
    });
    const result = await plan({ config: stepConfig, context, api, inputs });
    // The proof and the job results come from one read of the run's jobs, with no other request.
    assert.equal(requested.filter((path) => path === runJobsPath).length, 1);
    assert.ok(requested.every((path) => path === runsPath || path === runJobsPath || path.includes("/compare/")));
    return result;
  };

  const reused = await outcome(records(planRecord()));
  assert.equal(reused.jobs.lint, false);
  assert.match(reused.reasons.lint, /Reusing the success of ccccccc in run 800/u);

  const rejected = {
    missing: records(planRecord([])),
    "no step list": records(planRecord(undefined, { steps: undefined })),
    "duplicate in one job": records(planRecord([proof(), proof()])),
    "duplicate in another job": records(planRecord(), {
      name: "Other",
      conclusion: "success",
      head_sha: previous,
      steps: [proof()],
    }),
    "conflicting duplicate": records(planRecord([proof(), proof(older)])),
    "other base": records(planRecord([proof(older)])),
    "short sha": records(planRecord([proof(base.slice(0, 7))])),
    "trailing text": records(planRecord([{ name: `Record PR base ${base} again`, conclusion: "success" }])),
    "failed step": records(planRecord([proof(base, "failure")])),
    "skipped step": records(planRecord([proof(base, "skipped")])),
    "unfinished step": records(planRecord([proof(base, null)])),
    "failed job": records(planRecord(undefined, { conclusion: "failure" })),
    "other head": records(planRecord(undefined, { head_sha: older })),
    "unexpected job": records(planRecord(undefined, { name: "Other" })),
    "repeated job name": records(planRecord(), planRecord([])),
  };
  await Promise.all(
    Object.entries(rejected).map(async ([label, jobResult]) => {
      const result = await outcome(jobResult);
      assert.equal(result.jobs.lint, true, label);
      assert.match(result.reasons.lint, /against the same base/u, label);
    }),
  );

  // The run name is never read in this mode, even when it ends with the base.
  const titled = scenario({
    runs: [run(800, previous, { ...live, display_title: `CI · PR 7 · base ${base}` })],
    jobResults: { 800: records(planRecord([])) },
    comparison: compare("ahead", ["README.md"]),
  });
  assert.equal((await plan({ config: stepConfig, context, api: titled.api, inputs })).jobs.lint, true);

  // A proof for another base stops the walk, so an older run with a valid proof is not reached.
  const stopped = scenario({
    runs: [run(800, previous, live), run(700, older, live)],
    jobResults: { 800: records(planRecord([proof(older)])) },
    comparison: {},
  });
  const walk = await plan({ config: stepConfig, context, api: stopped.api, inputs });
  assert.equal(walk.jobs.lint, true);
  assert.ok(!stopped.requested.some((path) => path.includes("/actions/runs/700/")));

  // Unreadable job records still fall back to a full run.
  const unreadable = scenario({ runs: [run(800, previous, live)], jobResults: { 800: {} }, comparison: {} });
  const fallback = await plan({ config: stepConfig, context, api: unreadable.api, inputs });
  assert.equal(fallback.metrics.misses["history-unavailable"], 2);
});

test("the step summary links 8-character commit IDs while JSON keeps 7", async () => {
  const { api, requested } = scenario({ comparison: compare("identical") });
  const result = await plan({ config, context, api, inputs });
  assert.ok(requested.includes(`${prefix}/compare/${previous}...${head}`));
  assert.deepEqual(Object.keys(result), ["full", "jobs", "reasons", "steps", "matrix", "units", "metrics"]);
  assert.equal(result.reasons.lint, "Reusing the success of ccccccc in run 800; no input changed.");
  const selection = outputLines(result).find((line) => line.startsWith("selection="));
  assert.ok(!selection.includes("cccccccc"));
  assert.ok(!JSON.stringify(result).includes("cccccccc"));

  const link = `[\`cccccccc\`](https://github.com/${repository}/commit/${previous})`;
  const summary = summaryMarkdown(result);
  assert.ok(summary.includes(`| lint | reuse | Reusing the success of ${link} in run 800; no input changed. |`));
  assert.ok(summary.includes(`| docs | reuse | Reusing the success of ${link} in run 800`));
  assert.match(summary, /\| publish \| run \| Fresh jobs always run\. \|/u);
  assert.ok(!summary.includes("ccccccc in run"));

  const enterprise = summaryMarkdown(result, { serverUrl: "https://ghe.example.com/" });
  assert.ok(enterprise.includes(`[\`cccccccc\`](https://ghe.example.com/${repository}/commit/${previous})`));
  for (const serverUrl of ["http://github.com", "javascript:alert(1)", "https://x.test/path", ""]) {
    const plain = summaryMarkdown(result, { serverUrl });
    assert.ok(plain.includes("Reusing the success of `cccccccc` in run 800"), serverUrl);
    assert.ok(!plain.includes("](h"), serverUrl);
  }

  // A result read back from JSON has no evidence, so its reasons stay as they are.
  const copied = summaryMarkdown(JSON.parse(JSON.stringify(result)));
  assert.ok(!copied.includes("/commit/"));
  assert.ok(copied.includes("Reusing the success of ccccccc in run 800"));
});

test("shared, workflow, toolchain and unknown paths run every job", async () => {
  await Promise.all(
    [
      "pnpm-lock.yaml",
      ".nvmrc",
      ".github/workflows/ci.yml",
      "crates/quality-cli/templates/incremental-ci.mjs",
      "mystery.txt",
    ].map(async (file) => {
      const { api } = scenario({ comparison: compare("ahead", [file]) });
      const result = await plan({ config, context, api, inputs });
      assert.deepEqual(result.jobs, { lint: true, test: true, docs: true, publish: true }, file);
    }),
  );
});

test("only skipped jobs can fall back to an older success", async () => {
  const { api } = scenario({
    runs: [run(800, previous), run(700, older)],
    jobResults: {
      800: jobs(previous, {
        lint: "failure",
        "Test (20)": "success",
        "Test (22)": "cancelled",
        Docs: "skipped",
      }),
      700: jobs(older, allPassed),
    },
    comparison: { ...compare("ahead", ["src/a.ts"]), ...compare("ahead", ["README.md"], older) },
  });
  const result = await plan({ config, context, api, inputs });
  assert.match(result.reasons.docs, /ddddddd/u);
  assert.deepEqual(result.jobs, { lint: true, test: true, docs: false, publish: true });
});

test("consecutive pushes compare against the last commit that actually passed", async () => {
  // Run 800 skipped lint (reused), so it is not a success; run 700 is the real baseline.
  const { api, requested } = scenario({
    runs: [run(800, previous), run(700, older)],
    jobResults: {
      800: jobs(previous, { lint: "skipped", "Test (20)": "success", "Test (22)": "success", Docs: "success" }),
      700: jobs(older, allPassed),
    },
    comparison: { ...compare("ahead", ["tests/a.ts"]), ...compare("ahead", ["src/a.ts", "tests/a.ts"], older) },
  });
  const result = await plan({ config, context, api, inputs });
  assert.deepEqual(result.jobs, { lint: true, test: true, docs: false, publish: true });
  assert.match(result.reasons.lint, /src\/a\.ts changed since ddddddd/u);
  assert.ok(requested.includes(`${prefix}/compare/${older}...${head}`));
});

test("no passing run means the job runs", async () => {
  const { api } = scenario({
    jobResults: { 800: jobs(previous, { lint: "success", "Test (20)": "success" }) },
    comparison: compare("identical"),
  });
  const result = await plan({ config, context, api, inputs });
  assert.deepEqual(result.jobs, { lint: false, test: true, docs: true, publish: true });
  assert.match(result.reasons.test, /did not pass/u);
});

test("duplicate job results run the job fresh without falling back to older runs", async () => {
  await Promise.all(
    [
      ["lint", "success"],
      ["lint", "failure"],
      ["lint", "skipped"],
      ["Test (22)", "success"],
    ].map(async ([name, conclusion]) => {
      const results = jobs(previous, { ...allPassed, [name]: conclusion });
      results.jobs.push({ name, conclusion, head_sha: previous });
      const { api, requested } = scenario({
        runs: [run(800, previous), run(700, older)],
        jobResults: { 800: results, 700: jobs(older, allPassed) },
        comparison: compare("identical"),
      });
      const result = await plan({ config, context, api, inputs });
      const id = name === "lint" ? "lint" : "test";
      assert.equal(result.jobs[id], true, `${name} ${conclusion}`);
      assert.match(result.reasons[id], /Run 800 reported ".+" more than once/u);
      assert.ok(!requested.includes(`${prefix}/compare/${older}...${head}`));
    }),
  );
});

test("an expanded matrix still reuses when every lane passed once", async () => {
  const { api } = scenario({ comparison: compare("identical") });
  const result = await plan({ config, context, api, inputs });
  assert.equal(result.jobs.test, false);
});

test("runs from other pull requests, workflows, forks, events or the current run are ignored", async () => {
  const { api, requested } = scenario({
    runs: [
      run(900, previous),
      run(801, previous, { pull_requests: [{ number: 8 }] }),
      run(802, previous, { path: ".github/workflows/other.yml" }),
      run(803, previous, { head_repository: { full_name: "fork/lumen" } }),
      run(804, previous, { event: "push" }),
      run(805, previous, { head_branch: "other" }),
      run(806, "not-a-sha"),
    ],
    jobResults: {},
    comparison: {},
  });
  const result = await plan({ config, context, api, inputs });
  assert.deepEqual(result.jobs, { lint: true, test: true, docs: true, publish: true });
  assert.deepEqual(requested, [runsPath]);
});

test("fork runs without a verified PR identity cannot count", async () => {
  const forkContext = { ...context, headRepo: "fork/lumen" };
  const { api } = scenario({
    runs: [run(800, previous, { pull_requests: [], head_repository: { full_name: "fork/lumen" } })],
    comparison: compare("identical"),
  });
  const result = await plan({ config, context: forkContext, api, inputs });
  assert.equal(result.jobs.lint, true);
});

test("large comparisons require complete local trees and include both sides of renames", async (t) => {
  const checkout = mkdtempSync(resolve(tmpdir(), "quality-large-"));
  t.after(() => rmSync(checkout, { recursive: true, force: true }));
  const git = (...args) =>
    execFileSync("git", args, {
      cwd: checkout,
      encoding: "utf8",
      env: { PATH: process.env.PATH, GIT_CONFIG_NOSYSTEM: "1" },
    }).trim();
  git("init", "-q", "--object-format=sha1");
  const commit = () => {
    git("add", ".");
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.com", "commit", "-qm", "fixture");
    return git("rev-parse", "HEAD");
  };
  mkdirSync(resolve(checkout, "src"));
  mkdirSync(resolve(checkout, "docs"));
  writeFileSync(resolve(checkout, "src/old.js"), "source");
  const before = commit();
  const reported = Array.from({ length: 300 }, (_, index) => `docs/${index}.md`);
  for (const path of reported) writeFileSync(resolve(checkout, path), "docs");
  const docsOnly = commit();
  renameSync(resolve(checkout, "src/old.js"), resolve(checkout, "docs/new.md"));
  const renamed = commit();
  writeFileSync(resolve(checkout, "pnpm-lock.yaml"), "shared");
  const shared = commit();
  const select = async (headSha, paths = reported) => {
    const { api } = scenario({
      runs: [run(800, before)],
      jobResults: { 800: jobs(before, allPassed) },
      comparison: {
        [`${prefix}/compare/${before}...${headSha}`]: {
          status: "ahead",
          files: paths.map((filename) => ({ filename })),
        },
      },
    });
    return (await plan({ config, context: { ...context, headSha }, api, inputs, checkout })).jobs;
  };
  const all = { lint: true, test: true, docs: true, publish: true };
  assert.deepEqual(await select(docsOnly), { lint: false, test: false, docs: false, publish: true });
  assert.deepEqual(await select(renamed), { ...all, docs: false });
  assert.deepEqual(await select(shared), all);
  assert.deepEqual(await select(head), all);
  assert.deepEqual(await select(docsOnly, [...reported.slice(1), "missing.md"]), all);
});

test("force pushes, missing commits and large comparisons run the job", async () => {
  await Promise.all(
    [
      [compare("diverged", ["README.md"]), /not an ancestor/u],
      [{ [`${prefix}/compare/${previous}...${head}`]: null }, /Cannot compare/u],
      [
        compare(
          "ahead",
          Array.from({ length: 300 }, (_, index) => `docs/${index}.md`),
        ),
        /Too many files/u,
      ],
    ].map(async ([comparison, pattern]) => {
      const { api } = scenario({ comparison });
      const result = await plan({ config, context, api, inputs });
      assert.deepEqual(result.jobs, { lint: true, test: true, docs: true, publish: true });
      assert.equal(result.full, false);
      assert.match(result.reasons.lint, pattern);
    }),
  );
});

test("API failures and incomplete context fall back to a full run", async () => {
  const failing = () => Promise.reject(new Error("GitHub API request failed (HTTP 502)"));
  const failed = await plan({ config, context, api: failing, inputs });
  assert.equal(failed.full, true);
  assert.match(failed.reasons.lint, /HTTP 502/u);

  const { api } = fixture({ [runsPath]: { message: "nope" } });
  assert.equal((await plan({ config, context, api, inputs })).full, true);
  assert.equal((await plan({ config, context: { ...context, baseSha: undefined }, api, inputs })).full, true);
});

test("the pull request context comes from the GitHub event payload", () => {
  const result = pullRequestContext(
    {
      GITHUB_EVENT_NAME: "pull_request",
      GITHUB_REPOSITORY: repository,
      GITHUB_RUN_ID: "900",
    },
    {
      pull_request: {
        number: 7,
        head: { sha: head, ref: "feature", repo: { full_name: repository } },
        base: { sha: base, ref: "main" },
        draft: false,
        labels: [{ name: "ci:full" }, {}],
      },
    },
    { full: true },
  );
  assert.deepEqual(result, { ...context, baseRef: "main", draft: false, labels: ["ci:full"], force: true });
});

const releaseConfig = loadConfig({
  workflow: "ci.yml",
  releaseBranches: ["release/"],
  jobs: { lint: { paths: ["src/**"] }, publish: { name: "Publish dry run", fresh: true } },
});
const releaseContext = { ...context, headRef: "release/6.1", baseRef: "main", draft: false };

test("releaseBranches is validated and stays absent unless configured", () => {
  assert.equal(Object.hasOwn(config, "releaseBranches"), false);
  assert.deepEqual(releaseConfig.releaseBranches, ["release/"]);
  const load = (releaseBranches) => loadConfig({ workflow: "ci.yml", releaseBranches, jobs: { a: { fresh: true } } });
  assert.throws(() => load([]), /nonempty list/u);
  assert.throws(() => load("release/"), /nonempty list/u);
  for (const bad of ["", " release/", "release/*", "rel?", 7])
    assert.throws(() => load([bad]), /literal branch prefix/u);
  assert.throws(() => load(["release/", "release/"]), /twice/u);
});

test("a ready release pull request always runs every job", async () => {
  const { api, requested } = fixture({});
  const result = await plan({ config: releaseConfig, context: releaseContext, api, inputs });
  assert.equal(result.full, true);
  assert.deepEqual(result.jobs, { lint: true, publish: true });
  assert.match(result.reasons.lint, /ready pull request on release branch prefix release\//u);
  assert.deepEqual(result.release, { state: "ready", prefix: "release/" });
  assert.deepEqual(requested, []);
  assert.ok(outputLines(result).includes("release=ready"));
  const intoRelease = await plan({
    config: releaseConfig,
    context: { ...releaseContext, headRef: "feature", baseRef: "release/6.1" },
    api,
    inputs,
  });
  assert.equal(intoRelease.full, true);
});

test("a draft release pull request stays incremental on existing evidence", async () => {
  const draftContext = { ...releaseContext, headRef: "feature", baseRef: "release/6.1", draft: true };
  const { api } = scenario({
    jobResults: { 800: jobs(previous, { lint: "success", "Publish dry run": "success" }) },
    comparison: compare("ahead", ["README.txt"]),
  });
  const quiet = loadConfig({
    workflow: "ci.yml",
    releaseBranches: ["release/"],
    ignore: ["README.txt"],
    jobs: { lint: { paths: ["src/**"] } },
  });
  const result = await plan({ config: quiet, context: draftContext, api, inputs });
  assert.equal(result.full, false);
  assert.equal(result.jobs.lint, false);
  assert.deepEqual(result.release, { state: "draft", prefix: "release/" });
  assert.ok(outputLines(result).includes("release=draft"));
});

test("uncertain release metadata fails closed to a full run", async () => {
  const { api, requested } = fixture({});
  await Promise.all(
    [
      [{ draft: undefined }, "draft state"],
      [{ draft: "false" }, "draft state"],
      [{ headRef: undefined }, "head branch"],
      [{ baseRef: "" }, "base branch"],
      [{ headRef: 7, baseRef: undefined }, "head branch and base branch"],
    ].map(async ([overrides, missing]) => {
      const result = await plan({ config: releaseConfig, context: { ...releaseContext, ...overrides }, api, inputs });
      assert.equal(result.full, true, missing);
      assert.equal(result.release.state, "uncertain", missing);
      assert.match(result.reasons.lint, new RegExp(`cannot read the pull request's ${missing}`, "u"));
    }),
  );
  assert.deepEqual(requested, []);
});

test("non-release pull requests ignore the draft state", async () => {
  const { api } = scenario({ comparison: compare("ahead", []) });
  const result = await plan({
    config: releaseConfig,
    context: { ...releaseContext, headRef: "feature", baseRef: "main", draft: undefined },
    api,
    inputs,
  });
  assert.deepEqual(result.release, { state: "not-release" });
  assert.equal(result.full, false);
});

test("--full and full labels win over release qualification", async () => {
  const { api } = fixture({});
  const draft = { ...releaseContext, draft: true };
  const forced = await plan({ config: releaseConfig, context: { ...draft, force: true }, api, inputs });
  assert.equal(forced.full, true);
  assert.match(forced.reasons.lint, /A full run was requested/u);
  const labelled = await plan({ config: releaseConfig, context: { ...draft, labels: ["ci:full"] }, api, inputs });
  assert.match(labelled.reasons.lint, /ci:full label requests a full run/u);
  const uncertain = await plan({ config: releaseConfig, context: { ...draft, draft: null, force: true }, api, inputs });
  assert.match(uncertain.reasons.lint, /A full run was requested/u);
});

test("non-pull_request events keep running every job without release state", async () => {
  const { api } = fixture({});
  const result = await plan({ config: releaseConfig, context: { ...releaseContext, eventName: "push" }, api, inputs });
  assert.equal(result.full, true);
  assert.equal(Object.hasOwn(result, "release"), false);
});

test("the pull request context forces a full run only through the full option", () => {
  const env = { GITHUB_EVENT_NAME: "pull_request", GITHUB_REPOSITORY: repository, GITHUB_RUN_ID: "900" };
  assert.equal(pullRequestContext(env, {}).force, false);
  assert.equal(pullRequestContext(env, {}, { full: false }).force, false);
  assert.equal(pullRequestContext(env, {}, { full: true }).force, true);
  assert.equal(pullRequestContext({ ...env, INCREMENTAL_CI_FULL: "" }, {}).force, false);
  assert.equal(pullRequestContext({ ...env, INCREMENTAL_CI_FULL: "false" }, {}).force, false);
});

test("the pull request context rejects the legacy INCREMENTAL_CI_FULL variable", () => {
  const env = { GITHUB_EVENT_NAME: "pull_request", GITHUB_REPOSITORY: repository, GITHUB_RUN_ID: "900" };
  for (const value of ["true", "TRUE", "1", "yes"]) {
    for (const options of [undefined, { full: true }]) {
      assert.throws(
        () => pullRequestContext({ ...env, INCREMENTAL_CI_FULL: value }, {}, options),
        /INCREMENTAL_CI_FULL is no longer read\. Pass --full .* full input/u,
      );
    }
  }
});

test("the pull request context Action routes full through --full", () => {
  const action = readFileSync(new URL("../actions/incremental-ci/action.yml", import.meta.url), "utf8");
  assert.doesNotMatch(action, /INCREMENTAL_CI_FULL/u);
  assert.match(action, /FULL: \$\{\{ inputs\.full \}\}/u);
  assert.match(action, /true\) args\+=\(--full\) ;;/u);
  assert.match(action, /false\) ;;/u);
  assert.match(action, /Set full to true or false\./u);
  assert.doesNotMatch(action, /run: .*\$\{\{ inputs\./u);
  assert.match(action, /incremental-ci\.mjs" "\$\{args\[@\]\}"/u);
});

test("the gate requires plan success and every selected job", () => {
  const plannedJobs = JSON.stringify({ lint: true, test: false });
  const needs = (lint, testResult, extra = {}) => ({
    plan: { result: "success", outputs: { jobs: plannedJobs } },
    lint: { result: lint },
    test: { result: testResult },
    ...extra,
  });
  assert.deepEqual(gate(needs("success", "skipped")), []);
  assert.deepEqual(gate(needs("success", "success")), []);
  assert.match(gate(needs("skipped", "skipped"))[0], /lint was selected and ended skipped/u);
  assert.match(gate(needs("cancelled", "skipped"))[0], /cancelled/u);
  assert.match(gate(needs("success", "failure"))[0], /test ended failure/u);
  assert.match(gate(needs("success", "skipped", { audit: { result: "skipped" } }))[0], /audit ended skipped/u);
  assert.match(
    gate({ plan: { result: "success", outputs: { jobs: plannedJobs } }, lint: { result: "success" } })[0],
    /not listed/u,
  );
  assert.match(gate({ plan: { result: "failure", outputs: {} } })[0], /plan job ended failure/u);
  assert.match(gate({ plan: { result: "success", outputs: {} } })[0], /no jobs output/u);
  assert.match(gate(undefined)[0], /no needs/u);
});

test("the gate rejects empty and malformed selections", () => {
  const withOutput = (jobsOutput, extra = {}) =>
    gate({ plan: { result: "success", outputs: { jobs: jobsOutput } }, ...extra });
  assert.match(withOutput("")[0], /no jobs output/u);
  assert.match(withOutput("   ")[0], /no jobs output/u);
  assert.match(withOutput("{")[0], /not valid JSON/u);
  assert.match(withOutput("[]")[0], /not a job selection/u);
  assert.match(withOutput("null")[0], /not a job selection/u);
  assert.match(withOutput("true")[0], /not a job selection/u);
  assert.match(withOutput("{}")[0], /selected no jobs/u);
  assert.match(withOutput('{"lint":"yes"}', { lint: { result: "success" } })[0], /not a boolean/u);
  assert.match(withOutput('{"plan":true}')[0], /"plan", which is not a selectable job id/u);
  assert.match(withOutput('{"bad id":false}')[0], /not a selectable job id/u);
  assert.match(withOutput('{"toString":false}')[0], /not a selectable job id/u);
  const needs = { lint: { result: "skipped" } };
  assert.deepEqual(withOutput('{ "lint": false }', needs), []);
  assert.match(withOutput('{"lint":true,"lint":false}', needs)[0], /repeats a key/u);
  assert.match(withOutput('{"lint":false,"lint":false}', needs)[0], /repeats a key/u);
  assert.match(gate({ plan: { result: "success", outputs: { jobs: 1 } } })[0], /no jobs output/u);
});

test("arguments are strict", () => {
  assert.deepEqual(parseArguments(["plan", "--full", "--config", "ci.json"]), {
    command: "plan",
    config: "ci.json",
    full: true,
  });
  assert.equal(parseArguments(["gate"]).command, "gate");
  assert.throws(() => parseArguments(["gate", "--full"]), /Unknown argument/u);
  assert.throws(() => parseArguments(["deploy"]), /Usage/u);
});

test("the API client treats 404 as missing and other failures as errors", async () => {
  const response = (status, body) => () =>
    Promise.resolve({ status, ok: status < 300, json: () => Promise.resolve(body) });
  assert.deepEqual(await githubApi("/x", { token: "t", request: response(200, { a: 1 }) }), { a: 1 });
  assert.equal(await githubApi("/x", { token: "t", request: response(404) }), null);
  await assert.rejects(githubApi("/x", { token: "t", request: response(500) }), /HTTP 500/u);
});

test("expired runs and malformed file records cannot authorize reuse", async () => {
  const expired = scenario({
    runs: [run(800, previous, { created_at: new Date(0).toISOString() })],
    comparison: compare("ahead"),
  });
  const invalid = scenario({ comparison: compare("ahead", [undefined]) });
  await Promise.all(
    [expired, invalid].map(async ({ api }) => {
      const result = await plan({ config, context, api, inputs });
      assert.ok(Object.values(result.jobs).every(Boolean));
    }),
  );
});

test("maxAgeHours lets slow workflows reuse older evidence and reports expiry", async () => {
  const hoursAgo = (hours) => new Date(Date.now() - hours * 60 * 60 * 1000).toISOString();
  const overnight = [run(800, previous, { created_at: hoursAgo(10) })];

  const defaultWindow = scenario({ runs: overnight, comparison: compare("ahead", ["src/a.ts"]) });
  const expired = await plan({ config, context, api: defaultWindow.api, inputs });
  assert.ok(Object.values(expired.jobs).every(Boolean));
  assert.equal(expired.reasons.docs, "No run of this pull request in the last 4 hours passed this job.");
  assert.ok(!defaultWindow.requested.some((path) => path.includes("/jobs?")), "expired runs are not inspected");

  const slow = loadConfig({
    workflow: "ci.yml",
    maxAgeHours: 24,
    shared: ["pnpm-lock.yaml"],
    jobs: {
      lint: { paths: ["src/**"] },
      apple: { name: "Apple build", paths: ["apple/**"] },
    },
  });
  const extended = scenario({
    runs: overnight,
    jobResults: { 800: jobs(previous, { lint: "success", "Apple build": "success" }) },
    comparison: compare("ahead", ["src/a.ts"]),
  });
  const reused = await plan({ config: slow, context, api: extended.api, inputs });
  assert.deepEqual(reused.jobs, { lint: true, apple: false });
  assert.match(reused.reasons.apple, /Reusing the success of ccccccc in run 800/u);

  const stale = scenario({ runs: [run(800, previous, { created_at: hoursAgo(25) })], comparison: {} });
  const rerun = await plan({ config: slow, context, api: stale.api, inputs });
  assert.deepEqual(rerun.jobs, { lint: true, apple: true });
  assert.equal(rerun.reasons.apple, "No run of this pull request in the last 24 hours passed this job.");

  const hourly = loadConfig({ workflow: "ci.yml", maxAgeHours: 1, jobs: { lint: { paths: ["src/**"] } } });
  const lastHour = scenario({ runs: [run(800, previous, { created_at: hoursAgo(2) })], comparison: {} });
  const hourlyPlan = await plan({ config: hourly, context, api: lastHour.api, inputs });
  assert.equal(hourlyPlan.reasons.lint, "No run of this pull request in the last hour passed this job.");
});

test("invalid or future run creation times are not reported as expired", async () => {
  const undated = "No earlier run of this pull request with a valid creation time passed this job.";
  const times = ["not a date", new Date(Date.now() + 60 * 60 * 1000).toISOString()];
  await Promise.all(
    times.map(async (created_at) => {
      const { api, requested } = scenario({ runs: [run(800, previous, { created_at })], comparison: {} });
      const result = await plan({ config, context, api, inputs });
      assert.ok(Object.values(result.jobs).every(Boolean), created_at);
      assert.equal(result.reasons.docs, undated, created_at);
      assert.ok(!requested.some((path) => path.includes("/jobs?")), created_at);
    }),
  );
});

const workspace = JSON.parse(readFileSync(new URL("./fixtures/workspace-impact.json", import.meta.url), "utf8"));
const mapped = {
  workflow: "ci.yml",
  impact: "quality-impact.json",
  jobs: {
    lint: { node: "build" },
    test: { node: "cli", name: ["Test (20)", "Test (22)"] },
    docs: { node: "browser", name: "Docs", paths: ["screens/**"] },
    publish: { node: "audit" },
  },
};

test("workspace impact includes prerequisites and transitive consumers without invalidating siblings", async () => {
  const policy = loadConfig(mapped, workspace);
  const cases = [
    ["tests/mobile.ts", [true, false, true, true]],
    ["crates/main.rs", [true, true, false, true]],
    ["packages/core.ts", [true, true, true, true]],
    ["screens/test.png", [false, false, true, true]],
    ["README.md", [false, false, false, true]],
    ["notes/a.md", [false, false, false, true]],
    ["README.md/extra", [true, true, true, true]],
    ["pnpm-lock.yaml", [true, true, true, true]],
    ["quality-impact.json", [true, true, true, true]],
  ];
  await Promise.all(
    cases.map(async ([file, expected]) => {
      const { api } = scenario({ comparison: compare("ahead", [file]) });
      const result = await plan({ config: policy, context, api });
      assert.deepEqual(Object.values(result.jobs), expected, file);
    }),
  );
});

test("invalid impact mappings cannot authorize reuse", () => {
  assert.throws(() => loadConfig(mapped), /impact graph/u);
  assert.throws(() => loadConfig({ ...mapped, impact: "../graph.json" }, workspace), /Invalid impact path/u);
  assert.throws(() => loadConfig({ ...mapped, impact: "a/ /graph.json" }, workspace), /Invalid impact path/u);
  assert.throws(() => loadConfig({ ...mapped, jobs: { lint: { node: "absent" } } }, workspace), /Unknown impact node/u);
  const graph = structuredClone(workspace);
  graph.nodes.build.depends_on = ["browser"];
  assert.throws(() => loadConfig(mapped, graph), /Cycle/u);
});

test("impact node outputs are exact files with one producer and never inputs", () => {
  const withOutputs = (outputs) => {
    const graph = structuredClone(workspace);
    for (const [id, list] of Object.entries(outputs)) graph.nodes[id].outputs = list;
    return graph;
  };
  const policy = loadConfig(mapped, withOutputs({ site: ["dist/site/index.html", "dist/site/index.html"] }));
  assert.deepEqual(policy, loadConfig(mapped, workspace));
  assert.ok(!Object.values(policy.jobs).some((job) => job.inputs?.includes("dist/site/index.html")));
  assert.throws(() => loadConfig(mapped, withOutputs({ site: ["dist/"] })), /Invalid impact path: dist\//u);
  assert.throws(() => loadConfig(mapped, withOutputs({ site: ["dist/*.html"] })), /Invalid impact path/u);
  assert.throws(() => loadConfig(mapped, withOutputs({ site: ["../out.txt"] })), /Invalid impact path/u);
  assert.throws(() => loadConfig(mapped, withOutputs({ site: "dist/a.txt" })), /site\.outputs must be a list/u);
  assert.throws(
    () => loadConfig(mapped, withOutputs({ build: ["dist/a.txt"], site: ["dist/a.txt"] })),
    /Duplicate output dist\/a\.txt from build and site/u,
  );
});

test("impact nodes without inputs need paths or fresh", () => {
  const graph = structuredClone(workspace);
  graph.nodes.empty = { command: "pnpm" };
  const only = (job) => loadConfig({ workflow: "ci.yml", impact: "quality-impact.json", jobs: { a: job } }, graph);
  assert.throws(() => only({ node: "empty" }), /impact node empty, which has no inputs.*"fresh": true/u);
  assert.equal(only({ node: "empty", fresh: true }).jobs.a.fresh, true);
  assert.deepEqual(only({ node: "empty", paths: ["src/**"] }).jobs.a.paths, ["src/**"]);
  assert.equal(only({ node: "audit" }).jobs.a.fresh, true);
  assert.ok(only({ node: "cli" }).jobs.a.inputs.includes("crates/"));
});

const multi = {
  workflow: "ci.yml",
  impact: "quality-impact.json",
  jobs: {
    combo: { nodes: ["cli", "browser"], name: "lint" },
    test: { node: "cli", name: ["Test (20)", "Test (22)"] },
  },
};

test("a job mapped to several impact nodes reads the union of their inputs", async () => {
  const policy = loadConfig(multi, workspace);
  assert.deepEqual(new Set(policy.jobs.combo.inputs), new Set(["crates/", "packages/", "tests/", "apps/site/"]));
  assert.equal(policy.jobs.combo.fresh, false);
  const cases = [
    ["crates/main.rs", [true, true]],
    ["tests/mobile.ts", [true, false]],
    ["apps/site/index.astro", [true, false]],
    ["packages/core.ts", [true, true]],
    ["README.md", [false, false]],
  ];
  await Promise.all(
    cases.map(async ([file, expected]) => {
      const { api } = scenario({ comparison: compare("ahead", [file]) });
      const result = await plan({ config: policy, context, api });
      assert.deepEqual(Object.values(result.jobs), expected, file);
    }),
  );
});

function singleJobPolicy(job, graph = workspace) {
  return loadConfig({ workflow: "ci.yml", impact: "quality-impact.json", jobs: { a: job } }, graph);
}

test("several impact nodes propagate fresh from any node or prerequisite", () => {
  assert.equal(singleJobPolicy({ nodes: ["cli", "audit"] }).jobs.a.fresh, true);
  const graph = structuredClone(workspace);
  graph.nodes.generate = { command: "pnpm", always: true };
  graph.nodes.cli.depends_on = ["build", "generate"];
  assert.equal(singleJobPolicy({ nodes: ["browser", "cli"] }, graph).jobs.a.fresh, true);
  assert.equal(singleJobPolicy({ nodes: ["browser"] }, graph).jobs.a.fresh, false);
  assert.equal(singleJobPolicy({ node: "cli" }, graph).jobs.a.fresh, true);
});

test("invalid node lists cannot authorize reuse", () => {
  assert.throws(() => singleJobPolicy({ node: "cli", nodes: ["browser"] }), /jobs\.a sets both "node" and "nodes"/u);
  assert.throws(() => singleJobPolicy({ nodes: [] }), /jobs\.a\.nodes must list at least one/u);
  assert.throws(() => singleJobPolicy({ nodes: "cli" }), /jobs\.a\.nodes must be a list of non-empty strings/u);
  assert.throws(() => singleJobPolicy({ nodes: ["cli", ""] }), /jobs\.a\.nodes must be a list of non-empty strings/u);
  assert.throws(() => singleJobPolicy({ nodes: ["cli", 1] }), /jobs\.a\.nodes must be a list of non-empty strings/u);
  assert.throws(() => singleJobPolicy({ nodes: ["cli", "cli"] }), /jobs\.a\.nodes lists "cli" twice/u);
  assert.throws(() => singleJobPolicy({ nodes: ["cli", "absent"] }), /Unknown impact node absent for a/u);
  assert.throws(
    () => loadConfig({ workflow: "ci.yml", jobs: { a: { nodes: ["cli"] } } }),
    /jobs\.a\.nodes requires a top-level "impact"/u,
  );
  const graph = structuredClone(workspace);
  graph.nodes.empty = { command: "pnpm" };
  graph.nodes.blank = { command: "pnpm" };
  assert.throws(
    () => singleJobPolicy({ nodes: ["empty", "blank"] }, graph),
    /impact nodes empty, blank, which have no inputs/u,
  );
  assert.deepEqual(singleJobPolicy({ nodes: ["empty", "blank"], paths: ["src/**"] }, graph).jobs.a.paths, ["src/**"]);
});

// Lanes, steps and needs.

const jobsPath = (id) => `${prefix}/actions/runs/${id}/jobs?filter=latest&per_page=100`;

function stepRecord(name, sha, conclusion, steps) {
  return {
    name,
    conclusion,
    head_sha: sha,
    ...(steps && {
      steps: Object.entries(steps).map(([stepName, stepConclusion], index) => ({
        name: stepName,
        conclusion: stepConclusion,
        number: index + 1,
      })),
    }),
  };
}

const laneConfig = loadConfig({
  workflow: "ci.yml",
  ignore: ["**/*.md"],
  jobs: {
    lint: { paths: ["src/**"] },
    test: {
      paths: ["src/**", "tests/**"],
      lanes: {
        node20: { name: "Test (20)", matrix: { node: 20 } },
        node22: { name: "Test (22)", matrix: { node: 22, experimental: true }, paths: ["node22/**"] },
      },
    },
  },
});

const lanesPassed = (sha) => jobs(sha, { lint: "success", "Test (20)": "success", "Test (22)": "success" });
const lane20 = { node: 20, lane: "node20" };
const lane22 = { node: 22, experimental: true, lane: "node22" };

test("lanes keep their display names and matrix values", () => {
  assert.deepEqual(laneConfig.jobs.test.names, ["Test (20)", "Test (22)"]);
  assert.deepEqual(laneConfig.jobs.test.lanes.node22, {
    name: "Test (22)",
    matrix: { node: 22, experimental: true },
    paths: ["node22/**"],
    fresh: false,
  });
  assert.equal(laneConfig.jobs.test.name, undefined);
});

test("a lane input reruns only that lane and narrows the matrix", async () => {
  const { api } = scenario({
    jobResults: { 800: lanesPassed(previous) },
    comparison: compare("ahead", ["node22/setup.ts"]),
  });
  const result = await plan({ config: laneConfig, context, api, inputs });
  assert.equal(result.full, false);
  assert.deepEqual(result.jobs, { lint: false, test: true });
  assert.deepEqual(result.matrix, { test: { include: [lane22] } });
  assert.deepEqual(result.steps, {});
  assert.deepEqual(
    result.units.test.map(({ lane, run: selected }) => [lane, selected]),
    [
      ["node20", false],
      ["node22", true],
    ],
  );
  assert.match(result.units.test[1].reason, /node22\/setup\.ts changed since ccccccc/u);
  assert.equal(result.reasons.test, "Runs lane node22.");
  assert.equal(result.units.lint, undefined);
});

test("job inputs rerun every lane and an unselected job keeps a valid matrix", async () => {
  const changed = await plan({
    config: laneConfig,
    context,
    api: scenario({ jobResults: { 800: lanesPassed(previous) }, comparison: compare("ahead", ["tests/a.ts"]) }).api,
    inputs,
  });
  assert.deepEqual(changed.matrix.test.include, [lane20, lane22]);
  const reused = await plan({
    config: laneConfig,
    context,
    api: scenario({ jobResults: { 800: lanesPassed(previous) }, comparison: compare("identical") }).api,
    inputs,
  });
  assert.deepEqual(reused.jobs, { lint: false, test: false });
  assert.deepEqual(reused.matrix.test.include, [lane20, lane22]);
  assert.match(reused.reasons.test, /Reusing the success of ccccccc in run 800/u);
});

test("a failed lane retries alone while passed lanes reuse their results", async () => {
  const { api } = scenario({
    jobResults: { 800: jobs(previous, { lint: "success", "Test (20)": "success", "Test (22)": "failure" }) },
    comparison: compare("identical"),
  });
  const result = await plan({ config: laneConfig, context, api, inputs });
  assert.deepEqual(result.jobs, { lint: false, test: true });
  assert.deepEqual(result.matrix.test.include, [lane22]);
  assert.match(result.units.test[1].reason, /Run 800 did not pass lane "Test \(22\)"/u);
});

test("a lane left out of a partial matrix falls back to its own older success", async () => {
  const { api, requested } = scenario({
    runs: [run(800, previous), run(700, older)],
    jobResults: {
      800: jobs(previous, { lint: "success", "Test (22)": "success" }),
      700: lanesPassed(older),
    },
    comparison: { ...compare("identical"), ...compare("ahead", ["README.md"], older) },
  });
  const result = await plan({ config: laneConfig, context, api, inputs });
  assert.deepEqual(result.jobs, { lint: false, test: false });
  assert.match(result.units.test[0].reason, /Reusing the success of ddddddd in run 700/u);
  assert.match(result.units.test[1].reason, /Reusing the success of ccccccc in run 800/u);
  assert.ok(requested.includes(`${prefix}/compare/${older}...${head}`));
});

test("a lane missing from an older success and every newer run still runs", async () => {
  const { api } = scenario({
    runs: [run(800, previous)],
    jobResults: { 800: jobs(previous, { lint: "success", "Test (22)": "success" }) },
    comparison: compare("identical"),
  });
  const result = await plan({ config: laneConfig, context, api, inputs });
  assert.deepEqual(result.matrix.test.include, [lane20]);
  assert.match(result.units.test[0].reason, /No earlier run of this pull request passed this lane/u);
});

test("a matrix skipped as a whole falls back to older lane results", async () => {
  const skipped = jobs(previous, { lint: "success" });
  skipped.jobs.push({ name: "test", conclusion: "skipped", head_sha: previous });
  const { api } = scenario({
    runs: [run(800, previous), run(700, older)],
    jobResults: { 800: skipped, 700: lanesPassed(older) },
    comparison: { ...compare("identical"), ...compare("ahead", ["node22/a.ts"], older) },
  });
  const result = await plan({ config: laneConfig, context, api, inputs });
  assert.deepEqual(result.matrix.test.include, [lane22]);
  assert.match(result.units.test[0].reason, /ddddddd/u);
});

const expressionLanes = {
  workflow: "ci.yml",
  ignore: ["**/*.md"],
  jobs: {
    lint: { paths: ["src/**"] },
    test: {
      skippedName: "matrix.node",
      paths: ["src/**", "tests/**"],
      lanes: {
        node20: { name: "Test (20)", matrix: { node: 20 } },
        node22: { name: "Test (22)", matrix: { node: 22, experimental: true } },
      },
    },
  },
};

test("skippedName is opt-in, needs lanes and cannot reuse a display name", () => {
  assert.equal(loadConfig(expressionLanes).jobs.test.skippedName, "matrix.node");
  assert.equal(laneConfig.jobs.test.skippedName, undefined);
  const withTest = (testJob) => ({ ...expressionLanes, jobs: { ...expressionLanes.jobs, test: testJob } });
  assert.throws(
    () => loadConfig(withTest({ name: "Test", paths: ["src/**"], skippedName: "x" })),
    /skippedName requires jobs\.test\.lanes/u,
  );
  for (const skippedName of ["", " ", 3]) {
    assert.throws(() => loadConfig(withTest({ ...expressionLanes.jobs.test, skippedName })), /skippedName must be/u);
  }
  const another = {
    skippedName: "matrix.node",
    paths: ["src/**"],
    lanes: { extra: { name: "Extra", matrix: { node: 24 } } },
  };
  assert.throws(
    () => loadConfig({ ...expressionLanes, jobs: { ...expressionLanes.jobs, another } }),
    /is also a display name/u,
  );
  for (const skippedName of ["lint", "Test (20)"]) {
    assert.throws(() => loadConfig(withTest({ ...expressionLanes.jobs.test, skippedName })), /is also a display name/u);
  }
});

const skippedConfig = loadConfig(expressionLanes);
const skippedRun = (sha) => jobs(sha, { lint: "success", "matrix.node": "skipped" });

// Only the skipped conclusion marks the matrix absent. Any other result under that name reruns it.
for (const conclusion of ["success", "failure", "cancelled"]) {
  test(`a ${conclusion} result under the skippedName reruns the matrix`, async () => {
    const { api } = scenario({
      runs: [run(800, previous), run(700, older)],
      jobResults: { 800: jobs(previous, { lint: "success", "matrix.node": conclusion }), 700: lanesPassed(older) },
      comparison: { ...compare("identical"), ...compare("ahead", ["README.md"], older) },
    });
    const result = await plan({ config: skippedConfig, context, api, inputs });
    assert.deepEqual(result.matrix.test.include, [lane20, lane22]);
    assert.match(result.units.test[0].reason, /Run 800 did not pass lane "Test \(20\)"/u);
  });
}

test("a matrix skipped under its skippedName looks past consecutive skips, and never counts as a pass", async () => {
  const third = "f".repeat(40);
  const history = (oldest, changedFiles = ["README.md"]) =>
    scenario({
      runs: [run(850, third), run(800, previous), run(700, older)],
      jobResults: { 850: skippedRun(third), 800: skippedRun(previous), 700: oldest },
      comparison: { ...compare("identical", [], third), ...compare("ahead", changedFiles, older) },
    });

  const reused = await plan({ config: skippedConfig, context, api: history(lanesPassed(older)).api, inputs });
  assert.deepEqual(reused.jobs, { lint: false, test: false });
  assert.match(reused.units.test[0].reason, /Reusing the success of ddddddd in run 700/u);

  const failed = await plan({
    config: skippedConfig,
    context,
    api: history(jobs(older, { lint: "success", "Test (20)": "success", "Test (22)": "failure" })).api,
    inputs,
  });
  assert.deepEqual(failed.matrix.test.include, [lane22]);
  assert.match(failed.units.test[1].reason, /Run 700 did not pass lane "Test \(22\)"/u);

  const changed = await plan({
    config: skippedConfig,
    context,
    api: history(lanesPassed(older), ["tests/a.ts"]).api,
    inputs,
  });
  assert.deepEqual(changed.matrix.test.include, [lane20, lane22]);
  assert.match(changed.units.test[0].reason, /tests\/a\.ts changed since ddddddd/u);

  const conflicting = skippedRun(previous);
  conflicting.jobs.push({ name: "matrix.node", conclusion: "failure", head_sha: previous });
  const conflict = scenario({
    runs: [run(800, previous), run(700, older)],
    jobResults: { 800: conflicting, 700: lanesPassed(older) },
    comparison: { ...compare("identical"), ...compare("ahead", ["README.md"], older) },
  });
  const ambiguous = await plan({ config: skippedConfig, context, api: conflict.api, inputs });
  assert.deepEqual(ambiguous.matrix.test.include, [lane20, lane22]);
  assert.match(ambiguous.units.test[0].reason, /reported "matrix.node" more than once/u);

  // Without the opt-in, the unexpanded name is unknown and the matrix runs again.
  const { api } = scenario({
    runs: [run(800, previous), run(700, older)],
    jobResults: { 800: skippedRun(previous), 700: lanesPassed(older) },
    comparison: { ...compare("identical"), ...compare("ahead", ["README.md"], older) },
  });
  const unmapped = await plan({ config: laneConfig, context, api, inputs });
  assert.deepEqual(unmapped.matrix.test.include, [lane20, lane22]);
});

test("duplicate lane results are ambiguous", async () => {
  const results = lanesPassed(previous);
  results.jobs.push({ name: "Test (20)", conclusion: "success", head_sha: previous });
  const { api } = scenario({ jobResults: { 800: results }, comparison: compare("identical") });
  const result = await plan({ config: laneConfig, context, api, inputs });
  assert.deepEqual(result.matrix.test.include, [lane20]);
  assert.match(result.units.test[0].reason, /reported "Test \(20\)" more than once/u);
});

const stepped = loadConfig({
  workflow: "ci.yml",
  ignore: ["**/*.md"],
  jobs: {
    check: {
      name: "Check",
      paths: ["package.json"],
      steps: {
        build: { name: "Build", paths: ["src/**"] },
        unit: { name: "Unit tests", paths: ["tests/unit/**"], needs: ["build"] },
        e2e: { name: "End-to-end", paths: ["tests/e2e/**"], needs: ["build"] },
        lint: { name: "Lint", paths: ["eslint.config.js"] },
      },
    },
  },
});

const passedSteps = {
  "Set up job": "success",
  Install: "success",
  Build: "success",
  "Unit tests": "success",
  "End-to-end": "success",
  Lint: "success",
  "Complete job": "success",
};

function checkRun(sha, conclusion = "success", overrides = {}) {
  return { jobs: [stepRecord("Check", sha, conclusion, { ...passedSteps, ...overrides })] };
}

async function planSteps({ results = { 800: checkRun(previous) }, runs, comparison, policy = stepped }) {
  const fixtureApi = scenario({ runs, jobResults: results, comparison });
  return { result: await plan({ config: policy, context, api: fixtureApi.api, inputs }), ...fixtureApi };
}

test("steps are stored with their names, inputs and needs", () => {
  assert.deepEqual(stepped.jobs.check.names, ["Check"]);
  assert.deepEqual(stepped.jobs.check.steps.unit, {
    name: "Unit tests",
    paths: ["tests/unit/**"],
    fresh: false,
    needs: ["build"],
  });
  assert.deepEqual(stepped.jobs.check.steps.lint, { name: "Lint", paths: ["eslint.config.js"], fresh: false });
  const defaults = loadConfig({ workflow: "ci.yml", jobs: { a: { steps: { build: { paths: ["src/**"] } } } } });
  assert.equal(defaults.jobs.a.steps.build.name, "build");
});

test("a changed step input reruns that step and the prerequisites it needs, not its siblings", async () => {
  const { result } = await planSteps({ comparison: compare("ahead", ["tests/unit/a.test.ts"]) });
  assert.deepEqual(result.jobs, { check: true });
  assert.deepEqual(result.steps, { check: { build: true, unit: true, e2e: false, lint: false } });
  assert.deepEqual(result.matrix, {});
  const reasons = Object.fromEntries(result.units.check.map((unit) => [unit.step, unit.reason]));
  assert.equal(reasons.build, "The step unit needs it and runs.");
  assert.match(reasons.unit, /tests\/unit\/a\.test\.ts changed since ccccccc/u);
  assert.match(reasons.e2e, /Reusing the success of ccccccc/u);
  assert.equal(result.reasons.check, "Runs step build, step unit.");
});

test("a changed prerequisite reruns every step that needs it", async () => {
  const { result } = await planSteps({ comparison: compare("ahead", ["src/index.ts"]) });
  assert.deepEqual(result.steps.check, { build: true, unit: true, e2e: true, lint: false });
  const reasons = Object.fromEntries(result.units.check.map((unit) => [unit.step, unit.reason]));
  assert.equal(reasons.unit, "Needs step build, which runs.");
  assert.equal(reasons.e2e, "Needs step build, which runs.");
});

test("job inputs and shared inputs rerun every step; ignored files reuse them all", async () => {
  await Promise.all(
    ["package.json", "pnpm-lock.yaml", ".github/workflows/ci.yml", "mystery.txt"].map(async (file) => {
      const { result } = await planSteps({ comparison: compare("ahead", [file]) });
      assert.deepEqual(result.steps.check, { build: true, unit: true, e2e: true, lint: true }, file);
    }),
  );
  const { result } = await planSteps({ comparison: compare("ahead", ["README.md"]) });
  assert.deepEqual(result.jobs, { check: false });
  assert.deepEqual(result.steps.check, { build: false, unit: false, e2e: false, lint: false });
  assert.match(result.reasons.check, /Reusing the success of ccccccc in run 800; no input changed/u);
});

test("a failed configured step retries alone", async () => {
  const { result } = await planSteps({
    results: { 800: checkRun(previous, "failure", { Lint: "failure", "Complete job": "success" }) },
    comparison: compare("identical"),
  });
  assert.deepEqual(result.steps.check, { build: false, unit: false, e2e: false, lint: true });
  assert.match(result.units.check[3].reason, /Run 800 did not pass step "Lint"/u);
});

test("a failed prerequisite step retries with every step that needs it", async () => {
  const { result } = await planSteps({
    results: {
      800: checkRun(previous, "failure", { Build: "failure", "Unit tests": "skipped", "End-to-end": "skipped" }),
    },
    runs: [run(800, previous)],
    comparison: compare("identical"),
  });
  assert.deepEqual(result.steps.check, { build: true, unit: true, e2e: true, lint: false });
});

test("failures outside configured steps, cancellations and incomplete records rerun every step", async () => {
  const cases = [
    checkRun(previous, "failure", { Install: "failure", Build: "skipped" }),
    checkRun(previous, "cancelled"),
    checkRun(previous, "cancelled", { Build: "failure" }),
    checkRun(previous, "success", { Build: "failure" }),
    checkRun(previous, null),
    checkRun(previous, "failure"),
    { jobs: [stepRecord("Check", previous, "success")] },
    { jobs: [stepRecord("Check", older, "success", passedSteps)] },
  ];
  await Promise.all(
    cases.map(async (results, index) => {
      const { result } = await planSteps({ results: { 800: results }, comparison: compare("identical") });
      assert.deepEqual(result.steps.check, { build: true, unit: true, e2e: true, lint: true }, String(index));
    }),
  );
});

test("a configured step missing from a record that ran is retried", async () => {
  const steps = Object.fromEntries(Object.entries(passedSteps).filter(([name]) => name !== "End-to-end"));
  const { result } = await planSteps({
    results: { 800: { jobs: [stepRecord("Check", previous, "success", steps)] } },
    comparison: compare("identical"),
  });
  assert.deepEqual(result.steps.check, { build: true, e2e: true, unit: false, lint: false });
  assert.match(result.units.check[2].reason, /did not pass step "End-to-end"/u);
});

test("a skipped step falls back to the older run where it passed", async () => {
  const { result, requested } = await planSteps({
    runs: [run(800, previous), run(700, older)],
    results: { 800: checkRun(previous, "success", { Lint: "skipped" }), 700: checkRun(older) },
    comparison: { ...compare("identical"), ...compare("ahead", ["README.md"], older) },
  });
  assert.deepEqual(result.steps.check, { build: false, unit: false, e2e: false, lint: false });
  assert.match(result.units.check[3].reason, /Reusing the success of ddddddd in run 700/u);
  assert.ok(requested.includes(jobsPath(700)));
});

test("a skipped step compares against its own older baseline", async () => {
  const { result } = await planSteps({
    runs: [run(800, previous), run(700, older)],
    results: { 800: checkRun(previous, "success", { Lint: "skipped" }), 700: checkRun(older) },
    comparison: { ...compare("identical"), ...compare("ahead", ["eslint.config.js"], older) },
  });
  assert.deepEqual(result.steps.check, { build: false, unit: false, e2e: false, lint: true });
  assert.match(result.units.check[3].reason, /eslint\.config\.js changed since ddddddd/u);
});

test("a skipped job record lets every step look further back", async () => {
  const { result } = await planSteps({
    runs: [run(800, previous), run(700, older)],
    results: { 800: { jobs: [stepRecord("Check", previous, "skipped", {})] }, 700: checkRun(older) },
    comparison: compare("ahead", ["README.md"], older),
  });
  assert.deepEqual(result.jobs, { check: false });
});

test("a duplicated step name is ambiguous and never falls back", async () => {
  const record = checkRun(previous);
  record.jobs[0].steps.push({ name: "Unit tests", conclusion: "success", number: 99 });
  const { result, requested } = await planSteps({
    runs: [run(800, previous), run(700, older)],
    results: { 800: record, 700: checkRun(older) },
    comparison: compare("identical"),
  });
  assert.deepEqual(result.steps.check, { build: true, unit: true, e2e: false, lint: false });
  assert.match(result.units.check[1].reason, /reported step "Unit tests" more than once/u);
  assert.ok(!requested.includes(jobsPath(700)));
});

test("fresh steps always run and keep the job selected", async () => {
  const policy = loadConfig({
    workflow: "ci.yml",
    jobs: { check: { name: "Check", steps: { Build: { paths: ["src/**"] }, audit: { name: "Lint", fresh: true } } } },
  });
  const { result } = await planSteps({ policy, comparison: compare("identical") });
  assert.deepEqual(result.steps.check, { Build: false, audit: true });
  assert.equal(result.units.check[1].reason, "Fresh steps always run.");
  assert.equal(result.jobs.check, true);
});

const laneSteps = loadConfig({
  workflow: "ci.yml",
  jobs: {
    test: {
      paths: ["src/**"],
      lanes: {
        linux: { name: "Test (linux)", matrix: { os: "ubuntu-latest" } },
        mac: { name: "Test (mac)", matrix: { os: "macos-latest" }, paths: ["mac/**"] },
      },
      steps: { unit: { name: "Unit", paths: ["tests/**"] }, smoke: { name: "Smoke", paths: ["smoke/**"] } },
    },
  },
});

function laneStepRuns(sha, mac = {}) {
  const steps = { Checkout: "success", Unit: "success", Smoke: "success" };
  return {
    jobs: [
      stepRecord("Test (linux)", sha, "success", steps),
      stepRecord("Test (mac)", sha, mac.conclusion ?? "success", { ...steps, ...mac.steps }),
    ],
  };
}

test("steps inside lanes are selected per lane", async () => {
  const { result } = await planSteps({
    policy: laneSteps,
    results: { 800: laneStepRuns(previous) },
    comparison: compare("ahead", ["mac/brew.sh"]),
  });
  assert.deepEqual(result.steps, {
    test: { linux: { unit: false, smoke: false }, mac: { unit: true, smoke: true } },
  });
  assert.deepEqual(result.matrix, { test: { include: [{ os: "macos-latest", lane: "mac" }] } });
  assert.equal(result.units.test.length, 4);

  const smoke = await planSteps({
    policy: laneSteps,
    results: { 800: laneStepRuns(previous) },
    comparison: compare("ahead", ["smoke/run.sh"]),
  });
  assert.deepEqual(smoke.result.steps.test, {
    linux: { unit: false, smoke: true },
    mac: { unit: false, smoke: true },
  });
  assert.equal(smoke.result.matrix.test.include.length, 2);
});

test("a failed step in one lane retries only in that lane", async () => {
  const { result } = await planSteps({
    policy: laneSteps,
    results: { 800: laneStepRuns(previous, { conclusion: "failure", steps: { Smoke: "failure" } }) },
    comparison: compare("identical"),
  });
  assert.deepEqual(result.steps.test, {
    linux: { unit: false, smoke: false },
    mac: { unit: false, smoke: true },
  });
  assert.deepEqual(result.matrix.test.include, [{ os: "macos-latest", lane: "mac" }]);
  assert.match(result.units.test[3].reason, /Run 800 did not pass step "Smoke"/u);
});

const pipeline = loadConfig({
  workflow: "ci.yml",
  jobs: {
    build: { paths: ["src/**"] },
    unit: { paths: ["tests/unit/**"], needs: ["build"] },
    e2e: { paths: ["tests/e2e/**"], needs: ["build"] },
    preview: { paths: ["deploy/**"], needs: ["e2e"] },
  },
});

const pipelinePassed = (sha, overrides = {}) =>
  jobs(sha, { build: "success", unit: "success", e2e: "success", preview: "success", ...overrides });

function planPipeline(comparison, results = { 800: pipelinePassed(previous) }) {
  return plan({ config: pipeline, context, api: scenario({ jobResults: results, comparison }).api, inputs });
}

test("job needs are stored and validated", () => {
  assert.deepEqual(pipeline.jobs.unit.needs, ["build"]);
  assert.equal(pipeline.jobs.build.needs, undefined);
});

test("a dependent job pulls in its prerequisites without rerunning siblings", async () => {
  const result = await planPipeline(compare("ahead", ["tests/unit/a.ts"]));
  assert.deepEqual(result.jobs, { build: true, unit: true, e2e: false, preview: false });
  assert.equal(result.reasons.build, "The job unit needs it and runs.");
});

test("a changed prerequisite reruns its dependents transitively", async () => {
  const result = await planPipeline(compare("ahead", ["src/a.ts"]));
  assert.deepEqual(result.jobs, { build: true, unit: true, e2e: true, preview: true });
  assert.equal(result.reasons.unit, "Needs job build, which runs.");
  assert.equal(result.reasons.preview, "Needs job e2e, which runs.");
});

test("prerequisites are pulled in transitively", async () => {
  const result = await planPipeline(compare("ahead", ["deploy/a.yml"]));
  assert.deepEqual(result.jobs, { build: true, unit: false, e2e: true, preview: true });
  assert.equal(result.reasons.e2e, "The job preview needs it and runs.");
  assert.equal(result.reasons.build, "The job e2e needs it and runs.");
});

test("a retried prerequisite reruns everything that needs it, even after their own success", async () => {
  // A re-run of only the build job can fail while the latest attempts of its dependents passed.
  const result = await planPipeline(compare("identical"), { 800: pipelinePassed(previous, { build: "failure" }) });
  assert.deepEqual(result.jobs, { build: true, unit: true, e2e: true, preview: true });
  assert.match(result.reasons.build, /did not pass every required lane/u);
  assert.equal(result.reasons.unit, "Needs job build, which runs.");
  assert.equal(result.reasons.preview, "Needs job e2e, which runs.");
});

test("a needed job reruns every lane of a dependent, and a lane pulls in its prerequisite", async () => {
  const policy = loadConfig({
    workflow: "ci.yml",
    jobs: {
      build: { paths: ["src/**"] },
      test: {
        needs: ["build"],
        paths: ["tests/**"],
        lanes: { a: { name: "T (a)", matrix: { v: "a" } }, b: { name: "T (b)", matrix: { v: "b" }, paths: ["b/**"] } },
      },
    },
  });
  const results = { 800: jobs(previous, { build: "success", "T (a)": "success", "T (b)": "success" }) };
  const lane = await plan({
    config: policy,
    context,
    api: scenario({ jobResults: results, comparison: compare("ahead", ["b/x"]) }).api,
    inputs,
  });
  assert.deepEqual(lane.jobs, { build: true, test: true });
  assert.deepEqual(lane.matrix.test.include, [{ v: "b", lane: "b" }]);
  const build = await plan({
    config: policy,
    context,
    api: scenario({ jobResults: results, comparison: compare("ahead", ["src/x"]) }).api,
    inputs,
  });
  assert.deepEqual(build.matrix.test.include, [
    { v: "a", lane: "a" },
    { v: "b", lane: "b" },
  ]);
  assert.equal(build.reasons.test, "Needs job build, which runs.");
});

test("full runs select every lane and step", async () => {
  const { api, requested } = fixture({});
  const laneResult = await plan({ config: laneSteps, context: { ...context, eventName: "push" }, api, inputs });
  assert.equal(laneResult.full, true);
  assert.deepEqual(laneResult.steps.test, { linux: { unit: true, smoke: true }, mac: { unit: true, smoke: true } });
  assert.equal(laneResult.matrix.test.include.length, 2);
  assert.ok(laneResult.units.test.every((unit) => unit.run && unit.reason === "The push event runs every job."));
  assert.equal(laneResult.reasons.test, "The push event runs every job.");
  const failing = () => Promise.reject(new Error("GitHub API request failed (HTTP 502)"));
  const fallback = await plan({ config: stepped, context, api: failing, inputs });
  assert.equal(fallback.full, true);
  assert.deepEqual(fallback.steps.check, { build: true, unit: true, e2e: true, lint: true });
  assert.deepEqual(requested, []);
});

test("lane and step configuration is validated strictly", () => {
  const load = (entries) => loadConfig({ workflow: "ci.yml", jobs: entries });
  const lane = (extra = {}) => ({ name: "T (a)", paths: ["src/**"], ...extra });
  const cases = [
    [{ t: { name: "T", lanes: { a: lane() } } }, /jobs\.t sets both "name" and "lanes"/u],
    [{ t: { lanes: {} } }, /jobs\.t\.lanes must map at least one lane id/u],
    [{ t: { lanes: [] } }, /jobs\.t\.lanes must map at least one lane id/u],
    [{ t: { lanes: { "bad id": lane() } } }, /"bad id" in jobs\.t\.lanes is not a valid lane id/u],
    [{ t: { lanes: { toString: lane() } } }, /not a valid lane id/u],
    [{ t: { lanes: { a: "T (a)" } } }, /jobs\.t\.lanes\.a must be an object/u],
    [{ t: { lanes: { a: { paths: ["src/**"] } } } }, /jobs\.t\.lanes\.a\.name must be the lane's display name/u],
    [{ t: { lanes: { a: lane({ os: "linux" }) } } }, /jobs\.t\.lanes\.a has unknown field os/u],
    [{ t: { lanes: { a: lane({ matrix: [] }) } } }, /jobs\.t\.lanes\.a\.matrix must be an object/u],
    [{ t: { lanes: { a: lane({ matrix: { lane: "a" } }) } } }, /cannot set "lane"/u],
    [{ t: { lanes: { a: lane({ matrix: { "bad key": 1 } }) } } }, /matrix key "bad key" is not a valid matrix key/u],
    [{ t: { lanes: { a: lane({ matrix: { os: {} } }) } } }, /jobs\.t\.lanes\.a\.matrix\.os must be a string/u],
    [{ t: { lanes: { a: lane({ matrix: { n: Number.POSITIVE_INFINITY } }) } } }, /matrix\.n must be a string/u],
    [{ t: { lanes: { a: lane({ fresh: "yes" }) } } }, /jobs\.t\.lanes\.a\.fresh must be a boolean/u],
    [{ t: { lanes: { a: lane(), b: lane() } } }, /jobs\.t\.name lists "T \(a\)" twice/u],
    [{ lint: { paths: ["a"] }, t: { lanes: { a: lane({ name: "lint" }) } } }, /jobs\.t and jobs\.lint both use/u],
    [{ t: { lanes: { a: { name: "A" } } } }, /jobs\.t\.lanes\.a declares no inputs/u],
    [{ t: { steps: {} } }, /jobs\.t\.steps must map at least one step id/u],
    [{ t: { steps: { "a b": { paths: ["a"] } } } }, /"a b" in jobs\.t\.steps is not a valid step id/u],
    [{ t: { steps: { a: { run: "x", paths: ["a"] } } } }, /jobs\.t\.steps\.a has unknown field run/u],
    [{ t: { steps: { a: { name: " ", paths: ["a"] } } } }, /jobs\.t\.steps\.a\.name is empty/u],
    [
      { t: { steps: { a: { name: "Run", paths: ["a"] }, b: { name: "Run", paths: ["b"] } } } },
      /jobs\.t\.steps\.b and jobs\.t\.steps\.a both use the step name "Run"/u,
    ],
    [{ t: { steps: { a: { paths: ["a"] }, b: { name: "a", paths: ["b"] } } } }, /both use the step name "a"/u],
    [{ t: { steps: { a: { paths: ["a"], needs: ["zzz"] } } } }, /jobs\.t\.steps\.a\.needs lists unknown step "zzz"/u],
    [{ t: { steps: { a: { paths: ["a"], needs: ["a"] } } } }, /jobs\.t\.steps\.a\.needs lists itself/u],
    [
      { t: { steps: { a: { paths: ["a"], needs: ["b", "b"] }, b: { paths: ["b"] } } } },
      /jobs\.t\.steps\.a\.needs lists "b" twice/u,
    ],
    [
      { t: { steps: { a: { paths: ["a"], needs: ["b"] }, b: { paths: ["b"], needs: ["a"] } } } },
      /jobs\.t\.steps needs form a cycle: a -> b -> a/u,
    ],
    [{ t: { steps: { s: { fresh: 1, paths: ["a"] } } } }, /jobs\.t\.steps\.s\.fresh must be a boolean/u],
    [{ t: { steps: { s: {} } } }, /jobs\.t\.steps\.s declares no inputs/u],
    [
      { t: { lanes: { a: { name: "A" }, b: { name: "B", paths: ["b"] } }, steps: { s: {} } } },
      /jobs\.t\.steps\.s \(lane a\) declares no inputs/u,
    ],
    [{ a: { paths: ["a"], needs: ["zzz"] } }, /jobs\.a\.needs lists unknown job "zzz"/u],
    [{ a: { paths: ["a"], needs: ["plan"] } }, /jobs\.a\.needs lists unknown job "plan"/u],
    [{ a: { paths: ["a"], needs: ["a"] } }, /jobs\.a\.needs lists itself/u],
    [{ a: { paths: ["a"], needs: "b" } }, /jobs\.a\.needs must be a list of non-empty strings/u],
    [{ a: { paths: ["a"], needs: ["b", "b"] }, b: { paths: ["b"] } }, /jobs\.a\.needs lists "b" twice/u],
    [
      { a: { paths: ["a"], needs: ["b"] }, b: { paths: ["b"], needs: ["c"] }, c: { paths: ["c"], needs: ["a"] } },
      /jobs needs form a cycle: a -> b -> c -> a/u,
    ],
  ];
  for (const [entries, pattern] of cases) assert.throws(() => load(entries), pattern, JSON.stringify(entries));
  const lanesWithSteps = { lanes: { a: { name: "A" }, b: { name: "B" } }, steps: { s: { paths: ["s"] } } };
  assert.doesNotThrow(() => load({ t: lanesWithSteps }));
  assert.doesNotThrow(() => load({ t: { paths: ["src/**"], lanes: { a: { name: "A" } }, steps: { s: {} } } }));
});

test("lanes and steps map to impact nodes", () => {
  const policy = singleJobPolicy({
    lanes: { rust: { name: "Rust", node: "cli" }, audit: { name: "Audit", node: "audit" } },
    steps: { s: { nodes: ["browser"] } },
  });
  assert.ok(policy.jobs.a.lanes.rust.inputs.includes("crates/"));
  assert.equal(policy.jobs.a.lanes.audit.fresh, true);
  assert.ok(policy.jobs.a.steps.s.inputs.includes("tests/"));
  assert.throws(
    () => loadConfig({ workflow: "ci.yml", jobs: { a: { steps: { s: { node: "cli" } } } } }),
    /jobs\.a\.steps\.s\.node requires a top-level "impact"/u,
  );
  assert.throws(() => singleJobPolicy({ steps: { s: { node: "absent" } } }), /Unknown impact node absent/u);
});

test("outputs expose job, step and matrix selections as single-line JSON", async () => {
  const { result } = await planSteps({ comparison: compare("ahead", ["tests/unit/a|b.ts"]) });
  const lines = outputLines(result);
  const values = Object.fromEntries(
    lines.map((line) => [line.slice(0, line.indexOf("=")), line.slice(line.indexOf("=") + 1)]),
  );
  assert.deepEqual(JSON.parse(values.jobs), { check: true });
  assert.equal(values.full, "false");
  assert.deepEqual(JSON.parse(values.steps), { check: { build: true, unit: true, e2e: false, lint: false } });
  assert.deepEqual(JSON.parse(values.matrix), {});
  assert.equal(values["run-check"], "true");
  const selection = JSON.parse(values.selection);
  assert.equal(selection.version, 1);
  assert.deepEqual(selection.units.check[0], { step: "build", run: true, reason: "The step unit needs it and runs." });
  assert.ok(lines.every((line) => !line.includes("\n")));
  const summary = summaryMarkdown(result);
  assert.match(summary, /\| check \| run \| Runs step build, step unit\. \|/u);
  assert.match(summary, /\| check \/ unit \| run \| tests\/unit\/a\\\|b\.ts changed/u);
  assert.match(summary, /\| check \/ lint \| reuse \|/u);
});

// Large workflows: the jobs of one run arrive in pages of 100, up to 1000 records.

const pagedJobsPath = jobsPath(800);

function largeRecords(count, conclusions = allPassed) {
  const named = Object.entries(conclusions).map(([name, conclusion]) => ({ name, conclusion, head_sha: previous }));
  const filler = Array.from({ length: count - named.length }, (_, index) => ({
    name: `Extra ${index + 1}`,
    conclusion: "success",
    head_sha: previous,
  }));
  // Configured jobs come last, so their results sit on the final page.
  return [...filler, ...named].map((record, index) => ({ id: index + 1, ...record }));
}

function pagedScenario(records, edit = (pages) => pages) {
  const pages = [];
  for (let page = 1; page === 1 || (page - 1) * 100 < records.length; page += 1) {
    pages.push({ total_count: records.length, jobs: records.slice((page - 1) * 100, page * 100) });
  }
  const responses = { [runsPath]: { workflow_runs: [run(800, previous)] }, ...compare("identical") };
  edit(pages).forEach((body, index) => {
    responses[index === 0 ? pagedJobsPath : `${pagedJobsPath}&page=${index + 1}`] = body;
  });
  return fixture(responses);
}

test("job records spread over several pages authorize reuse up to 1000 jobs", async () => {
  const counts = [100, 101, 250, 1000];
  const runs = await Promise.all(
    counts.map(async (count) => {
      const { api, requested } = pagedScenario(largeRecords(count));
      return { count, requested, result: await plan({ config, context, api, inputs }) };
    }),
  );
  for (const { count, requested, result } of runs) {
    assert.equal(result.full, false, String(count));
    assert.deepEqual(result.jobs, { lint: false, test: false, docs: false, publish: true }, String(count));
    const pages = requested.filter((path) => path.startsWith(pagedJobsPath));
    assert.deepEqual(
      pages,
      Array.from({ length: Math.ceil(count / 100) }, (_, index) =>
        index === 0 ? pagedJobsPath : `${pagedJobsPath}&page=${index + 1}`,
      ),
      String(count),
    );
  }
});

test("a failure on a later page reruns that job", async () => {
  const { api } = pagedScenario(largeRecords(230, { ...allPassed, "Test (22)": "failure" }));
  const result = await plan({ config, context, api, inputs });
  assert.equal(result.full, false);
  assert.deepEqual(result.jobs, { lint: false, test: true, docs: false, publish: true });
});

test("inconsistent, incomplete or oversized job pages run every job", async () => {
  const cases = [
    ["more than 1000 jobs", largeRecords(150), (pages) => [{ ...pages[0], total_count: 1001 }], /limit of 1000/u],
    ["a negative count", largeRecords(50), () => [{ total_count: -1, jobs: [] }], /job count is invalid/u],
    ["a fractional count", largeRecords(50), (pages) => [{ ...pages[0], total_count: 50.5 }], /job count is invalid/u],
    ["a missing count on a full page", largeRecords(100), (pages) => [{ jobs: pages[0].jobs }], /count is missing/u],
    [
      "a count that changes between pages",
      largeRecords(150),
      (pages) => [pages[0], { ...pages[1], total_count: 151 }],
      /page 2 reports a different job count/u,
    ],
    [
      "a short middle page",
      largeRecords(250),
      (pages) => [pages[0], { ...pages[1], jobs: pages[1].jobs.slice(1) }, pages[2]],
      /page 2 lists 99 of 100/u,
    ],
    [
      "a first page longer than the count",
      largeRecords(10),
      (pages) => [{ ...pages[0], total_count: 8 }],
      /page 1 lists 10 of 8/u,
    ],
    [
      "a page longer than 100 jobs",
      largeRecords(150),
      (pages) => [{ ...pages[0], jobs: [...pages[0].jobs, ...pages[1].jobs] }],
      /more than 100 jobs/u,
    ],
    ["a missing page", largeRecords(150), (pages) => [pages[0], { message: "nope" }], /page 2 has no job list/u],
    [
      "a job listed on two pages",
      largeRecords(150),
      (pages) => [pages[0], { ...pages[1], jobs: [pages[0].jobs[0], ...pages[1].jobs.slice(1)] }],
      /job 1 is listed more than once/u,
    ],
    [
      "a job without an id across pages",
      largeRecords(150),
      (pages) => [pages[0], { ...pages[1], jobs: [{ ...pages[1].jobs[0], id: undefined }, ...pages[1].jobs.slice(1)] }],
      /no valid id/u,
    ],
    [
      "a duplicate id on one page",
      largeRecords(20),
      (pages) => [{ ...pages[0], jobs: [...pages[0].jobs.slice(0, -1), pages[0].jobs[0]] }],
      /job 1 is listed more than once/u,
    ],
  ];
  const runs = await Promise.all(
    cases.map(async ([label, records, edit, reason]) => {
      const { api, requested } = pagedScenario(records, edit);
      return { label, reason, requested, result: await plan({ config, context, api, inputs }) };
    }),
  );
  for (const { label, reason, requested, result } of runs) {
    assert.equal(result.full, true, label);
    assert.ok(Object.values(result.jobs).every(Boolean), label);
    assert.match(result.reasons.lint, /jobs of run 800 are unreadable/u, label);
    assert.match(result.reasons.lint, reason, label);
    assert.ok(requested.filter((path) => path.startsWith(pagedJobsPath)).length <= 10, label);
  }
});

test("an oversized run is rejected before reading further pages", async () => {
  const { api, requested } = pagedScenario(largeRecords(150), (pages) => [{ ...pages[0], total_count: 5000 }]);
  assert.equal((await plan({ config, context, api, inputs })).full, true);
  assert.deepEqual(
    requested.filter((path) => path.startsWith(pagedJobsPath)),
    [pagedJobsPath],
  );
});

// Observability: rerun and reuse counts, rerun causes and the estimated runner time saved.

const startedAt = Date.parse("2026-01-01T00:00:00Z");

function timed(item, seconds) {
  return {
    ...item,
    started_at: new Date(startedAt).toISOString(),
    completed_at: new Date(startedAt + seconds * 1000).toISOString(),
  };
}

// Adds a job duration and, for named steps, step durations to a step record.
function timedRecord(record, seconds, stepSeconds = {}) {
  const steps = record.steps?.map((step) =>
    Object.hasOwn(stepSeconds, step.name) ? timed(step, stepSeconds[step.name]) : step,
  );
  return timed({ ...record, ...(steps && { steps }) }, seconds);
}

test("metrics count reruns and reuses and sum the durations of reused jobs", async () => {
  const durations = { lint: 60, "Test (20)": 120, "Test (22)": 90, Docs: 30, "Publish dry run": 45 };
  const results = jobs(previous, allPassed);
  results.jobs = results.jobs.map((record) => timed(record, durations[record.name]));
  const { api } = scenario({ jobResults: { 800: results }, comparison: compare("identical") });
  const result = await plan({ config, context, api, inputs });
  assert.deepEqual(result.metrics, {
    jobs: { total: 4, rerun: 1, reused: 3 },
    units: { total: 4, rerun: 1, reused: 3 },
    misses: { fresh: 1 },
    // Both matrix records of test count as one reused job.
    saved: { seconds: 300, measured: 3, unmeasured: 0 },
  });
  const lines = outputLines(result);
  assert.deepEqual(lines.at(-1), `metrics=${JSON.stringify(result.metrics)}`);
  assert.deepEqual(JSON.parse(lines.find((line) => line.startsWith("selection=")).slice(10)).metrics, result.metrics);
  const summary = summaryMarkdown(result);
  assert.match(summary, /Reran 1 of 4 units and reused 3\. Estimated runner time saved: 5m from 3 reused results\./u);
  assert.match(summary, /\| fresh \| 1 \|/u);
});

test("broad reruns report previous runner time separately from savings", async () => {
  const results = jobs(previous, allPassed);
  results.jobs = results.jobs.map((record) => timed(record, 30));
  const { api } = scenario({ jobResults: { 800: results }, comparison: compare("ahead", ["pnpm-lock.yaml"]) });
  const result = await plan({ config, context, api, inputs });
  // Two matrix records, lint and docs. Exclude the fresh publish job.
  assert.deepEqual(result.metrics.broadReruns, { seconds: 120, measured: 3, unmeasured: 0 });
  assert.equal(result.metrics.saved.seconds, 0);
  assert.match(summaryMarkdown(result), /previously took 2m across 3 measured results/u);
});

test("metrics classify every rerun cause", async () => {
  const changed = await plan({
    config,
    context,
    api: scenario({ comparison: compare("ahead", ["src/a.ts"]) }).api,
    inputs,
  });
  assert.deepEqual(changed.metrics.misses, { "input-changed": 2, fresh: 1 });
  const shared = await plan({
    config,
    context,
    api: scenario({ comparison: compare("ahead", ["pnpm-lock.yaml"]) }).api,
    inputs,
  });
  assert.deepEqual(shared.metrics.misses, { "shared-input": 3, fresh: 1 });
  const unknown = await plan({
    config,
    context,
    api: scenario({ comparison: compare("ahead", ["mystery.txt"]) }).api,
    inputs,
  });
  assert.deepEqual(unknown.metrics.misses, { "unclassified-path": 3, fresh: 1 });
  const rebased = await plan({ config, context, api: scenario({ comparison: compare("diverged") }).api, inputs });
  assert.deepEqual(rebased.metrics.misses, { "comparison-unavailable": 3, fresh: 1 });
  const failed = await plan({
    config,
    context,
    api: scenario({
      jobResults: { 800: jobs(previous, { ...allPassed, lint: "failure", Docs: "skipped" }) },
      comparison: compare("identical"),
    }).api,
    inputs,
  });
  assert.deepEqual(failed.metrics.misses, { fresh: 1, "previous-failure": 1, "no-history": 1 });
  const duplicate = jobs(previous, allPassed);
  duplicate.jobs.push({ name: "lint", conclusion: "success", head_sha: previous });
  const ambiguous = await plan({
    config,
    context,
    api: scenario({ jobResults: { 800: duplicate }, comparison: compare("identical") }).api,
    inputs,
  });
  assert.equal(ambiguous.metrics.misses.ambiguous, 1);
  const expired = await plan({
    config,
    context,
    api: scenario({ runs: [run(800, previous, { created_at: new Date(0).toISOString() })], comparison: {} }).api,
    inputs,
  });
  assert.deepEqual(expired.metrics.misses, { fresh: 1, expired: 3 });
  const needs = await planPipeline(compare("ahead", ["tests/unit/a.ts"]));
  assert.deepEqual(needs.metrics.misses, { needs: 1, "input-changed": 1 });
});

test("full runs and unavailable history report every unit as rerun and nothing saved", async () => {
  const { api } = fixture({});
  const full = await plan({ config: laneSteps, context: { ...context, eventName: "push" }, api, inputs });
  assert.deepEqual(full.metrics, {
    jobs: { total: 1, rerun: 1, reused: 0 },
    units: { total: 4, rerun: 4, reused: 0 },
    misses: { "full-run": 4 },
    saved: { seconds: 0, measured: 0, unmeasured: 0 },
  });
  assert.match(summaryMarkdown(full), /Reran 4 of 4 units and reused 0\. Nothing was reused/u);
  const failing = () => Promise.reject(new Error("GitHub API request failed (HTTP 502)"));
  const fallback = await plan({ config, context, api: failing, inputs });
  assert.deepEqual(fallback.metrics.misses, { "history-unavailable": 4 });
});

test("reused results without timing are counted but not estimated", async () => {
  const { api } = scenario({ comparison: compare("identical") });
  const result = await plan({ config, context, api, inputs });
  assert.deepEqual(result.metrics.saved, { seconds: 0, measured: 0, unmeasured: 3 });
  assert.match(summaryMarkdown(result), /No reused result had timing/u);
  const partial = jobs(previous, allPassed);
  partial.jobs = partial.jobs.map((record) =>
    record.name === "Test (20)" ? timed(record, 50) : { ...record, started_at: "later", completed_at: "x" },
  );
  const halfTimed = await plan({
    config,
    context,
    api: scenario({ jobResults: { 800: partial }, comparison: compare("identical") }).api,
    inputs,
  });
  // One matrix record without timing makes the whole test job unmeasured.
  assert.deepEqual(halfTimed.metrics.saved, { seconds: 0, measured: 0, unmeasured: 3 });
});

test("a partly reused job saves its reused steps and a fully reused job saves its record once", async () => {
  const timedCheck = (sha) => ({
    jobs: [
      timedRecord(stepRecord("Check", sha, "success", passedSteps), 500, {
        Build: 100,
        "Unit tests": 80,
        "End-to-end": 40,
        Lint: 20,
      }),
    ],
  });
  const partial = await planSteps({
    results: { 800: timedCheck(previous) },
    comparison: compare("ahead", ["tests/unit/a.test.ts"]),
  });
  assert.deepEqual(partial.result.metrics, {
    jobs: { total: 1, rerun: 1, reused: 0 },
    units: { total: 4, rerun: 2, reused: 2 },
    misses: { needs: 1, "input-changed": 1 },
    saved: { seconds: 60, measured: 2, unmeasured: 0 },
  });
  const reused = await planSteps({
    results: { 800: timedCheck(previous) },
    comparison: compare("ahead", ["README.md"]),
  });
  assert.deepEqual(reused.result.metrics.saved, { seconds: 500, measured: 1, unmeasured: 0 });
  assert.deepEqual(reused.result.metrics.units, { total: 4, rerun: 0, reused: 4 });
});

test("lanes save their own record, or only their reused steps when part of the lane runs", async () => {
  const steps = { Checkout: "success", Unit: "success", Smoke: "success" };
  const timedLanes = (sha) => ({
    jobs: [
      timedRecord(stepRecord("Test (linux)", sha, "success", steps), 300, { Unit: 120, Smoke: 60 }),
      timedRecord(stepRecord("Test (mac)", sha, "success", steps), 600, { Unit: 240, Smoke: 90 }),
    ],
  });
  const mac = await planSteps({
    policy: laneSteps,
    results: { 800: timedLanes(previous) },
    comparison: compare("ahead", ["mac/brew.sh"]),
  });
  assert.deepEqual(mac.result.metrics.saved, { seconds: 300, measured: 1, unmeasured: 0 });
  assert.deepEqual(mac.result.metrics.units, { total: 4, rerun: 2, reused: 2 });
  const smoke = await planSteps({
    policy: laneSteps,
    results: { 800: timedLanes(previous) },
    comparison: compare("ahead", ["smoke/run.sh"]),
  });
  assert.deepEqual(smoke.result.metrics.saved, { seconds: 360, measured: 2, unmeasured: 0 });

  const laneOnly = await plan({
    config: laneConfig,
    context,
    api: scenario({
      jobResults: {
        800: {
          jobs: [
            timed({ name: "lint", conclusion: "success", head_sha: previous }, 10),
            timed({ name: "Test (20)", conclusion: "success", head_sha: previous }, 200),
            timed({ name: "Test (22)", conclusion: "success", head_sha: previous }, 250),
          ],
        },
      },
      comparison: compare("ahead", ["node22/setup.ts"]),
    }).api,
    inputs,
  });
  assert.deepEqual(laneOnly.metrics.saved, { seconds: 210, measured: 2, unmeasured: 0 });
  assert.deepEqual(laneOnly.metrics.jobs, { total: 2, rerun: 1, reused: 1 });
});

test("units reused from different runs use the duration recorded in each baseline", async () => {
  const timedJobs = (sha, seconds) => {
    const results = jobs(sha, allPassed);
    results.jobs = results.jobs.map((record) => timed(record, seconds));
    return results;
  };
  const latest = timedJobs(previous, 10);
  latest.jobs = latest.jobs.map((record) => (record.name === "Docs" ? { ...record, conclusion: "skipped" } : record));
  const { api } = scenario({
    runs: [run(800, previous), run(700, older)],
    jobResults: { 800: latest, 700: timedJobs(older, 1000) },
    comparison: { ...compare("identical"), ...compare("ahead", ["README.md"], older) },
  });
  const result = await plan({ config, context, api, inputs });
  assert.deepEqual(result.jobs, { lint: false, test: false, docs: false, publish: true });
  // lint 10 + test (two records) 20 + docs from run 700: 1000.
  assert.deepEqual(result.metrics.saved, { seconds: 1030, measured: 3, unmeasured: 0 });
});

test("durations format as hours, minutes and seconds", () => {
  assert.equal(formatDuration(0), "0s");
  assert.equal(formatDuration(59), "59s");
  assert.equal(formatDuration(60), "1m");
  assert.equal(formatDuration(3605), "1h 5s");
  assert.equal(formatDuration(3725), "1h 2m 5s");
});

test("jobs without lanes or steps keep the previous result shape", async () => {
  const { api } = scenario({ comparison: compare("identical") });
  const result = await plan({ config, context, api, inputs });
  assert.deepEqual(result.steps, {});
  assert.deepEqual(result.matrix, {});
  assert.deepEqual(result.units, {});
  assert.deepEqual(outputLines(result).slice(0, 2), [`jobs=${JSON.stringify(result.jobs)}`, "full=false"]);
});
