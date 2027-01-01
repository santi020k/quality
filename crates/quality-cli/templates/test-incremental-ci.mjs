// Offline scenario runner for incremental CI job selection. Node 20+, no dependencies.
// It feeds the real planner a synthetic GitHub API: no network, no token, no repository commands.
// Documentation: docs/testing-incremental-ci.md
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { loadConfig, plan, plannerInputs } from "./incremental-ci.mjs";

const repository = "offline/fixture";
// Default pull request branches and draft state; scenarios may override each one.
const branch = "offline-fixture";
const baseBranch = "main";
const head = "a".repeat(40);
const base = "b".repeat(40);
const previous = "c".repeat(40);
// Twice the planner's largest maxAgeHours (168), so fixtures can simulate a run past any window.
const maxScenarioAgeHours = 336;
// Matches the planner's page size for the jobs of one run.
const jobsPerPage = 100;
const usage = "Usage: test-incremental-ci.mjs --fixtures <path> [--config <path>]";

/** Raised for invalid arguments, configuration or fixtures (exit code 2). */
export class FixtureError extends Error {}

const isObject = (value) => Boolean(value) && typeof value === "object" && !Array.isArray(value);

function rejectUnknownKeys(object, allowed, field) {
  const unknown = Object.keys(object).filter((key) => !allowed.includes(key));
  if (unknown.length > 0) throw new FixtureError(`${field} has unknown field ${unknown.join(", ")}.`);
}

export function parseArguments(argv) {
  const options = { config: ".github/incremental-ci.json", fixtures: undefined };
  for (let index = 0; index < argv.length; index += 1) {
    const flag = argv[index];
    if (flag !== "--config" && flag !== "--fixtures") throw new FixtureError(`Unknown argument ${flag}. ${usage}`);
    const value = argv[index + 1];
    if (!value || value.startsWith("--")) throw new FixtureError(`${flag} needs a path. ${usage}`);
    options[flag.slice(2)] = value;
    index += 1;
  }
  if (!options.fixtures) throw new FixtureError(`--fixtures is required. ${usage}`);
  return options;
}

async function readJson(path, label) {
  try {
    const value = JSON.parse(await readFile(path, "utf8"));
    if (!isObject(value)) throw new FixtureError("Expected a JSON object.");
    return { ...value };
  } catch (error) {
    throw new FixtureError(`Cannot read ${label} ${path}: ${error instanceof Error ? error.message : error}`, {
      cause: error,
    });
  }
}

/** Loads a configuration (and its impact graph) exactly as the planner does, plus its implicit inputs. */
export async function readConfig(path, root = process.cwd()) {
  const raw = await readJson(resolve(root, path), "configuration");
  const impact = raw?.impact;
  const unsafe =
    typeof impact !== "string" || impact.startsWith("/") || /[\\:]/u.test(impact) || impact.split("/").includes("..");
  if (impact !== undefined && unsafe) {
    throw new FixtureError(`Invalid configuration ${path}: impact must be a repository path.`);
  }
  const graph = impact === undefined ? undefined : await readJson(resolve(root, impact), "impact graph");
  let config;
  try {
    config = loadConfig(raw, graph);
  } catch (error) {
    throw new FixtureError(`Invalid configuration ${path}: ${error instanceof Error ? error.message : error}`, {
      cause: error,
    });
  }
  return { config, inputs: plannerInputs(root, path, config.workflow) };
}

function stringList(value, field, jobs) {
  if (!Array.isArray(value) || value.some((item) => typeof item !== "string" || item.length === 0)) {
    throw new FixtureError(`${field} must be a list of non-empty strings.`);
  }
  if (new Set(value).size !== value.length) throw new FixtureError(`${field} has duplicate entries.`);
  const unknown = jobs ? value.filter((id) => !Object.hasOwn(jobs, id)) : [];
  if (unknown.length > 0) {
    throw new FixtureError(
      `${field} names unknown job ${unknown.join(", ")}; the fixture has drifted from the configuration ` +
        `(jobs: ${Object.keys(jobs).join(", ")}).`,
    );
  }
  return value;
}

