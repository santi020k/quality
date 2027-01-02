// Incremental CI job selection. Standalone: Node 20+, no dependencies.
// Documentation: https://github.com/santi020k/quality/blob/main/docs/incremental-ci.md
import { execFileSync } from "node:child_process";
import { appendFile, readFile } from "node:fs/promises";
import { relative, resolve, sep } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const commitPattern = /^[0-9a-f]{40}$/u;
// With baseFromRunName, the workflow's run-name ends with "base ${{ github.event.pull_request.base.sha }}".
const runNameBasePattern = /(?:^|\s)base ([0-9a-f]{40})$/u;
// With baseFromPlanStep, one step of the run is named "Record PR base ${{ github.event.pull_request.base.sha }}".
const planStepPrefix = "Record PR base ";
const planStepPattern = /^Record PR base ([0-9a-f]{40})$/u;
// Reuse evidence for the step summary only. Not enumerable, so outputs and JSON never include it.
const reuseEvidence = Symbol("reuseEvidence");
const jobIdPattern = /^[A-Za-z_][A-Za-z0-9_-]*$/u;
const compareFileLimit = 300;
const jobsPerPage = 100;
// Bounds the job pages read for one earlier run to ten requests.
const maxRunJobs = 1000;
const planJob = "plan";
// The planner adds this key to every matrix entry so step conditions can read matrix.lane.
const laneKey = "lane";

const isObject = (value) => Boolean(value) && typeof value === "object" && !Array.isArray(value);

export function globToRegExp(pattern) {
  const escapePattern = (text) => text.replace(/[.+^${}()|[\]\\]/gu, "\\$&");
  if (!/[*?]/u.test(pattern)) return new RegExp(`^${escapePattern(pattern.replace(/\/+$/u, ""))}(?:/.*)?$`, "u");
  let source = "";
  for (let index = 0; index < pattern.length; index += 1) {
    const char = pattern[index];
    if (char === "*" && pattern[index + 1] === "*") {
      const atSegmentStart = index === 0 || pattern[index - 1] === "/";
      if (atSegmentStart && pattern[index + 2] === "/") {
        source += "(?:.*/)?";
        index += 2;
      } else {
        source += ".*";
        index += 1;
      }
    } else if (char === "*") {
      source += "[^/]*";
    } else if (char === "?") {
      source += "[^/]";
    } else {
      source += escapePattern(char);
    }
  }
  return new RegExp(`^${source}$`, "u");
}

function matcher(patterns) {
  const expressions = patterns.map(globToRegExp);
  return (path) => expressions.some((expression) => expression.test(path));
}

function stringList(value, field, fallback) {
  if (value === undefined) return fallback;
  if (!Array.isArray(value) || value.some((item) => typeof item !== "string" || item.trim().length === 0)) {
    throw new Error(`${field} must be a list of non-empty strings.`);
  }
  return value;
}

function globList(value, field) {
  const list = stringList(value, field, []);
  for (const pattern of list) {
    if (pattern.startsWith("/") || pattern.startsWith("./") || pattern.split("/").includes("..")) {
      throw new Error(`${field} pattern "${pattern}" must be relative to the repository root.`);
    }
  }
  return list;
}

// Branch name prefixes, such as "release/". Literal text only, so a prefix cannot match more than it says.
function releaseBranchList(value) {
  if (value === undefined) return [];
  if (!Array.isArray(value) || value.length === 0) {
    throw new Error('releaseBranches must be a nonempty list of branch prefixes such as "release/".');
  }
  const seen = new Set();
  for (const prefix of value) {
    if (typeof prefix !== "string" || prefix.length === 0 || /[\s*?[\]~^:\\]/u.test(prefix)) {
      throw new Error(
        `releaseBranches entry ${JSON.stringify(prefix)} must be a literal branch prefix without spaces or wildcards.`,
      );
    }
    if (seen.has(prefix)) throw new Error(`releaseBranches lists "${prefix}" twice. Remove the duplicate prefix.`);
    seen.add(prefix);
  }
  return value;
}

function rejectUnknownKeys(object, allowed, field) {
  const unknown = Object.keys(object).filter((key) => !allowed.includes(key));
  if (unknown.length > 0) throw new Error(`${field} has unknown field ${unknown.join(", ")}.`);
}

function impactPath(path, directory = false) {
  const value = directory && typeof path === "string" ? path.replace(/\/$/u, "") : path;
  if (
    typeof value !== "string" ||
    /[\\*?[\]:]/u.test(value) ||
    value.split("/").some((part) => !part.trim() || part === "." || part === "..") ||
    /\p{Cc}/u.test(value)
  )
    throw new Error(`Invalid impact path: ${path}`);
  return path;
}

function impactInputs(inputs, field) {
  return stringList(inputs, field, []).map((path) => impactPath(path, true));
}

// Propagate changes to dependents first, then include their prerequisites.
// A change to one consumer must not invalidate siblings sharing a build.
function impactGraph(graph, path) {
  if (
    graph?.schema_version !== 1 ||
    !graph.nodes ||
    typeof graph.nodes !== "object" ||
    Array.isArray(graph.nodes) ||
    !Object.keys(graph.nodes).length
  )
    throw new Error("Expected a version 1 impact graph.");
  rejectUnknownKeys(graph, ["$schema", "schema_version", "global_inputs", "ignored_inputs", "nodes"], "impact");
  /** @type {Map<string, {dependencies: Set<string>, inputs: string[], always: boolean}>} */
  const resolved = new Map();
  const visiting = new Set();
  // Outputs are exact files, each produced by one node. They are not inputs, so they never select a job.
  const producers = new Map();
  function visit(id) {
    const cached = resolved.get(id);
    if (cached) return { ...cached };
    if (visiting.has(id)) throw new Error(`Cycle at impact node ${id}.`);
    if (!Object.hasOwn(graph.nodes, id)) throw new Error(`Unknown impact node ${id}.`);
    visiting.add(id);
    const node = graph.nodes[id];
    if (
      !/^[a-z0-9_-]+$/u.test(id) ||
      typeof node?.command !== "string" ||
      !node.command.trim() ||
      (node.always !== undefined && typeof node.always !== "boolean")
    )
      throw new Error(`Invalid impact node ${id}.`);
    rejectUnknownKeys(node, ["command", "args", "working_directory", "inputs", "outputs", "depends_on", "always"], id);
    for (const output of new Set(stringList(node.outputs, `${id}.outputs`, []))) {
      impactPath(output);
      const previous = producers.get(output);
      if (previous !== undefined) throw new Error(`Duplicate output ${output} from ${previous} and ${id}.`);
      producers.set(output, id);
    }
    const dependencies = new Set([id]);
    for (const dep of stringList(node.depends_on, "depends_on", [])) {
      for (const ancestor of visit(dep).dependencies) dependencies.add(ancestor);
    }
    const result = { dependencies, inputs: impactInputs(node.inputs, "inputs"), always: node.always === true };
    visiting.delete(id);
    resolved.set(id, result);
    return result;
  }
  const selections = new Map();
  for (const id of Object.keys(graph.nodes)) {
    const node = visit(id);
    const sources = Array.from(node.dependencies, visit);
    for (const key of node.dependencies) {
      if (!selections.has(key)) selections.set(key, { inputs: new Set(), fresh: false });
      const selection = selections.get(key);
      for (const source of sources) {
        selection.fresh ||= source.always;
        for (const input of source.inputs) selection.inputs.add(input);
      }
    }
  }
  return {
    shared: [impactPath(path), ...impactInputs(graph.global_inputs, "global_inputs")],
    ignore: impactInputs(graph.ignored_inputs, "ignored_inputs"),
    selections,
  };
}

function isUnitId(id) {
  return jobIdPattern.test(id) && !Object.hasOwn(Object.prototype, id);
}

function isSelectableId(id) {
  return isUnitId(id) && id.toLowerCase() !== planJob;
}

