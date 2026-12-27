// Incremental CI job selection. Standalone: Node 20+, no dependencies.
// Documentation: https://github.com/santi020k/quality/blob/main/docs/incremental-ci.md
import { appendFile, readFile } from "node:fs/promises";
import { relative, sep } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const commitPattern = /^[0-9a-f]{40}$/u;
const jobIdPattern = /^[A-Za-z_][A-Za-z0-9_-]*$/u;
const compareFileLimit = 300;
const planJob = "plan";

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
    rejectUnknownKeys(node, ["command", "args", "working_directory", "inputs", "depends_on", "always"], id);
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

function isSelectableId(id) {
  return jobIdPattern.test(id) && id !== planJob && !Object.hasOwn(Object.prototype, id);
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

export function loadConfig(raw, graph) {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw new Error("Configuration must be an object.");
  rejectUnknownKeys(
    raw,
    ["$schema", "impact", "workflow", "jobs", "shared", "ignore", "fullLabels", "maxRuns"],
    "Configuration",
  );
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
  for (const [id, job] of Object.entries(raw.jobs)) {
    if (!isSelectableId(id)) throw new Error(`"${id}" is not a selectable job id.`);
    if (!job || typeof job !== "object" || Array.isArray(job)) throw new Error(`jobs.${id} must be an object.`);
    rejectUnknownKeys(job, ["name", "paths", "fresh", "node", "nodes"], `jobs.${id}`);
    if (job.fresh !== undefined && typeof job.fresh !== "boolean")
      throw new Error(`jobs.${id}.fresh must be a boolean.`);
    const names = typeof job.name === "string" ? [job.name] : stringList(job.name, `jobs.${id}.name`, [id]);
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
    const { ids: nodeIds, inputs, fresh } = mappedNodes(job, id, impact);
    const paths = globList(job.paths, `jobs.${id}.paths`);
    if (!fresh && paths.length === 0 && inputs.size === 0) {
      const target =
        nodeIds.length === 1
          ? `impact node ${nodeIds[0]}, which has`
          : `impact nodes ${nodeIds.join(", ")}, which have`;
      throw new Error(
        nodeIds.length > 0
          ? `jobs.${id} maps to ${target} no inputs, so a reused result could hide a regression. ` +
              `Add inputs to the node, add "paths" to the job, or set "fresh": true to run it every time.`
          : `jobs.${id} declares no inputs, so a reused result could hide a regression. ` +
              `Add "paths" with the globs it reads, map it to an impact node with "node", or set "fresh": true to run it every time.`,
      );
    }
    jobs[id] = {
      names,
      paths,
      fresh,
      ...(nodeIds.length > 0 && { inputs: [...inputs] }),
    };
  }
  const maxRuns = raw.maxRuns ?? 30;
  if (!Number.isSafeInteger(maxRuns) || maxRuns < 1 || maxRuns > 100) throw new Error("maxRuns must be 1 to 100.");
  return {
    workflow: raw.workflow,
    ...(impact && { impactShared: impact.shared, impactIgnore: impact.ignore }),
    jobs,
    shared: globList(raw.shared, "shared"),
    ignore: globList(raw.ignore, "ignore"),
    fullLabels: stringList(raw.fullLabels, "fullLabels", ["ci:full"]),
    maxRuns,
  };
}

export function pullRequestContext(env, event) {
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
    labels: Array.isArray(pullRequest?.labels)
      ? pullRequest.labels.map((label) => label?.name).filter((name) => typeof name === "string")
      : [],
    force: env.INCREMENTAL_CI_FULL === "true",
  };
}

function everyJob(config, reason, full) {
  const ids = Object.keys(config.jobs);
  return {
    full,
    jobs: Object.fromEntries(ids.map((id) => [id, true])),
    reasons: Object.fromEntries(ids.map((id) => [id, reason])),
  };
}

