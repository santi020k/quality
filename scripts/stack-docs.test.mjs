import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
const uses = { always: "Every project", astro: "Astro" };

test("the stack guide lists the tools and versions that the check uses", () => {
  const { tools } = JSON.parse(read("crates/quality-cli/src/stack.json"));
  const expected = tools
    .filter((tool) => !tool.replaced_by)
    .map((tool) => [
      uses[tool.use],
      `[${tool.name}](${tool.docs})`,
      tool.recommended ?? "The one that you run",
      tool.purpose,
    ]);
  const section = read("apps/site/src/content/docs/stack.md").split("## Which tools to use")[1].split("\n## ")[0];
  const rows = section
    .split("\n")
    .filter((line) => line.startsWith("|"))
    .slice(2)
    .map((line) =>
      line
        .split("|")
        .slice(1, -1)
        .map((cell) => cell.trim()),
    );
  assert.deepEqual(rows, expected);
});

test("the guide installs, and the repository pins, the Tilde version that the stack recommends", () => {
  const { tools } = JSON.parse(read("crates/quality-cli/src/stack.json"));
  const { recommended } = tools.find((tool) => tool.id === "tilde");
  const guide = read("apps/site/src/content/docs/adapters.md");
  const versions = [...guide.matchAll(/santi020k\/tilde(?:\/| | --tag )(v\d[^\s/]*)/g)].map((match) => match[1]);
  assert.ok(versions.length >= 2, "the adapters guide does not install Tilde");
  assert.deepEqual([...new Set(versions)], [`v${recommended}`]);
  // Quality runs the Tilde of the lockfile from node_modules/.bin, so no workflow installs another.
  assert.equal(JSON.parse(read("package.json")).devDependencies["@santi020k/tilde"], recommended);
  for (const workflow of [
    ".github/workflows/adapter-compatibility.yml",
    ".github/workflows/ci.yml",
    ".github/workflows/release.yml",
  ]) {
    assert.ok(!read(workflow).includes("santi020k/tilde"), `${workflow} installs its own Tilde`);
  }
});