// Actions compares output and expression keys case-insensitively, so sibling keys
// that differ only by case are ambiguous. seen maps each lowercased key to its spelling.
function claimKey(seen, key, field, kind) {
  const folded = key.toLowerCase();
  const owner = seen.get(folded);
  if (owner !== undefined) {
    throw new Error(
      `${field} lists the ${kind} "${key}" and "${owner}", which differ only by case. ` +
        `GitHub Actions treats them as the same key, so rename one.`,
    );
  }
  seen.set(folded, key);
}

function matchesImpact(inputs, file) {
  return inputs?.some((input) => (input.endsWith("/") ? file.startsWith(input) : file === input));
}

// A job maps to one impact node with "node" or to several with "nodes", never both.
function mappedNodes(job, id, impact) {
  if (job.node !== undefined && job.nodes !== undefined) {
    throw new Error(`jobs.${id} sets both "node" and "nodes". Use "nodes" alone to map several impact nodes.`);
  }
  if (job.node !== undefined && (typeof job.node !== "string" || !impact)) {
    throw new Error(`jobs.${id}.node requires a top-level "impact" graph path and a node id string.`);
  }
  const ids = job.node === undefined ? stringList(job.nodes, `jobs.${id}.nodes`, []) : [job.node];
  if (job.nodes !== undefined && !impact) throw new Error(`jobs.${id}.nodes requires a top-level "impact" graph path.`);
  if (job.nodes !== undefined && ids.length === 0)
    throw new Error(`jobs.${id}.nodes must list at least one impact node id.`);
  const seen = new Set();
  const inputs = new Set();
  let fresh = job.fresh === true;
  for (const node of ids) {
    if (seen.has(node)) throw new Error(`jobs.${id}.nodes lists "${node}" twice. Remove the duplicate.`);
    seen.add(node);
    const selection = impact.selections.get(node);
    if (!selection) throw new Error(`Unknown impact node ${node} for ${id}.`);
    // Each selection already includes the prerequisites and consumers of this node.
    fresh ||= selection.fresh;
    for (const input of selection.inputs) inputs.add(input);
  }
  return { ids, inputs, fresh };
}

// The inputs of a job, lane or step. label is the path below "jobs." used in messages.
function unitSource(source, label, impact) {
  if (source.fresh !== undefined && typeof source.fresh !== "boolean")
    throw new Error(`jobs.${label}.fresh must be a boolean.`);
  const { ids, inputs, fresh } = mappedNodes(source, label, impact);
  return { nodeIds: ids, inputs: [...inputs], paths: globList(source.paths, `jobs.${label}.paths`), fresh };
}

function requireInputs(label, { nodeIds, paths, inputs, fresh }) {
  if (fresh === true || paths.length > 0 || inputs.length > 0) return;
  const target =
    nodeIds.length === 1 ? `impact node ${nodeIds[0]}, which has` : `impact nodes ${nodeIds.join(", ")}, which have`;
  throw new Error(
    nodeIds.length > 0
      ? `jobs.${label} maps to ${target} no inputs, so a reused result could hide a regression. ` +
          `Add inputs to the node, add "paths" to the job, or set "fresh": true to run it every time.`
      : `jobs.${label} declares no inputs, so a reused result could hide a regression. ` +
          `Add "paths" with the globs it reads, map it to an impact node with "node", or set "fresh": true to run it every time.`,
  );
}

function storedSource({ paths, fresh, inputs, nodeIds }) {
  return { paths, fresh, ...(nodeIds.length > 0 && { inputs }) };
}

function needsList(value, field) {
  const list = stringList(value, field, []);
  const seen = new Set();
  for (const id of list) {
    if (seen.has(id)) throw new Error(`${field} lists "${id}" twice. Remove the duplicate.`);
    seen.add(id);
  }
  return list;
}

// entries maps each id to the ids it needs. Rejects unknown ids, self references and cycles.
function checkNeeds(entries, field, kind) {
  for (const [id, needs] of entries) {
    for (const need of needs) {
      if (need === id) throw new Error(`${field}.${id}.needs lists itself.`);
      if (!entries.has(need)) throw new Error(`${field}.${id}.needs lists unknown ${kind} "${need}".`);
    }
  }
  const state = new Map();
  const visit = (id, path) => {
    if (state.get(id) === "done") return;
    if (state.get(id) === "visiting") {
      throw new Error(`${field} needs form a cycle: ${[...path.slice(path.indexOf(id)), id].join(" -> ")}.`);
    }
    state.set(id, "visiting");
    for (const need of entries.get(id)) visit(need, [...path, id]);
    state.set(id, "done");
  };
  for (const id of entries.keys()) visit(id, []);
}

function matrixValues(value, field) {
  if (value === undefined) return {};
  if (!isObject(value)) throw new Error(`${field}.matrix must be an object of matrix values.`);
  const seen = new Map();
  for (const [key, item] of Object.entries(value)) {
    if (key.toLowerCase() === laneKey)
      throw new Error(`${field}.matrix cannot set "${key}"; the planner adds "${laneKey}".`);
    if (!isUnitId(key)) throw new Error(`${field}.matrix key "${key}" is not a valid matrix key.`);
    claimKey(seen, key, `${field}.matrix`, "matrix key");
    if (typeof item !== "string" && typeof item !== "boolean" && !(typeof item === "number" && Number.isFinite(item)))
      throw new Error(`${field}.matrix.${key} must be a string, number or boolean.`);
  }
  return { ...value };
}

function parseLanes(raw, id, impact) {
  if (!isObject(raw) || Object.keys(raw).length === 0) {
    throw new Error(`jobs.${id}.lanes must map at least one lane id.`);
  }
  const lanes = new Map();
  const seen = new Map();
  for (const [laneId, lane] of Object.entries(raw)) {
    const label = `${id}.lanes.${laneId}`;
    if (!isUnitId(laneId)) throw new Error(`"${laneId}" in jobs.${id}.lanes is not a valid lane id.`);
    claimKey(seen, laneId, `jobs.${id}.lanes`, "lane id");
    if (!isObject(lane)) throw new Error(`jobs.${label} must be an object.`);
    rejectUnknownKeys(lane, ["name", "matrix", "paths", "fresh", "node", "nodes"], `jobs.${label}`);
    if (typeof lane.name !== "string" || lane.name.trim().length === 0) {
      throw new Error(`jobs.${label}.name must be the lane's display name as the Actions API reports it.`);
    }
    const matrix = matrixValues(lane.matrix, `jobs.${label}`);
    lanes.set(laneId, { name: lane.name, matrix, ...unitSource(lane, label, impact) });
  }
  return lanes;
}

function parseSteps(raw, id, impact) {
  if (!isObject(raw) || Object.keys(raw).length === 0) {
    throw new Error(`jobs.${id}.steps must map at least one step id.`);
  }
  const steps = new Map();
  const owners = new Map();
  const seen = new Map();
  for (const [stepId, step] of Object.entries(raw)) {
    const label = `${id}.steps.${stepId}`;
    if (!isUnitId(stepId)) throw new Error(`"${stepId}" in jobs.${id}.steps is not a valid step id.`);
    claimKey(seen, stepId, `jobs.${id}.steps`, "step id");
    if (!isObject(step)) throw new Error(`jobs.${label} must be an object.`);
    rejectUnknownKeys(step, ["name", "paths", "fresh", "node", "nodes", "needs"], `jobs.${label}`);
    const name = step.name ?? stepId;
    if (typeof name !== "string" || name.trim().length === 0) throw new Error(`jobs.${label}.name is empty.`);
    const owner = owners.get(name);
    if (owner !== undefined) {
      throw new Error(
        `jobs.${id}.steps.${stepId} and jobs.${id}.steps.${owner} both use the step name "${name}", ` +
          `so their results cannot be told apart. Give each step a unique name.`,
      );
    }
    owners.set(name, stepId);
    const needs = needsList(step.needs, `jobs.${label}.needs`);
    steps.set(stepId, { name, needs, ...unitSource(step, label, impact) });
  }
  checkNeeds(new Map(Array.from(steps, ([stepId, step]) => [stepId, step.needs])), `jobs.${id}.steps`, "step");
  return steps;
}