// inputs: implicit shared files (the configuration, the workflow and this script).
export async function plan({ config, context, api, inputs = [] }) {
  if (context.eventName !== "pull_request") {
    return everyJob(config, `The ${context.eventName || "unknown"} event runs every job.`, true);
  }
  if (context.force) return everyJob(config, "A full run was requested.", true);
  const label = config.fullLabels.find((name) => context.labels.includes(name));
  if (label) return everyJob(config, `The ${label} label requests a full run.`, true);
  try {
    return await selectJobs({ config, context, api, inputs });
  } catch (error) {
    const message = error instanceof Error ? error.message : "unknown error";
    return everyJob(config, `Previous results are unavailable (${message}), so every job runs.`, true);
  }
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

async function selectJobs({ config, context, api, inputs }) {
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

  const ids = Object.keys(config.jobs);
  const jobs = {};
  const reasons = {};
  const baselines = new Map();
  const pending = new Set();
  for (const id of ids) {
    if (config.jobs[id].fresh) {
      jobs[id] = true;
      reasons[id] = "Fresh jobs always run.";
    } else {
      pending.add(id);
    }
  }
  // Read older runs only when a skipped job still needs a baseline.
  async function inspectRun(index) {
    const run = runs[index];
    if (!run || pending.size === 0) return;
    const pr = run.pull_requests.find((item) => item?.number === number);
    // A PR workflow tests the synthetic merge. A different base invalidates every remaining baseline.
    const age = Date.now() - Date.parse(run.created_at);
    if (pr.base?.sha !== baseSha || pr.head?.sha !== run.head_sha || !(age >= 0 && age < 4 * 60 * 60 * 1000)) return;
    const result = await api(`${prefix}/actions/runs/${run.id}/jobs?filter=latest&per_page=100`);
    if (!Array.isArray(result?.jobs) || result.total_count > result.jobs.length)
      throw new Error(`the jobs of run ${run.id} are unreadable`);
    for (const id of pending) {
      const duplicate = duplicateName(result.jobs, config.jobs[id].names);
      if (duplicate !== undefined) {
        jobs[id] = true;
        reasons[id] = `Run ${run.id} reported "${duplicate}" more than once, so its result is ambiguous.`;
        pending.delete(id);
      } else if (succeeded(result.jobs, config.jobs[id].names, run.head_sha)) {
        baselines.set(id, { sha: run.head_sha, runId: run.id });
        pending.delete(id);
      } else {
        const names = config.jobs[id].names;
        const matches = result.jobs.filter((job) => names.includes(job.name));
        // GitHub can report a skipped matrix once, without expanded lane names.
        const skippedMatrix =
          names.length > 1 &&
          matches.length === 0 &&
          result.jobs.some(
            (job) =>
              job.conclusion === "skipped" &&
              (job.name === id || names.every((name) => name.startsWith(`${job.name} (`))),
          );
        if (skippedMatrix || (matches.length > 0 && matches.every((job) => job.conclusion === "skipped"))) continue;
        jobs[id] = true;
        reasons[id] = `Run ${run.id} did not pass every required lane.`;
        pending.delete(id);
      }
    }
    await inspectRun(index + 1);
  }
  await inspectRun(0);
  for (const id of pending) {
    jobs[id] = true;
    reasons[id] = "No earlier run of this pull request passed this job.";
  }

  const isShared = matcher([...config.shared, workflowPath, ...inputs]);
  const isIgnored = matcher(config.ignore);
  const knownInputs = ids.flatMap((id) => config.jobs[id].inputs ?? []);
  const isKnown = matcher(ids.flatMap((id) => config.jobs[id].paths));
  /** @type {Map<string, ReturnType<typeof changedFiles>>} */
  const comparisons = new Map();
  await Promise.all(
    Array.from(baselines, async ([id, baseline]) => {
      const comparison = comparisons.get(baseline.sha) ?? changedFiles(api, prefix, baseline.sha, headSha);
      comparisons.set(baseline.sha, comparison);
      const change = await comparison;
      const short = baseline.sha.slice(0, 7);
      if (change.reason) {
        jobs[id] = true;
        reasons[id] = change.reason;
        return;
      }
      const readsPath = matcher(config.jobs[id].paths);
      let reason = "";
      for (const file of change.files) {
        if (isShared(file) || matchesImpact(config.impactShared, file))
          reason = `Shared input ${file} changed since ${short}.`;
        else if (readsPath(file) || matchesImpact(config.jobs[id].inputs, file))
          reason = `${file} changed since ${short}.`;
        else if (
          !isIgnored(file) &&
          !matchesImpact(config.impactIgnore, file) &&
          !isKnown(file) &&
          !matchesImpact(knownInputs, file)
        )
          reason = `${file} matches no configured path, so it runs every job.`;
        if (reason) break;
      }
      jobs[id] = reason !== "";
      reasons[id] = reason || `Reusing the success of ${short} in run ${baseline.runId}; no input changed.`;
    }),
  );

  const ordered = Object.fromEntries(ids.map((id) => [id, jobs[id]]));
  const orderedReasons = Object.fromEntries(ids.map((id) => [id, reasons[id]]));
  return { full: false, jobs: ordered, reasons: orderedReasons };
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

async function changedFiles(api, prefix, previous, headSha) {
  const head = await api(`${prefix}/compare/${previous}...${headSha}`);
  if (head === null) return { reason: `Cannot compare ${previous.slice(0, 7)} with the head.` };
  if (head?.status !== "ahead" && head?.status !== "identical") {
    return { reason: `${previous.slice(0, 7)} is not an ancestor of the head (force push or rebase).` };
  }
  if (!Array.isArray(head.files)) throw new Error("a commit comparison is unreadable");
  if (head.files.length >= compareFileLimit) {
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
  for (const [id, selected] of Object.entries(selection)) {
    const result = Object.hasOwn(needs, id) ? needs[id]?.result : undefined;
    if (!isSelectableId(id)) problems.push(`The selection lists "${id}", which is not a selectable job id.`);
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

function repositoryPath(path) {
  return path.split(sep).join("/").replace(/^\.\//u, "");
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
  const event = env.GITHUB_EVENT_PATH ? JSON.parse(await readFile(env.GITHUB_EVENT_PATH, "utf8")) : {};
  const context = pullRequestContext(env, event);
  if (options.full) context.force = true;
  const script = repositoryPath(relative(process.cwd(), fileURLToPath(import.meta.url)));
  const inputs = [repositoryPath(options.config), `.github/workflows/${config.workflow}`];
  if (!script.startsWith("..")) inputs.push(script);
  const token = env.GITHUB_TOKEN || env.GH_TOKEN;
  const api = (path) => {
    if (!token) throw new Error("no GitHub token");
    return githubApi(path, { token, baseUrl: env.GITHUB_API_URL || undefined });
  };
  const result = await plan({ config, context, api, inputs });
  const lines = [`jobs=${JSON.stringify(result.jobs)}`, `full=${result.full}`];
  for (const [id, selected] of Object.entries(result.jobs)) lines.push(`run-${id}=${selected}`);
  if (env.GITHUB_OUTPUT) await appendFile(env.GITHUB_OUTPUT, `${lines.join("\n")}\n`);
  const rows = Object.keys(result.jobs).map(
    (id) => `| ${id} | ${result.jobs[id] ? "run" : "reuse"} | ${result.reasons[id].replaceAll("|", "\\|")} |`,
  );
  const summary = ["## Incremental CI", "", "| Job | Decision | Reason |", "| --- | --- | --- |", ...rows, ""].join(
    "\n",
  );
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
