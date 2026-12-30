// Each runner receives its ordered subset from the same impact plan as the gate.
import { spawnSync } from "node:child_process";
import { readFileSync, statSync } from "node:fs";

const config = process.argv[3] ?? ".github/incremental-ci.json";
const { impact } = JSON.parse(readFileSync(config, "utf8"));
const graph = JSON.parse(readFileSync(impact, "utf8"));
const nodes = JSON.parse(process.argv[2] ?? "[]");
if (!Array.isArray(nodes) || nodes.length === 0) {
  throw new Error("The plan selected this job without a graph node.");
}
const seen = new Set();
for (const id of nodes) {
  if (typeof id !== "string" || !Object.hasOwn(graph.nodes, id)) throw new Error(`Unknown graph node ${id}.`);
  if (seen.has(id) || graph.nodes[id].depends_on?.some((dep) => !seen.has(dep))) {
    throw new Error(`Duplicate node or missing prerequisite for ${id}`);
  }
  seen.add(id);
}
for (const id of nodes) {
  const { command, args = [], working_directory: cwd, outputs = [] } = graph.nodes[id];
  process.stdout.write(`::group::${id}\n`);
  const result = spawnSync(command, args, { cwd, stdio: "inherit" });
  process.stdout.write("::endgroup::\n");
  if (result.error) throw result.error;
  if (result.status !== 0) process.exit(result.status ?? 1);
  // Like quality impact run, resolve declared files from the project root, even for nested commands.
  for (const file of outputs) {
    if (!statSync(file, { throwIfNoEntry: false })?.isFile()) {
      throw new Error(`${id} did not produce declared output \`${file}\``);
    }
  }
}