function combineSources(...sources) {
  const present = sources.filter(Boolean);
  return {
    nodeIds: present.flatMap((source) => source.nodeIds),
    paths: present.flatMap((source) => source.paths),
    inputs: present.flatMap((source) => source.inputs),
    fresh: present.some((source) => source.fresh),
  };
}

export function loadConfig(raw, graph) {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw new Error("Configuration must be an object.");
  rejectUnknownKeys(
    raw,
    [
      "$schema",
      "impact",
      "workflow",
      "jobs",
      "shared",
      "ignore",
      "fullLabels",
      "maxRuns",
      "maxAgeHours",
      "baseFromRunName",
      "baseFromPlanStep",
      "releaseBranches",
    ],
    "Configuration",
  );
  const releaseBranches = releaseBranchList(raw.releaseBranches);
  if (raw.baseFromRunName !== undefined && typeof raw.baseFromRunName !== "boolean") {
    throw new Error("baseFromRunName must be true or false.");
  }
  if (raw.baseFromPlanStep !== undefined && typeof raw.baseFromPlanStep !== "boolean") {
    throw new Error("baseFromPlanStep must be true or false.");
  }
  if (raw.baseFromRunName === true && raw.baseFromPlanStep === true) {
    throw new Error("baseFromRunName and baseFromPlanStep cannot both be true. Choose one source for the base.");
  }
  if (typeof raw.workflow !== "string" || !/^[\w.-]+\.ya?ml$/u.test(raw.workflow)) {
    throw new Error("workflow must be a workflow file name such as ci.yml.");
  }
  if (!raw.jobs || typeof raw.jobs !== "object" || Array.isArray(raw.jobs) || Object.keys(raw.jobs).length === 0) {
    throw new Error("jobs must map at least one workflow job id.");
  }
  const impact = raw.impact === undefined ? undefined : impactGraph(graph, raw.impact);
  const jobs = {};
  /** @type {Map<string, string>} */
  const owners = new Map();
  const seen = new Map();
  for (const [id, job] of Object.entries(raw.jobs)) {
    if (!isSelectableId(id)) throw new Error(`"${id}" is not a selectable job id.`);
    claimKey(seen, id, "jobs", "job id");
    if (!job || typeof job !== "object" || Array.isArray(job)) throw new Error(`jobs.${id} must be an object.`);
    rejectUnknownKeys(
      job,
      ["name", "paths", "fresh", "node", "nodes", "needs", "lanes", "steps", "skippedName"],
      `jobs.${id}`,
    );
    if (job.fresh !== undefined && typeof job.fresh !== "boolean")
      throw new Error(`jobs.${id}.fresh must be a boolean.`);
    if (job.skippedName !== undefined) {
      if (job.lanes === undefined) throw new Error(`jobs.${id}.skippedName requires jobs.${id}.lanes.`);
      if (typeof job.skippedName !== "string" || job.skippedName.trim().length === 0) {
        throw new Error(`jobs.${id}.skippedName must be the name GitHub reports for the matrix skipped as a whole.`);
      }
    }
    if (job.lanes !== undefined && job.name !== undefined) {
      throw new Error(
        `jobs.${id} sets both "name" and "lanes". Move each display name to jobs.${id}.lanes.<lane>.name.`,
      );
    }
    const lanes = job.lanes === undefined ? undefined : parseLanes(job.lanes, id, impact);
    let names;
    if (lanes) names = Array.from(lanes.values(), (lane) => lane.name);
    else names = typeof job.name === "string" ? [job.name] : stringList(job.name, `jobs.${id}.name`, [id]);
    if (names.length === 0 || names.some((name) => name.trim().length === 0))
      throw new Error(`jobs.${id}.name is empty.`);
    for (const name of names) {
      const owner = owners.get(name);
      if (owner === id) throw new Error(`jobs.${id}.name lists "${name}" twice. Remove the duplicate display name.`);
      if (owner !== undefined) {
        throw new Error(
          `jobs.${id} and jobs.${owner} both use the display name "${name}", so their results cannot be told apart. ` +
            `Give each workflow job a unique name and list it in jobs.<id>.name.`,
        );
      }
      owners.set(name, id);
    }
    const own = unitSource(job, id, impact);
    const steps = job.steps === undefined ? undefined : parseSteps(job.steps, id, impact);
    const needs = needsList(job.needs, `jobs.${id}.needs`);
    if (!lanes && !steps) requireInputs(id, own);
    for (const [laneId, lane] of lanes ?? [[undefined, undefined]]) {
      for (const [stepId, step] of steps ?? [[undefined, undefined]]) {
        if (lane === undefined && step === undefined) continue;
        const label =
          stepId === undefined
            ? `${id}.lanes.${laneId}`
            : `${id}.steps.${stepId}${laneId === undefined ? "" : ` (lane ${laneId})`}`;
        requireInputs(label, combineSources(own, lane, step));
      }
    }
    const storedLane = (lane) => ({ name: lane.name, matrix: lane.matrix, ...storedSource(lane) });
    const storedStep = (step) => ({
      name: step.name,
      ...storedSource(step),
      ...(step.needs.length > 0 && { needs: step.needs }),
    });
    jobs[id] = {
      names,
      ...(job.skippedName !== undefined && { skippedName: job.skippedName }),
      ...storedSource(own),
      ...(needs.length > 0 && { needs }),
      ...(lanes && { lanes: Object.fromEntries(Array.from(lanes, ([key, lane]) => [key, storedLane(lane)])) }),
      ...(steps && { steps: Object.fromEntries(Array.from(steps, ([key, step]) => [key, storedStep(step)])) }),
    };
  }
  for (const [id, job] of Object.entries(jobs)) {
    if (job.skippedName === undefined) continue;
    const owner = owners.get(job.skippedName);
    if (owner !== undefined) {
      throw new Error(
        `jobs.${id}.skippedName "${job.skippedName}" is also a display name of jobs.${owner}, ` +
          "so a skipped matrix cannot be told apart from that result.",
      );
    }
    owners.set(job.skippedName, id);
  }
  checkNeeds(new Map(Object.entries(jobs).map(([id, job]) => [id, job.needs ?? []])), "jobs", "job");
  const maxRuns = raw.maxRuns ?? 30;
  if (!Number.isSafeInteger(maxRuns) || maxRuns < 1 || maxRuns > 100) throw new Error("maxRuns must be 1 to 100.");
  const { maxAgeHours = 4 } = raw;
  if (!Number.isSafeInteger(maxAgeHours) || maxAgeHours < 1 || maxAgeHours > 168) {
    throw new Error("maxAgeHours must be a whole number of hours from 1 to 168.");
  }
  return {
    workflow: raw.workflow,
    ...(impact && { impactShared: impact.shared, impactIgnore: impact.ignore }),
    jobs,
    shared: globList(raw.shared, "shared"),
    ignore: globList(raw.ignore, "ignore"),
    fullLabels: stringList(raw.fullLabels, "fullLabels", ["ci:full"]),
    maxRuns,
    maxAgeHours,
    baseFromRunName: raw.baseFromRunName === true,
    baseFromPlanStep: raw.baseFromPlanStep === true,
    ...(releaseBranches.length > 0 && { releaseBranches }),
  };
}

export function pullRequestContext(env, event, { full = false } = {}) {
  const legacyFull = env.INCREMENTAL_CI_FULL;
  if (legacyFull !== undefined && legacyFull !== "" && legacyFull !== "false") {
    throw new Error(
      "INCREMENTAL_CI_FULL is no longer read. Pass --full to incremental-ci.mjs plan, or set the incremental-ci Action's full input to true.",
    );
  }
  const pullRequest = event?.pull_request;
  return {
    eventName: env.GITHUB_EVENT_NAME ?? "",
    repository: env.GITHUB_REPOSITORY ?? "",
    runId: Number(env.GITHUB_RUN_ID),
    number: pullRequest?.number,
    headSha: pullRequest?.head?.sha,
    headRef: pullRequest?.head?.ref,
    headRepo: pullRequest?.head?.repo?.full_name,
    baseSha: pullRequest?.base?.sha,
    baseRef: pullRequest?.base?.ref,
    draft: pullRequest?.draft,
    labels: Array.isArray(pullRequest?.labels)
      ? pullRequest.labels.map((label) => label?.name).filter((name) => typeof name === "string")
      : [],
    force: full === true,
  };
}

