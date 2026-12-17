import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
const uses = { always: "Every project", javascript: "JavaScript", astro: "Astro", optional: "Where you want it" };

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

test("the guides and workflows install the Tilde version that the stack recommends", () => {
  const { tools } = JSON.parse(read("crates/quality-cli/src/stack.json"));
  const expected = `v${tools.find((tool) => tool.id === "tilde").recommended}`;
  const files = [
    "apps/site/src/content/docs/adapters.md",
    ".github/workflows/adapter-compatibility.yml",
    ".github/workflows/ci.yml",
    ".github/workflows/release.yml",
  ];
  for (const file of files) {
    const versions = [...read(file).matchAll(/santi020k\/tilde(?:\/| | --tag )(v\d[^\s/]*)/g)].map((match) => match[1]);
    assert.ok(versions.length >= 2, `${file} does not install Tilde`);
    assert.deepEqual([...new Set(versions)], [expected], file);
  }
});
