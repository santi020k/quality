import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import {
  gate,
  githubApi,
  globToRegExp,
  loadConfig,
  parseArguments,
  plan,
  pullRequestContext,
} from "./incremental-ci.mjs";

const repository = "fixture/lumen";
const prefix = `/repos/${repository}`;
const head = "a".repeat(40);
const base = "b".repeat(40);
const previous = "c".repeat(40);
const older = "d".repeat(40);
const runsPath = `${prefix}/actions/workflows/ci.yml/runs?event=pull_request&branch=feature&per_page=30`;
const inputs = [".github/incremental-ci.json", ".github/workflows/ci.yml", "scripts/incremental-ci.mjs"];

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

test("shared, workflow, toolchain and unknown paths run every job", async () => {
  await Promise.all(
    ["pnpm-lock.yaml", ".nvmrc", ".github/workflows/ci.yml", "scripts/incremental-ci.mjs", "mystery.txt"].map(
      async (file) => {
        const { api } = scenario({ comparison: compare("ahead", [file]) });
        const result = await plan({ config, context, api, inputs });
        assert.deepEqual(result.jobs, { lint: true, test: true, docs: true, publish: true }, file);
      },
    ),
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
      INCREMENTAL_CI_FULL: "true",
    },
    {
      pull_request: {
        number: 7,
        head: { sha: head, ref: "feature", repo: { full_name: repository } },
        base: { sha: base },
        labels: [{ name: "ci:full" }, {}],
      },
    },
  );
  assert.deepEqual(result, { ...context, labels: ["ci:full"], force: true });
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