// A unit is the smallest reusable result: a whole job, one matrix lane, or one step (in one lane).
function unitKey(job, lane, step) {
  return JSON.stringify([job, lane ?? null, step ?? null]);
}

function configUnits(config) {
  return Object.entries(config.jobs).flatMap(([id, job]) => {
    const lanes = job.lanes ? Object.entries(job.lanes) : [[undefined, undefined]];
    const steps = job.steps ? Object.entries(job.steps) : [[undefined, undefined]];
    return lanes.flatMap(([laneId, lane]) =>
      steps.map(([stepId, step]) => ({
        key: unitKey(id, laneId, stepId),
        job: id,
        lane: laneId,
        step: stepId,
        names: lane ? [lane.name] : job.names,
        stepName: step?.name,
        paths: [...job.paths, ...(lane?.paths ?? []), ...(step?.paths ?? [])],
        inputs: [...(job.inputs ?? []), ...(lane?.inputs ?? []), ...(step?.inputs ?? [])],
        fresh: [job.fresh, lane?.fresh, step?.fresh].includes(true),
      })),
    );
  });
}

function unitKind(unit) {
  if (unit.step !== undefined) return "step";
  return unit.lane === undefined ? "job" : "lane";
}

function unitName(unit) {
  if (unit.step === undefined) return unit.lane === undefined ? `job ${unit.job}` : `lane ${unit.lane}`;
  return unit.lane === undefined ? `step ${unit.step}` : `step ${unit.step} in lane ${unit.lane}`;
}

// Seconds between started_at and completed_at, or undefined when either is missing or unreadable.
function durationSeconds(item) {
  const start = Date.parse(item?.started_at);
  const end = Date.parse(item?.completed_at);
  return Number.isFinite(start) && Number.isFinite(end) && end >= start ? (end - start) / 1000 : undefined;
}

// The summed duration of items, or undefined when there are none or any has no duration.
function totalSeconds(items) {
  if (items.length === 0) return;
  let sum = 0;
  for (const item of items) {
    const seconds = durationSeconds(item);
    if (seconds === undefined) return;
    sum += seconds;
  }
  return sum;
}

// Counts reruns and reuses, groups rerun causes and estimates the runner time reuse saved.
// timing holds the baseline of each reused unit and the job records of each inspected run.
function observe(config, units, decisions, timing) {
  const count = (list) => {
    const rerun = list.filter(Boolean).length;
    return { total: list.length, rerun, reused: list.length - rerun };
  };
  const runs = (unit) => decisions.get(unit.key).run;
  const misses = {};
  for (const unit of units.filter(runs)) {
    const cause = decisions.get(unit.key).cause ?? "unknown";
    misses[cause] = (misses[cause] ?? 0) + 1;
  }
  // A job without lanes, or one lane, is a single record per display name. Its steps share that record,
  // so a fully reused record is counted once and a partly reused one counts only its reused steps.
  const groups = new Map();
  for (const unit of units) {
    const key = JSON.stringify([unit.job, unit.lane ?? null]);
    groups.set(key, [...(groups.get(key) ?? []), unit]);
  }
  const baseline = (unit) => timing?.baselines.get(unit.key);
  const records = (unit) =>
    (timing?.runRecords.get(baseline(unit)?.runId) ?? []).filter((record) => unit.names.includes(record?.name));
  // Compare broad invalidations with the prior successful job. This is the
  // historical cost of the affected work, not a promise that it can be skipped.
  function estimate(include) {
    const estimates = [];
    for (const group of groups.values()) {
      const selected = group.filter(include);
      if (selected.length === 0) continue;
      if (selected.length === group.length) {
        const newest = selected.reduce((best, unit) =>
          (baseline(unit)?.runId ?? 0) > (baseline(best)?.runId ?? 0) ? unit : best,
        );
        const found = records(newest);
        estimates.push(found.length === newest.names.length ? totalSeconds(found) : undefined);
        continue;
      }
      for (const unit of selected) {
        const found = records(unit);
        const entries = found.flatMap((record) =>
          Array.isArray(record.steps) ? record.steps.filter((step) => step?.name === unit.stepName) : [],
        );
        estimates.push(
          found.length === unit.names.length && entries.length === found.length ? totalSeconds(entries) : undefined,
        );
      }
    }
    const measured = estimates.filter((seconds) => seconds !== undefined);
    return {
      seconds: Math.round(measured.reduce((sum, seconds) => sum + seconds, 0)),
      measured: measured.length,
      unmeasured: estimates.length - measured.length,
    };
  }
  const broad = (unit) => ["shared-input", "unclassified-path"].includes(decisions.get(unit.key).cause);
  return {
    jobs: count(Object.keys(config.jobs).map((id) => units.some((unit) => unit.job === id && runs(unit)))),
    units: count(units.map(runs)),
    misses,
    saved: estimate((unit) => !runs(unit)),
    ...(units.some(broad) && { broadReruns: estimate(broad) }),
  };
}

function shapeResult(config, units, decisions, full, timing) {
  const jobs = {};
  const reasons = {};
  const steps = {};
  const matrix = {};
  const details = {};
  const runs = (key) => decisions.get(key).run;
  for (const [id, job] of Object.entries(config.jobs)) {
    const own = units.filter((unit) => unit.job === id);
    const chosen = own.filter((unit) => runs(unit.key));
    jobs[id] = chosen.length > 0;
    const distinct = new Set(own.map((unit) => decisions.get(unit.key).reason));
    if (distinct.size === 1) reasons[id] = [...distinct][0];
    else if (chosen.length > 0) reasons[id] = `Runs ${chosen.map(unitName).join(", ")}.`;
    else {
      const kinds = [job.lanes && "lane", job.steps && "step"].filter(Boolean).join(" and ");
      reasons[id] = `Reuses every ${kinds}; each passed earlier and no input changed.`;
    }
    if (!job.lanes && !job.steps) continue;
    details[id] = own.map((unit) => ({
      ...(unit.lane !== undefined && { lane: unit.lane }),
      ...(unit.step !== undefined && { step: unit.step }),
      run: runs(unit.key),
      reason: decisions.get(unit.key).reason,
    }));
    const laneIds = Object.keys(job.lanes ?? {});
    if (job.steps) {
      const stepIds = Object.keys(job.steps);
      const stepMap = (lane) => Object.fromEntries(stepIds.map((step) => [step, runs(unitKey(id, lane, step))]));
      steps[id] = job.lanes ? Object.fromEntries(laneIds.map((lane) => [lane, stepMap(lane)])) : stepMap(undefined);
    }
    if (job.lanes) {
      const selected = laneIds.filter((lane) => own.some((unit) => unit.lane === lane && runs(unit.key)));
      // A skipped job still needs a valid matrix, so an unselected job lists every lane.
      const listed = selected.length > 0 ? selected : laneIds;
      matrix[id] = { include: listed.map((lane) => ({ ...job.lanes[lane].matrix, [laneKey]: lane })) };
    }
  }
  return {
    full,
    jobs,
    reasons,
    steps,
    matrix,
    units: details,
    metrics: observe(config, units, decisions, timing),
  };
}

function everyJob(config, reason, full, cause) {
  const units = configUnits(config);
  return shapeResult(config, units, new Map(units.map((unit) => [unit.key, { run: true, reason, cause }])), full);
}

