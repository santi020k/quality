// Plans every impact graph node without compiling the CLI, so a mandatory full CI run can start
// its jobs at once. It mirrors `quality impact plan --full`: every node is selected and the batches
// are dependency layers sorted by node id. The `Release checks` job compares the CLI's own full plan
// with this one, and the required gate fails when they differ.
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

export function fullPlan(graph) {
  const nodes = graph?.nodes;
  if (!nodes || typeof nodes !== "object" || Array.isArray(nodes)) throw new Error("The impact graph has no nodes.");
  const pending = new Set(Object.keys(nodes).sort());
  if (pending.size === 0) throw new Error("The impact graph has no nodes.");
  for (const id of pending) {
    for (const dependency of nodes[id]?.depends_on ?? []) {
      if (!Object.hasOwn(nodes, dependency)) throw new Error(`Unknown prerequisite ${dependency} for ${id}`);
    }
  }
  const complete = new Set();
  const batches = [];
  while (pending.size > 0) {
    const ready = [...pending].filter((id) =>
      (nodes[id].depends_on ?? []).every((dependency) => complete.has(dependency)),
    );
    if (ready.length === 0) throw new Error("The impact graph contains a cycle.");
    for (const id of ready) {
      pending.delete(id);
      complete.add(id);
    }
    batches.push(ready);
  }
  return {
    full_requested: true,
    source: "graph",
    selected: Object.keys(nodes)
      .sort()
      .map((id) => ({ id })),
    batches,
  };
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const config = JSON.parse(readFileSync(process.argv[2] ?? ".github/incremental-ci.json", "utf8"));
  const graph = JSON.parse(readFileSync(config.impact, "utf8"));
  process.stdout.write(`${JSON.stringify(fullPlan(graph))}\n`);
}
