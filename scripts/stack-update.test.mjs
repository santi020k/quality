import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import { files, isNewer, updateText } from "./stack-update.mjs";

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
const { tools } = JSON.parse(read("crates/quality-cli/src/stack.json"));
const find = (id) => tools.find((tool) => tool.id === id);

test("only a higher stable version is an update", () => {
  assert.ok(isNewer("1.10.0", "1.9.3"));
  assert.ok(isNewer("2.0.0", "1.9.3"));
  assert.ok(!isNewer("1.9.3", "1.9.3"));
  assert.ok(!isNewer("1.8.9", "1.9.3"));
  assert.ok(!isNewer("2.0.0-beta.1", "1.9.3"));
});

test("an update reaches every copy of a version", () => {
  const to = "98.76.54";
  const biome = "87.65.43";
  const updates = [
    { tool: find("pawl"), to, requires: { "@biomejs/biome": biome } },
    { tool: find("og"), to },
    { tool: find("tilde"), to },
  ];
  const updated = new Map(
    files.map((path) => [path, updates.reduce((text, update) => updateText(path, text, update), read(path))]),
  );
  const list = JSON.parse(updated.get("crates/quality-cli/src/stack.json")).tools;
  for (const { tool } of updates) assert.equal(list.find(({ id }) => id === tool.id).recommended, to);
  assert.equal(list.find(({ id }) => id === "pawl").requires["@biomejs/biome"], biome);
  assert.equal(list.find(({ id }) => id === "lumen").recommended, find("lumen").recommended);

  const manifest = JSON.parse(updated.get("package.json")).devDependencies;
  assert.deepEqual(
    [manifest["@santi020k/pawl"], manifest["@santi020k/pawl-policy"], manifest["@biomejs/biome"]],
    [to, to, biome],
  );
  assert.equal(JSON.parse(updated.get("apps/site/package.json")).devDependencies["@santi020k/og"], to);
  assert.equal(JSON.parse(updated.get("package.json")).devDependencies["@santi020k/tilde"], to);
  // The release-age exemptions follow the package and the binary of each platform.
  const workspace = updated.get("pnpm-workspace.yaml");
  for (const name of ["@santi020k/tilde", "@santi020k/tilde-linux-x64-gnu", "@santi020k/tilde-darwin-arm64"]) {
    assert.ok(workspace.includes(`"${name}@${to}"`), name);
  }
  const stale = workspace.split("\n").filter((line) => line.includes(`@santi020k/tilde`) && !line.includes(to));
  assert.deepEqual(stale, []);

  const presets = updated.get("crates/quality-cli/src/presets.rs");
  for (const line of [
    `PAWL_VERSION: &str = "${to}"`,
    `BIOME_VERSION: &str = "${biome}"`,
    `TILDE_VERSION: &str = "${to}"`,
  ]) {
    assert.ok(presets.includes(line), line);
  }
  const rows = updated.get("apps/site/src/content/docs/stack.md").split("\n");
  const before = read("apps/site/src/content/docs/stack.md").split("\n");
  assert.deepEqual(
    rows.map((row) => row.length),
    before.map((row) => row.length),
  );
  // No file still names the old Tilde release beside its repository.
  const old = `v${find("tilde").recommended}`;
  for (const [path, text] of updated) {
    const left = text.split("\n").filter((line) => line.includes("santi020k/tilde") && line.includes(old));
    assert.deepEqual(left, [], path);
  }
});

test("a Tilde update reaches its npm package and its release tag", () => {
  const tool = find("tilde");
  const from = tool.recommended;
  const text = [
    `{"devDependencies": {"@santi020k/tilde": "${from}", "@santi020k/tilde-darwin-arm64": "${from}"}}`,
    `curl -fsSL https://raw.githubusercontent.com/santi020k/tilde/v${from}/install.sh | sh -s -- santi020k/tilde v${from}`,
  ].join("\n");
  const [manifest, installer] = updateText("package.json", text, { tool, to: "98.76.54" }).split("\n");
  assert.deepEqual(Object.values(JSON.parse(manifest).devDependencies), ["98.76.54", from]);
  assert.equal(installer.match(/98\.76\.54/g)?.length, 2, installer);
});