// "A needs B": when B runs, A runs (its input changed); when A runs, B runs (A consumes B's output in
// this run). Prerequisites pulled in only to feed a dependent do not rerun their other dependents.
function propagateNeeds(config, units, decisions) {
  const byKey = new Map(units.map((unit) => [unit.key, unit]));
  const runs = (key) => decisions.get(key).run;
  const force = (key, reason) => {
    if (runs(key)) return false;
    decisions.set(key, { run: true, reason, cause: "needs" });
    return true;
  };
  const jobUnits = (id) => units.filter((unit) => unit.job === id);
  // Forces every unit of a job. Returns whether anything changed, so the walk continues from it.
  const forceJob = (id, reason) => {
    let changed = false;
    for (const unit of jobUnits(id)) if (force(unit.key, reason)) changed = true;
    return changed;
  };
  const walk = (start, next) => {
    const queue = [...start];
    while (queue.length > 0) queue.push(...next(queue.shift()));
  };
  const stepEdges = (id, lane, step, direction) => {
    const steps = config.jobs[id].steps;
    const ids =
      direction === "needs"
        ? (steps[step].needs ?? [])
        : Object.keys(steps).filter((other) => (steps[other].needs ?? []).includes(step));
    return ids.map((other) => byKey.get(unitKey(id, lane, other)));
  };
  const stepUnits = () => units.filter((unit) => unit.step !== undefined && runs(unit.key));
  walk(stepUnits(), (unit) =>
    stepEdges(unit.job, unit.lane, unit.step, "dependents").filter((dependent) =>
      force(dependent.key, `Needs ${unitName(unit)}, which runs.`),
    ),
  );
  const runningJobs = () => Object.keys(config.jobs).filter((id) => jobUnits(id).some((unit) => runs(unit.key)));
  walk(runningJobs(), (id) =>
    Object.keys(config.jobs)
      .filter((other) => (config.jobs[other].needs ?? []).includes(id))
      .filter((other) => forceJob(other, `Needs job ${id}, which runs.`)),
  );
  walk(runningJobs(), (id) =>
    (config.jobs[id].needs ?? []).filter((other) => forceJob(other, `The job ${id} needs it and runs.`)),
  );
  walk(stepUnits(), (unit) =>
    stepEdges(unit.job, unit.lane, unit.step, "needs").filter((prerequisite) =>
      force(prerequisite.key, `The ${unitName(unit)} needs it and runs.`),
    ),
  );
}

// inputs: implicit shared files (the configuration, the workflow and this script).
export async function plan({ config, context, api, inputs = [], checkout }) {
  if (context.eventName !== "pull_request") {
    return everyJob(config, `The ${context.eventName || "unknown"} event runs every job.`, true, "full-run");
  }
  const release = releaseQualification(config, context);
  const withRelease = (result) => (release ? { ...result, release } : result);
  if (context.force) return withRelease(everyJob(config, "A full run was requested.", true, "full-run"));
  const label = config.fullLabels.find((name) => context.labels.includes(name));
  if (label) return withRelease(everyJob(config, `The ${label} label requests a full run.`, true, "full-run"));
  if (release?.state === "uncertain") {
    return withRelease(
      everyJob(
        config,
        `Release qualification cannot read the pull request's ${release.missing}, so every job runs.`,
        true,
        "full-run",
      ),
    );
  }
  if (release?.state === "ready") {
    return withRelease(
      everyJob(
        config,
        `A ready pull request on release branch prefix ${release.prefix} requires every job to run.`,
        true,
        "full-run",
      ),
    );
  }
  try {
    return withRelease(await selectJobs({ config, context, api, inputs, checkout }));
  } catch (error) {
    const message = error instanceof Error ? error.message : "unknown error";
    return withRelease(
      everyJob(
        config,
        `Previous results are unavailable (${message}), so every job runs.`,
        true,
        "history-unavailable",
      ),
    );
  }
}

// Opt-in release qualification for pull_request events. A pull request whose head or base branch starts
// with a configured prefix runs every job once it is ready for review. Drafts stay incremental. Any
// metadata the decision depends on that is missing or malformed fails closed to a full run.
// Returns undefined when releaseBranches is not configured.
export function releaseQualification(config, context) {
  const prefixes = config.releaseBranches;
  if (!Array.isArray(prefixes) || prefixes.length === 0) return;
  const validRef = (ref) => typeof ref === "string" && ref.trim().length > 0;
  const missing = [];
  if (!validRef(context.headRef)) missing.push("head branch");
  if (!validRef(context.baseRef)) missing.push("base branch");
  if (missing.length > 0) return { state: "uncertain", missing: missing.join(" and ") };
  const prefix = prefixes.find(
    (candidate) => context.headRef.startsWith(candidate) || context.baseRef.startsWith(candidate),
  );
  if (prefix === undefined) return { state: "not-release" };
  if (typeof context.draft !== "boolean") return { state: "uncertain", prefix, missing: "draft state" };
  return { state: context.draft ? "draft" : "ready", prefix };
}

function samePullRequest(run, context, workflowPath) {
  return (
    Number.isSafeInteger(run?.id) &&
    run.id < context.runId &&
    run.event === "pull_request" &&
    run.path === workflowPath &&
    commitPattern.test(run.head_sha ?? "") &&
    run.head_branch === context.headRef &&
    run.head_repository?.full_name === context.headRepo &&
    Array.isArray(run.pull_requests) &&
    run.pull_requests.some((pr) => pr?.number === context.number)
  );
}

// The base commit an earlier run merged with, or undefined when it cannot be proven.
// GitHub reports run.pull_requests with the pull request's current head and base, not those of the
// run, so they prove the base only while the head they report is still the run's own commit.
// With baseFromRunName, the run name records the base when the run was created. An older workflow
// without that run-name shows the pull request title instead, which anyone can make look like one;
// such a run used a different workflow file, a shared input, so its results are never reused.
// With baseFromPlanStep, a step name records it instead; see planStepBase.
function runBase(run, number, config, records) {
  if (config.baseFromPlanStep) return planStepBase(run, records);
  if (config.baseFromRunName) {
    return typeof run.display_title === "string" ? runNameBasePattern.exec(run.display_title)?.[1] : undefined;
  }
  const pr = run.pull_requests.find((item) => item?.number === number);
  return pr.head?.sha === run.head_sha ? pr.base?.sha : undefined;
}

// The base an earlier run recorded in its proof step, or undefined when it cannot be proven.
// Every step of the run whose name starts with "Record PR base " is a candidate. Exactly one must
// exist, its name must end with one full commit SHA, it must have succeeded, and its job must have
// succeeded once under its name on the run's own head. A missing, repeated, malformed, unfinished or
// failed proof, or one in a job for another commit, proves nothing, so the run is never reused.
function planStepBase(run, records) {
  const candidates = records.flatMap((record) =>
    Array.isArray(record?.steps)
      ? record.steps
          .filter((step) => typeof step?.name === "string" && step.name.startsWith(planStepPrefix))
          .map((step) => ({ record, step }))
      : [],
  );
  if (candidates.length !== 1) return;
  const [{ record: job, step: proof }] = candidates;
  const sha = planStepPattern.exec(proof.name)?.[1];
  if (sha === undefined || proof.conclusion !== "success") return;
  if (job.conclusion !== "success" || job.head_sha !== run.head_sha) return;
  if (job.name !== "Plan" || duplicateName(records, ["Plan"]) !== undefined) return;
  return sha;
}

// A name reported more than once cannot be tied to one result, whatever the conclusions.
function duplicateName(jobs, names) {
  return names.find((name) => jobs.filter((job) => job?.name === name).length > 1);
}

function succeeded(jobs, names, headSha) {
  return names.every((name) => {
    const matching = jobs.filter((job) => job?.name === name);
    return matching.length === 1 && matching[0].conclusion === "success" && matching[0].head_sha === headSha;
  });
}

