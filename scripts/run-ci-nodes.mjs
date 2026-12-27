// Each runner receives its ordered subset from the same impact plan as the gate.
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";

const graph = JSON.parse(readFileSync("quality-impact.json", "utf8"));
const nodes = JSON.parse(process.argv[2] ?? "[]");
if (!Array.isArray(nodes) || nodes.length === 0) {
  throw new Error("The plan selected this job without a graph node.");
}
for (const id of nodes) {
  if (typeof id !== "string" || !Object.hasOwn(graph.nodes, id)) throw new Error(`Unknown graph node ${id}.`);
  const { command, args = [], working_directory: cwd } = graph.nodes[id];
  console.log(`::group::${id}`);
  const result = spawnSync(command, args, { cwd, stdio: "inherit" });
  console.log("::endgroup::");
  if (result.error) throw result.error;
  if (result.status !== 0) process.exit(result.status ?? 1);
}
