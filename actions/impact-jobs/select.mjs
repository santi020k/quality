// Combine the base-relative impact plan and the jobs still needed after PR reuse.
import { appendFileSync, readFileSync } from "node:fs";

const config = JSON.parse(readFileSync(process.argv[5] ?? ".github/incremental-ci.json", "utf8"));
const graph = JSON.parse(readFileSync(config.impact, "utf8"));
const plan = JSON.parse(readFileSync(process.argv[2], "utf8"));
const jobs = JSON.parse(process.argv[3]);
if (!jobs || Array.isArray(jobs) || Object.keys(jobs).length !== Object.keys(config.jobs).length)
  throw new Error("Job selection does not match the configuration.");
const nodes = Object.create(null);
const owners = new Map();

for (const [job, spec] of Object.entries(config.jobs)) {
  if (!Object.hasOwn(jobs, job) || typeof jobs[job] !== "boolean") throw new Error(`Missing selection for ${job}`);
  const ids = spec.nodes ?? (spec.node ? [spec.node] : []);
  if (!ids.length) continue;
  nodes[job] = [];
  for (const id of ids) {
    if (!Object.hasOwn(graph.nodes, id) || owners.has(id)) throw new Error(`Unknown or duplicate node ${id}`);
    owners.set(id, job);
  }
}

// The CLI orders each prerequisite before its dependents. They share a runner
// so the browser suite can use the site build without uploading an artifact.
const seen = new Set();
for (const id of plan.batches.flat()) {
  if (!Object.hasOwn(graph.nodes, id)) throw new Error(`Each selected graph node needs exactly one CI job: ${id}`);
  if (seen.has(id)) throw new Error(`Duplicate planned node ${id}`);
  const dependencies = graph.nodes[id]?.depends_on ?? [];
  const candidates = new Set();
  for (const dependency of dependencies) {
    if (!seen.has(dependency)) throw new Error(`Missing prerequisite ${dependency} for ${id}`);
    candidates.add(owners.get(dependency));
  }
  seen.add(id);
  if (owners.has(id)) candidates.add(owners.get(id));
  if (candidates.size !== 1 || candidates.has(undefined)) {
    throw new Error(`Each selected graph node needs exactly one CI job: ${id}`);
  }
  const [owner] = candidates;
  owners.set(id, owner);
  nodes[owner].push(id);
}

if (plan.selected.length !== seen.size || plan.selected.some(({ id }) => !seen.has(id)))
  throw new Error("The impact plan batches and selected nodes disagree.");
for (const [id, spec] of Object.entries(graph.nodes)) {
  if (spec.always && !seen.has(id)) throw new Error(`Missing mandatory node ${id}`);
}
for (const [job, ids] of Object.entries(nodes)) {
  if (ids.length === 0) jobs[job] = false;
}

process.stdout.write(`jobs=${JSON.stringify(jobs)}\n`);
process.stdout.write(`nodes=${JSON.stringify(nodes)}\n`);
const summary = ["## Graph nodes\n\n| Job | Runs | Graph nodes |\n| --- | --- | --- |"];
for (const [job, selected] of Object.entries(jobs)) {
  summary.push(`| ${job} | ${selected} | ${nodes[job]?.join(", ") ?? ""} |`);
}
appendFileSync(process.argv[4], `${summary.join("\n")}\n`);