async function selectJobs({ config, context, api, inputs, checkout }) {
  const { repository, headSha, baseSha, headRef, headRepo, number, runId } = context;
  if (!/^[\w.-]+\/[\w.-]+$/u.test(repository) || !/^[\w.-]+\/[\w.-]+$/u.test(headRepo ?? "")) {
    throw new Error("the repository context is incomplete");
  }
  if (!commitPattern.test(headSha ?? "") || !commitPattern.test(baseSha ?? "")) {
    throw new Error("the pull request commits are missing");
  }
  if (
    typeof headRef !== "string" ||
    headRef.length === 0 ||
    !Number.isSafeInteger(number) ||
    !Number.isSafeInteger(runId)
  ) {
    throw new Error("the pull request context is incomplete");
  }
  const prefix = `/repos/${repository}`;
  const workflowPath = `.github/workflows/${config.workflow}`;
  const listed = await api(
    `${prefix}/actions/workflows/${encodeURIComponent(config.workflow)}/runs?event=pull_request&branch=${encodeURIComponent(headRef)}&per_page=${config.maxRuns}`,
  );
  if (!Array.isArray(listed?.workflow_runs)) throw new Error("the workflow run list is unreadable");
  const runs = listed.workflow_runs
    .filter((run) => samePullRequest(run, context, workflowPath))
    .sort((left, right) => right.id - left.id)
    .slice(0, config.maxRuns);

  const units = configUnits(config);
  const decisions = new Map();
  const baselines = new Map();
  const pending = new Map();
  for (const unit of units) {
    if (unit.fresh) {
      decisions.set(unit.key, { run: true, reason: `Fresh ${unitKind(unit)}s always run.`, cause: "fresh" });
    } else pending.set(unit.key, unit);
  }
  const maxAge = config.maxAgeHours * 60 * 60 * 1000;
  const runRecords = new Map();
  let missing = "No earlier run of this pull request";
  let missingCause = "no-history";
  // Read older runs only when a skipped job, lane or step still needs a baseline.
  async function inspectRun(index) {
    const run = runs[index];
    if (!run || pending.size === 0) return;
    // A proof step is read from the job records, so baseFromPlanStep reads them before the base check.
    // Unreadable records fail the whole plan, as they do below.
    const proofRecords = config.baseFromPlanStep ? await runJobs(api, prefix, run.id) : undefined;
    // A PR workflow tests the synthetic merge. A different or unknown base invalidates every remaining
    // baseline, so the walk stops here.
    if (runBase(run, number, config, proofRecords) !== baseSha) {
      missing = "No earlier run of this pull request against the same base";
      missingCause = "no-history";
      return;
    }
    // The age counts from when the run was created, so a slow run must start inside the window.
    const age = Date.now() - Date.parse(run.created_at);
    // An unreadable or future creation time cannot prove the run is recent, but it is not expired.
    if (!(age >= 0)) {
      missing = "No earlier run of this pull request with a valid creation time";
      missingCause = "no-history";
      return;
    }
    if (age >= maxAge) {
      const ageWindow = config.maxAgeHours === 1 ? "hour" : `${config.maxAgeHours} hours`;
      missing = `No run of this pull request in the last ${ageWindow}`;
      missingCause = "expired";
      return;
    }
    const records = proofRecords ?? (await runJobs(api, prefix, run.id));
    runRecords.set(run.id, records);
    for (const [key, unit] of pending) {
      const evidence = evaluate(unit, config.jobs[unit.job], run, records);
      if (evidence.kind === "absent") continue;
      pending.delete(key);
      if (evidence.kind === "pass") baselines.set(key, { sha: run.head_sha, runId: run.id });
      else {
        const cause = evidence.kind === "ambiguous" ? "ambiguous" : "previous-failure";
        decisions.set(key, { run: true, reason: evidence.reason, cause });
      }
    }
    await inspectRun(index + 1);
  }
  await inspectRun(0);
  for (const [key, unit] of pending) {
    decisions.set(key, { run: true, reason: `${missing} passed this ${unitKind(unit)}.`, cause: missingCause });
  }

  const isShared = matcher([...config.shared, workflowPath, ...inputs]);
  const isIgnored = matcher(config.ignore);
  const knownInputs = units.flatMap((unit) => unit.inputs);
  const isKnown = matcher(units.flatMap((unit) => unit.paths));
  const byKey = new Map(units.map((unit) => [unit.key, unit]));
  /** @type {Map<string, ReturnType<typeof changedFiles>>} */
  const comparisons = new Map();
  await Promise.all(
    Array.from(baselines, async ([key, baseline]) => {
      const unit = byKey.get(key);
      const comparison = comparisons.get(baseline.sha) ?? changedFiles(api, prefix, baseline.sha, headSha, checkout);
      comparisons.set(baseline.sha, comparison);
      const change = await comparison;
      const short = baseline.sha.slice(0, 7);
      if (change.reason) {
        decisions.set(key, { run: true, reason: change.reason, cause: "comparison-unavailable" });
        return;
      }
      const readsPath = matcher(unit.paths);
      let reason = "";
      let cause;
      for (const file of change.files) {
        if (isShared(file) || matchesImpact(config.impactShared, file)) {
          reason = `Shared input ${file} changed since ${short}.`;
          cause = "shared-input";
        } else if (readsPath(file) || matchesImpact(unit.inputs, file)) {
          reason = `${file} changed since ${short}.`;
          cause = "input-changed";
        } else if (
          !isIgnored(file) &&
          !matchesImpact(config.impactIgnore, file) &&
          !isKnown(file) &&
          !matchesImpact(knownInputs, file)
        ) {
          reason = `${file} matches no configured path, so it runs every job.`;
          cause = "unclassified-path";
        }
        if (reason) break;
      }
      decisions.set(key, {
        run: reason !== "",
        reason: reason || `Reusing the success of ${short} in run ${baseline.runId}; no input changed.`,
        ...(cause && { cause }),
        ...(!reason && { commit: baseline.sha }),
      });
    }),
  );
  propagateNeeds(config, units, decisions);
  const result = shapeResult(config, units, decisions, false, { baselines, runRecords });
  // Each reuse reason names one run, and a run has one head, so the reason identifies the full commit.
  const commits = new Map();
  for (const decision of decisions.values()) {
    if (!decision.run && decision.commit) commits.set(decision.reason, decision.commit);
  }
  Object.defineProperty(result, reuseEvidence, { value: { repository, commits }, enumerable: false });
  return result;
}

// Reads every job record of one run in pages of jobsPerPage, up to maxRunJobs records.
// Any inconsistency throws, so the planner falls back to running every job.
async function runJobs(api, prefix, runId) {
  const path = `${prefix}/actions/runs/${runId}/jobs?filter=latest&per_page=${jobsPerPage}`;
  const unreadable = (detail) => new Error(`the jobs of run ${runId} are unreadable (${detail})`);
  const readPage = async (page) => {
    const result = await api(page === 1 ? path : `${path}&page=${page}`);
    if (!Array.isArray(result?.jobs)) throw unreadable(`page ${page} has no job list`);
    if (result.jobs.length > jobsPerPage) throw unreadable(`page ${page} lists more than ${jobsPerPage} jobs`);
    return result;
  };
  const first = await readPage(1);
  let total = first.total_count;
  if (total === undefined) {
    // Without a count only a short first page proves that no further page exists.
    if (first.jobs.length >= jobsPerPage) throw unreadable("the job count is missing");
    total = first.jobs.length;
  } else if (!Number.isSafeInteger(total) || total < 0) {
    throw unreadable("the job count is invalid");
  }
  if (total > maxRunJobs) throw unreadable(`it has ${total} jobs, more than the limit of ${maxRunJobs}`);
  const pages = Math.max(1, Math.ceil(total / jobsPerPage));
  const records = [];
  const ids = new Set();
  // Validate each page before requesting the next one.
  async function collectPage(page, result) {
    if (page > 1 && result.total_count !== total) throw unreadable(`page ${page} reports a different job count`);
    const expected = Math.min(jobsPerPage, total - records.length);
    if (result.jobs.length !== expected) {
      throw unreadable(`page ${page} lists ${result.jobs.length} of ${expected} expected jobs`);
    }
    for (const record of result.jobs) {
      const id = record?.id;
      if (id !== undefined || pages > 1) {
        if (!Number.isSafeInteger(id) || id < 1) throw unreadable("a job record has no valid id");
        if (ids.has(id)) throw unreadable(`job ${id} is listed more than once`);
        ids.add(id);
      }
      records.push(record);
    }
    if (page < pages) await collectPage(page + 1, await readPage(page + 1));
  }
  await collectPage(1, first);
  return records;
}

// GitHub can report a skipped matrix once, without expanded lane names. A job whose name is an
// expression, such as ${{ matrix.os }}, is reported under the opt-in skippedName instead.
function wholeJobSkipped(records, id, job) {
  const { names, skippedName } = job;
  return (
    (names.length > 1 || job.lanes !== undefined) &&
    !records.some((record) => names.includes(record?.name)) &&
    records.some(
      (record) =>
        record?.conclusion === "skipped" &&
        (record.name === id ||
          (skippedName !== undefined && record.name === skippedName) ||
          names.every((name) => name.startsWith(`${record.name} (`))),
    )
  );
}