// A branch name as Git accepts it (git check-ref-format --branch), so fixtures cannot describe
// a pull request GitHub could never report.
function branchName(value, field, fallback) {
  if (value === undefined) return fallback;
  const invalid =
    typeof value !== "string" ||
    value.length === 0 ||
    /[\s\p{Cc}~^:?*[\\]|\.\.|@\{|\/\/|\/\.|^[-/.]|[/.]$|^@$/u.test(value) ||
    value.split("/").some((part) => part.endsWith(".lock"));
  if (invalid) throw new FixtureError(`${field} must be a valid branch name such as "release/6.1".`);
  return value;
}

/** Validates fixture scenarios against the configuration's job ids. */
export function loadScenarios(raw, config) {
  const units = new Set();
  for (const [job, spec] of Object.entries(config.jobs)) {
    if (!spec.lanes && !spec.steps) continue;
    for (const lane of spec.lanes ? Object.keys(spec.lanes) : [""]) {
      for (const step of spec.steps ? Object.keys(spec.steps) : [""]) {
        units.add([job, lane, step].filter(Boolean).join("."));
      }
    }
  }
  const unitList = (value, label) => {
    const list = stringList(value, label);
    for (const id of list) if (!units.has(id)) throw new FixtureError(`${label} names unknown lane or step ${id}.`);
    return list;
  };
  if (!isObject(raw)) throw new FixtureError("Fixtures must be an object.");
  rejectUnknownKeys(raw, ["$comment", "scenarios"], "Fixtures");
  if (!Array.isArray(raw.scenarios) || raw.scenarios.length === 0) {
    throw new FixtureError("Fixtures must list at least one scenario.");
  }
  const names = new Set();
  return raw.scenarios.map((scenario, index) => {
    if (!isObject(scenario)) throw new FixtureError(`scenarios[${index}] must be an object.`);
    const { name } = scenario;
    if (typeof name !== "string" || !name.trim()) throw new FixtureError(`scenarios[${index}].name is required.`);
    if (names.has(name)) throw new FixtureError(`Scenario "${name}" is defined twice.`);
    names.add(name);
    const field = `Scenario "${name}"`;
    rejectUnknownKeys(
      scenario,
      ["name", "changed", "failed", "run", "failedUnits", "runUnits", "ageHours", "headRef", "baseRef", "draft"],
      field,
    );
    const { ageHours = 0, draft = false } = scenario;
    if (typeof draft !== "boolean") throw new FixtureError(`${field} draft must be true or false.`);
    if (!Number.isSafeInteger(ageHours) || ageHours < 0 || ageHours > maxScenarioAgeHours) {
      throw new FixtureError(`${field} ageHours must be a whole number of hours from 0 to ${maxScenarioAgeHours}.`);
    }
    const changed = stringList(scenario.changed, `${field} changed`);
    if (changed.length === 0) throw new FixtureError(`${field} changed must list at least one path.`);
    for (const path of changed) {
      const parts = path.split("/");
      if (/^\/|\\|\p{Cc}/u.test(path) || parts.some((part) => !part || part === "." || part === "..")) {
        throw new FixtureError(`${field} changed path "${path}" must be relative to the repository root.`);
      }
    }
    return {
      name,
      changed,
      failed: stringList(scenario.failed ?? [], `${field} failed`, config.jobs),
      failedUnits: unitList(scenario.failedUnits ?? [], `${field} failedUnits`),
      runUnits: scenario.runUnits === undefined ? undefined : unitList(scenario.runUnits, `${field} runUnits`),
      run: stringList(scenario.run, `${field} run`, config.jobs),
      ageHours,
      headRef: branchName(scenario.headRef, `${field} headRef`, branch),
      baseRef: branchName(scenario.baseRef, `${field} baseRef`, baseBranch),
      draft,
    };
  });
}

// Scenarios built in code may skip loadScenarios; fill the same defaults.
const pullRequestOf = (scenario) => ({
  headRef: scenario.headRef ?? branch,
  baseRef: scenario.baseRef ?? baseBranch,
  draft: scenario.draft ?? false,
});

/** Splits job records into the pages GitHub returns, with a unique id on every record. */
export function jobPages(path, jobs) {
  const records = jobs.map((job, index) => ({ id: index + 1, ...job }));
  const pages = [];
  for (let page = 1; page === 1 || (page - 1) * jobsPerPage < records.length; page += 1) {
    const slice = records.slice((page - 1) * jobsPerPage, page * jobsPerPage);
    pages.push([page === 1 ? path : `${path}&page=${page}`, { total_count: records.length, jobs: slice }]);
  }
  return pages;
}

// One earlier run on the same base: every job passed except the named failures,
// and the head differs from it by exactly the changed paths.
function syntheticApi(config, scenario) {
  const prefix = `/repos/${repository}`;
  const { headRef, baseRef } = pullRequestOf(scenario);
  const jobs = Object.entries(config.jobs).flatMap(([id, job]) =>
    job.names.map((name) => {
      const lane = Object.keys(job.lanes ?? {}).find((key) => job.lanes[key].name === name);
      const failed = (step) =>
        scenario.failed.includes(id) || scenario.failedUnits?.includes([id, lane, step].filter(Boolean).join("."));
      const steps = Object.entries(job.steps ?? {}).map(([key, step]) => ({
        name: step.name,
        conclusion: failed(key) ? "failure" : "success",
        status: "completed",
      }));
      return {
        name,
        conclusion: failed() || steps.some((step) => step.conclusion === "failure") ? "failure" : "success",
        steps,
        status: "completed",
        head_sha: previous,
      };
    }),
  );
  if (config.baseFromPlanStep) {
    jobs.push({
      name: "Plan",
      conclusion: "success",
      status: "completed",
      head_sha: previous,
      steps: [{ name: `Record PR base ${base}`, conclusion: "success", status: "completed" }],
    });
  }
  const run = {
    id: 1,
    event: "pull_request",
    path: `.github/workflows/${config.workflow}`,
    head_sha: previous,
    head_branch: headRef,
    head_repository: { full_name: repository },
    created_at: new Date(Date.now() - (scenario.ageHours ?? 0) * 60 * 60 * 1000).toISOString(),
    // The earlier run tested the same base: run.pull_requests still names its head, and a workflow
    // with baseFromRunName records that base at the end of its run name.
    display_title: config.baseFromRunName ? `CI · base ${base}` : "Check code quality · PR 1",
    pull_requests: [{ number: 1, head: { ref: headRef, sha: previous }, base: { ref: baseRef, sha: base } }],
  };
  const runs = `${prefix}/actions/workflows/${encodeURIComponent(config.workflow)}/runs?event=pull_request&branch=${encodeURIComponent(headRef)}&per_page=${config.maxRuns}`;
  const files = scenario.changed.map((filename) => ({ filename }));
  const responses = new Map([
    [runs, { workflow_runs: [run] }],
    ...jobPages(`${prefix}/actions/runs/1/jobs?filter=latest&per_page=${jobsPerPage}`, jobs),
    [`${prefix}/compare/${previous}...${head}`, { status: "ahead", files }],
  ]);
  return (path) => {
    if (!responses.has(path)) throw new Error(`unexpected offline request ${path}`);
    return Promise.resolve(structuredClone(responses.get(path)));
  };
}

/** Plans one scenario with the real planner and compares the selected job ids. */
export async function runScenario({ config, inputs = [], scenario }) {
  const context = {
    eventName: "pull_request",
    repository,
    runId: 2,
    number: 1,
    headSha: head,
    headRepo: repository,
    baseSha: base,
    ...pullRequestOf(scenario),
    labels: [],
    force: false,
  };
  const result = await plan({ config, context, api: syntheticApi(config, scenario), inputs });
  const actual = Object.keys(result.jobs).filter((id) => result.jobs[id]);
  const expected = Object.keys(config.jobs).filter((id) => scenario.run.includes(id));
  let problem = "";
  // A ready pull request on a configured release branch runs every job by policy, not as a fallback.
  if (result.full && result.release?.state !== "ready") {
    problem = `the planner fell back to a full run: ${Object.values(result.reasons)[0]}`;
  } else if (actual.join() !== expected.join()) problem = "the selected jobs differ";
  if (!problem && scenario.runUnits) {
    const selected = Object.entries(result.units).flatMap(([id, units]) =>
      units.filter((unit) => unit.run).map((unit) => [id, unit.lane, unit.step].filter(Boolean).join(".")),
    );
    if (selected.sort().join() !== [...scenario.runUnits].sort().join()) {
      problem = `expected units [${scenario.runUnits.join(", ")}], got [${selected.join(", ")}]`;
    }
  }
  return {
    name: scenario.name,
    passed: !problem,
    problem,
    expected,
    actual,
    reasons: result.reasons,
    release: result.release?.state,
  };
}

export async function runFixtures({ config: configPath, fixtures, root = process.cwd() }) {
  const { config, inputs } = await readConfig(configPath, root);
  const scenarios = loadScenarios(await readJson(resolve(root, fixtures), "fixtures"), config);
  return Promise.all(scenarios.map((scenario) => runScenario({ config, inputs, scenario })));
}

export function formatResult(result) {
  if (result.passed) return `ok - ${result.name}`;
  const lines = [`not ok - ${result.name}: ${result.problem}`];
  lines.push(`  expected run: ${result.expected.join(", ") || "(none)"}`);
  lines.push(`  actual run:   ${result.actual.join(", ") || "(none)"}`);
  for (const [id, reason] of Object.entries(result.reasons)) {
    if (result.expected.includes(id) !== result.actual.includes(id)) lines.push(`  ${id}: ${reason}`);
  }
  return lines.join("\n");
}

/** Returns 0 when every scenario passes, 1 when any fails and 2 for invalid input. */
export async function main(argv, { root = process.cwd(), stdout = process.stdout, stderr = process.stderr } = {}) {
  try {
    const results = await runFixtures({ ...parseArguments(argv), root });
    const failed = results.filter((result) => !result.passed).length;
    stdout.write(`${results.map(formatResult).join("\n")}\n${results.length - failed} passed, ${failed} failed\n`);
    return failed === 0 ? 0 : 1;
  } catch (error) {
    stderr.write(`${error instanceof Error ? error.message : error}\n`);
    return 2;
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  process.exitCode = await main(process.argv.slice(2));
}
