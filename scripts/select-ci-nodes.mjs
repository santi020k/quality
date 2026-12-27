// Combine the base-relative impact plan and the jobs still needed after PR reuse.
import { appendFileSync, readFileSync } from "node:fs";

const graph = JSON.parse(readFileSync("quality-impact.json", "utf8"));
const config = JSON.parse(readFileSync(".github/incremental-ci.json", "utf8"));
const plan = JSON.parse(readFileSync(process.argv[2], "utf8"));
const jobs = JSON.parse(process.argv[3]);
const nodes = {};
const owners = new Map();

for (const [job, spec] of Object.entries(config.jobs)) {
  if (typeof jobs[job] !== "boolean") throw new Error(`Missing selection for ${job}`);
  if (!spec.node) continue;
  nodes[job] = [];
  if (owners.has(spec.node)) throw new Error(`Multiple jobs own ${spec.node}`);
  owners.set(spec.node, job);
}

// The CLI orders each prerequisite before its dependents. They share a runner
// so the browser suite can use the site build without uploading an artifact.
for (const id of plan.batches.flat()) {
  const dependencies = graph.nodes[id]?.depends_on ?? [];
  const candidates = new Set();
  for (const dependency of dependencies) candidates.add(owners.get(dependency));
  if (owners.has(id)) candidates.add(owners.get(id));
  if (candidates.size !== 1 || candidates.has(undefined)) {
    throw new Error(`Each selected graph node needs exactly one CI job: ${id}`);
  }
  const [owner] = candidates;
  owners.set(id, owner);
  nodes[owner].push(id);
}

for (const [job, ids] of Object.entries(nodes)) {
  if (ids.length === 0) jobs[job] = false;
}

console.log(`jobs=${JSON.stringify(jobs)}`);
console.log(`nodes=${JSON.stringify(nodes)}`);
const summary = ["## Graph nodes\n\n| Job | Runs | Graph nodes |\n| --- | --- | --- |"];
for (const [job, selected] of Object.entries(jobs)) {
  summary.push(`| ${job} | ${selected} | ${nodes[job]?.join(", ") ?? ""} |`);
}
appendFileSync(process.argv[4], `${summary.join("\n")}\n`);