// Steps of a job record are trustworthy only when every failure is attributable to a configured step.
// An unconfigured step that failed, or a record that failed without any failed step, reruns every step.
function trustedSteps(record, job) {
  const configured = new Set(Object.values(job.steps).map((step) => step.name));
  const failed = record.steps.filter((step) => step?.conclusion !== "success" && step?.conclusion !== "skipped");
  if (failed.some((step) => !configured.has(step?.name))) return false;
  if (record.conclusion === "success") return failed.length === 0;
  return record.conclusion === "failure" && failed.length > 0;
}

function stepOutcome(record, stepName, job, headSha) {
  if (record.conclusion === "skipped") return "absent";
  if (record.head_sha !== headSha || !Array.isArray(record.steps)) return "fail";
  const entries = record.steps.filter((step) => step?.name === stepName);
  if (entries.length > 1) return "ambiguous";
  if (entries.length === 0 || !trustedSteps(record, job)) return "fail";
  if (entries[0].conclusion === "success") return "pass";
  return entries[0].conclusion === "skipped" ? "absent" : "fail";
}

// Classifies the evidence one earlier run holds for one unit:
// pass (verified success), absent (skipped or not scheduled, so look further back),
// fail (failed, cancelled, missing or incomplete: retry) or ambiguous (cannot be attributed).
function evaluate(unit, job, run, records) {
  const names = job.skippedName === undefined ? unit.names : [...unit.names, job.skippedName];
  const duplicate = duplicateName(records, names);
  if (duplicate !== undefined) {
    return {
      kind: "ambiguous",
      reason: `Run ${run.id} reported "${duplicate}" more than once, so its result is ambiguous.`,
    };
  }
  const matches = records.filter((record) => unit.names.includes(record?.name));
  const skippedWhole = wholeJobSkipped(records, unit.job, job);
  // A lane left out of a partial matrix was not scheduled, like a skipped job.
  const laneOmitted =
    unit.lane !== undefined && matches.length === 0 && records.some((record) => job.names.includes(record?.name));
  const allSkipped = matches.length > 0 && matches.every((record) => record.conclusion === "skipped");
  if (unit.step === undefined) {
    if (succeeded(records, unit.names, run.head_sha)) return { kind: "pass" };
    if (skippedWhole || laneOmitted || allSkipped) return { kind: "absent" };
    return {
      kind: "fail",
      reason:
        unit.lane === undefined
          ? `Run ${run.id} did not pass every required lane.`
          : `Run ${run.id} did not pass lane "${unit.names[0]}".`,
    };
  }
  if (skippedWhole || laneOmitted || allSkipped) return { kind: "absent" };
  const outcomes =
    matches.length === unit.names.length
      ? matches.map((record) => stepOutcome(record, unit.stepName, job, run.head_sha))
      : ["fail"];
  if (outcomes.includes("ambiguous")) {
    return {
      kind: "ambiguous",
      reason: `Run ${run.id} reported step "${unit.stepName}" more than once, so its result is ambiguous.`,
    };
  }
  if (outcomes.every((outcome) => outcome === "pass")) return { kind: "pass" };
  if (outcomes.every((outcome) => outcome === "absent")) return { kind: "absent" };
  return { kind: "fail", reason: `Run ${run.id} did not pass step "${unit.stepName}" in every required lane.` };
}

function fileNames(comparison) {
  if (!Array.isArray(comparison.files)) throw new Error("a commit comparison is unreadable");
  return comparison.files.flatMap((file) => {
    const names =
      file?.status === "renamed" || file?.previous_filename !== undefined
        ? [file?.filename, file?.previous_filename]
        : [file?.filename];
    if (names.some((name) => typeof name !== "string" || !name || /[\r\n]/u.test(name)))
      throw new Error("invalid comparison path");
    return names;
  });
}

// GitHub stops at 300 files. Compare the exact commit trees, never the checkout or
// the synthetic PR merge. Disabling rename detection includes both ends as separate paths.
function completeComparison(checkout, previous, headSha, reported) {
  if (!checkout) return;
  try {
    const bytes = execFileSync(
      "git",
      [
        "--no-replace-objects",
        "diff-tree",
        "-r",
        "-z",
        "--name-only",
        "--no-commit-id",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--no-relative",
        "--ignore-submodules=none",
        previous,
        headSha,
        "--",
      ],
      {
        cwd: checkout,
        env: { ...process.env, GIT_NO_LAZY_FETCH: "1", GIT_TERMINAL_PROMPT: "0" },
        stdio: ["ignore", "pipe", "ignore"],
        maxBuffer: 8 * 1024 * 1024,
        timeout: 10000,
      },
    );
    const paths = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes).split("\0");
    if (paths.pop() !== "" || paths.some((path) => !path || /[\r\n]/u.test(path))) return;
    const names = new Set(paths);
    if (reported.every((path) => names.has(path))) return paths;
  } catch {
    // Shallow checkouts, missing trees and unreadable paths cannot prove reuse.
  }
}

async function changedFiles(api, prefix, previous, headSha, checkout) {
  const head = await api(`${prefix}/compare/${previous}...${headSha}`);
  if (head === null) return { reason: `Cannot compare ${previous.slice(0, 7)} with the head.` };
  if (head?.status !== "ahead" && head?.status !== "identical") {
    return { reason: `${previous.slice(0, 7)} is not an ancestor of the head (force push or rebase).` };
  }
  if (!Array.isArray(head.files)) throw new Error("a commit comparison is unreadable");
  if (head.files.length >= compareFileLimit) {
    const files = completeComparison(checkout, previous, headSha, fileNames(head));
    if (files) return { files };
    return { reason: `Too many files changed since ${previous.slice(0, 7)} to compare.` };
  }
  return { files: fileNames(head) };
}

export function gate(needs) {
  if (!needs || typeof needs !== "object" || Array.isArray(needs)) return ["The gate received no needs context."];
  const planned = needs[planJob];
  if (planned?.result !== "success") return [`The ${planJob} job ended ${planned?.result ?? "missing"}.`];
  const output = planned.outputs?.jobs;
  if (typeof output !== "string" || output.trim() === "") {
    return [`The ${planJob} job has no jobs output. Map outputs.jobs to the plan step's jobs output.`];
  }
  let selection;
  try {
    selection = JSON.parse(output);
  } catch {
    return [`The ${planJob} job's jobs output is not valid JSON.`];
  }
  if (!selection || typeof selection !== "object" || Array.isArray(selection)) {
    return [`The ${planJob} job output is not a job selection.`];
  }
  if (Object.keys(selection).length === 0) {
    return [`The ${planJob} job selected no jobs. Its jobs output must list every configured job.`];
  }
  const problems = [];
  const seen = new Map();
  for (const [id, selected] of Object.entries(selection)) {
    const result = Object.hasOwn(needs, id) ? needs[id]?.result : undefined;
    const twin = seen.get(id.toLowerCase());
    seen.set(id.toLowerCase(), id);
    if (!isSelectableId(id)) problems.push(`The selection lists "${id}", which is not a selectable job id.`);
    else if (twin !== undefined)
      problems.push(`The selection lists "${id}" and "${twin}", which differ only by case. List each job id once.`);
    else if (typeof selected !== "boolean") problems.push(`The selection for ${id} is not a boolean.`);
    else if (result === undefined) problems.push(`${id} is not listed in the gate's needs.`);
    else if (selected && result !== "success") problems.push(`${id} was selected and ended ${result}.`);
    else if (!selected && result !== "skipped" && result !== "success") problems.push(`${id} ended ${result}.`);
  }
  // JSON.parse drops earlier duplicate keys. A flat map of job ids to booleans
  // has exactly one colon per id, independent of whitespace or escape sequences.
  if (problems.length === 0 && output.split(":").length - 1 !== Object.keys(selection).length) {
    return [`The ${planJob} job's jobs output repeats a key. List each job id once.`];
  }
  for (const [id, need] of Object.entries(needs)) {
    if (id === planJob || Object.hasOwn(selection, id)) continue;
    if (need?.result !== "success") problems.push(`${id} ended ${need?.result ?? "missing"}.`);
  }
  return problems;
}

export async function githubApi(path, { token, baseUrl = "https://api.github.com", request = fetch }) {
  const response = await request(`${baseUrl}${path}`, {
    signal: AbortSignal.timeout(10000),
    headers: {
      Accept: "application/vnd.github+json",
      Authorization: `Bearer ${token}`,
      "X-GitHub-Api-Version": "2026-03-10",
    },
  });
  if (response.status === 404) return null;
  if (!response.ok) throw new Error(`GitHub API request failed (HTTP ${response.status})`);
  return response.json();
}

export function parseArguments(argv) {
  const [command, ...rest] = argv;
  const options = { command, config: ".github/incremental-ci.json", full: false };
  for (let index = 0; index < rest.length; index += 1) {
    const argument = rest[index];
    if (argument === "--full" && command === "plan") options.full = true;
    else if (argument === "--config" && command === "plan" && rest[index + 1]) {
      options.config = rest[index + 1];
      index += 1;
    } else throw new Error(`Unknown argument ${argument}.`);
  }
  if (command !== "plan" && command !== "gate") {
    throw new Error("Usage: incremental-ci.mjs plan [--config <path>] [--full] | gate");
  }
  return options;
}

// Step outputs. Every value is single-line JSON or a boolean, so no delimiter is needed.
export function outputLines(result) {
  const lines = [
    `jobs=${JSON.stringify(result.jobs)}`,
    `full=${result.full}`,
    `steps=${JSON.stringify(result.steps)}`,
    `matrix=${JSON.stringify(result.matrix)}`,
    `selection=${JSON.stringify({ version: 1, ...result })}`,
  ];
  for (const [id, selected] of Object.entries(result.jobs)) lines.push(`run-${id}=${selected}`);
  if (result.metrics) lines.push(`metrics=${JSON.stringify(result.metrics)}`);
  if (result.release) lines.push(`release=${result.release.state}`);
  return lines;
}

export function formatDuration(seconds) {
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  const parts = [hours > 0 && `${hours}h`, minutes > 0 && `${minutes}m`, `${seconds % 60}s`].filter(Boolean);
  return parts.length > 1 && parts.at(-1) === "0s" ? parts.slice(0, -1).join(" ") : parts.join(" ");
}

function metricsMarkdown(metrics) {
  const { units, saved, misses } = metrics;
  const plural = (count, word) => `${count} ${word}${count === 1 ? "" : "s"}`;
  let savedText = "No reused result had timing, so no runner time saving is estimated.";
  if (saved.measured > 0) {
    savedText =
      `Estimated runner time saved: ${formatDuration(saved.seconds)} from ${plural(saved.measured, "reused result")}` +
      (saved.unmeasured > 0 ? ` (${saved.unmeasured} more without timing).` : ".");
  } else if (saved.unmeasured === 0) savedText = "Nothing was reused, so no runner time was saved.";
  const lines = ["", `Reran ${units.rerun} of ${plural(units.total, "unit")} and reused ${units.reused}. ${savedText}`];
  const broad = metrics.broadReruns;
  if (broad?.measured) {
    lines.push(
      "",
      `Shared or unclassified inputs triggered work that previously took ${formatDuration(broad.seconds)} across ${plural(broad.measured, "measured result")}. Review the input rules before narrowing them.`,
    );
  }
  const causes = Object.entries(misses).sort(([left], [right]) => left.localeCompare(right));
  if (causes.length > 0) {
    lines.push(
      "",
      "| Rerun cause | Units |",
      "| --- | --- |",
      ...causes.map(([cause, count]) => `| ${cause} | ${count} |`),
    );
  }
  return lines;
}

// Rewrites a reuse reason to name its commit by an 8-character ID linked to the commit page.
// The JSON reason keeps its 7-character ID. Without a valid server URL, the ID is not linked.
function reuseText(reason, evidence, serverUrl) {
  const commit = evidence?.commits.get(reason);
  if (!commit) return reason;
  const id = `\`${commit.slice(0, 8)}\``;
  const server = typeof serverUrl === "string" ? serverUrl.replace(/\/+$/u, "") : "";
  const label = /^https:\/\/[A-Za-z0-9.-]+(?::\d+)?$/u.test(server)
    ? `[${id}](${server}/${evidence.repository}/commit/${commit})`
    : id;
  return reason.replace(` ${commit.slice(0, 7)} `, ` ${label} `);
}

// One row per job, followed by one row per lane or step of jobs that configure them.
export function summaryMarkdown(result, { serverUrl = "https://github.com" } = {}) {
  const evidence = result[reuseEvidence];
  const row = (label, run, reason) =>
    `| ${label} | ${run ? "run" : "reuse"} | ${reuseText(reason, evidence, serverUrl).replaceAll("|", "\\|")} |`;
  const rows = Object.keys(result.jobs).flatMap((id) => [
    row(id, result.jobs[id], result.reasons[id]),
    ...(result.units[id] ?? []).map((unit) =>
      row([id, unit.lane, unit.step].filter((part) => part !== undefined).join(" / "), unit.run, unit.reason),
    ),
  ]);
  const metrics = result.metrics ? metricsMarkdown(result.metrics) : [];
  return ["## Incremental CI", "", "| Job | Decision | Reason |", "| --- | --- | --- |", ...rows, ...metrics, ""].join(
    "\n",
  );
}

// GitHub reports repository-relative paths even when --config is absolute.
export function plannerInputs(root, path, workflow) {
  const repositoryPath = (file) => relative(root, resolve(root, file)).split(sep).join("/");
  const inputs = [repositoryPath(path), `.github/workflows/${workflow}`];
  const script = repositoryPath(fileURLToPath(import.meta.url));
  if (!script.startsWith("..")) inputs.push(script);
  return inputs;
}

async function main(argv, env) {
  const options = parseArguments(argv);
  if (options.command === "gate") {
    let needs;
    try {
      needs = JSON.parse(env.INCREMENTAL_CI_NEEDS ?? "");
    } catch {
      needs = undefined;
    }
    const problems = gate(needs);
    if (problems.length > 0) throw new Error(problems.join("\n"));
    process.stdout.write("Every selected job passed.\n");
    return;
  }
  const raw = JSON.parse(await readFile(options.config, "utf8"));
  const graph = raw?.impact === undefined ? undefined : JSON.parse(await readFile(impactPath(raw.impact), "utf8"));
  const config = loadConfig(raw, graph);
  if (config.baseFromRunName) {
    process.stderr.write(
      "Quality 6 deprecates baseFromRunName. Switch to baseFromPlanStep together with the Record PR base step. See docs/incremental-ci.md.\n",
    );
  }
  const event = env.GITHUB_EVENT_PATH ? JSON.parse(await readFile(env.GITHUB_EVENT_PATH, "utf8")) : {};
  const context = pullRequestContext(env, event, { full: options.full });
  const inputs = plannerInputs(process.cwd(), options.config, config.workflow);
  const token = env.GITHUB_TOKEN || env.GH_TOKEN;
  const api = (path) => {
    if (!token) throw new Error("no GitHub token");
    return githubApi(path, { token, baseUrl: env.GITHUB_API_URL || undefined });
  };
  const result = await plan({ config, context, api, inputs, checkout: process.cwd() });
  if (env.GITHUB_OUTPUT) await appendFile(env.GITHUB_OUTPUT, `${outputLines(result).join("\n")}\n`);
  const summary = summaryMarkdown(result, { serverUrl: env.GITHUB_SERVER_URL || undefined });
  if (env.GITHUB_STEP_SUMMARY) await appendFile(env.GITHUB_STEP_SUMMARY, summary);
  process.stdout.write(summary);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    await main(process.argv.slice(2), process.env);
  } catch (error) {
    process.stderr.write(`${error instanceof Error ? error.message : "Incremental CI failed."}\n`);
    process.exitCode = 1;
  }
}
