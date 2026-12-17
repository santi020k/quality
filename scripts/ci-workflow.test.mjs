import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import test from "node:test";

const repository = resolve(import.meta.dirname, "..");
const read = (path) => readFileSync(resolve(repository, path), "utf8");
const { scripts } = JSON.parse(read("package.json"));
const impact = JSON.parse(read("quality-impact.json"));
const commands = Object.values(impact.nodes).map((node) => [node.command, ...node.args].join(" "));

test("release and pre-push gates stay full", () => {
  assert.equal(scripts["pre-push"], "pnpm run validate");
  assert.doesNotMatch(scripts.validate, /impact/);
  assert.match(read(".github/workflows/release.yml"), /run: pnpm validate/);
});

test("the complete impact graph covers every part of the validation gate", () => {
  const workspaces = ["apps/site", "crates/quality-cli", "packages/action"].map(
    (path) => JSON.parse(read(`${path}/package.json`)).name,
  );
  for (const name of workspaces) {
    assert.ok(commands.includes(`pnpm exec turbo run check test build --filter=${name}`), name);
  }
  // Turbo's `test` and `build` are the workspace commands above.
  const parts = scripts.validate.split(" && ").map((part) => part.replace(/^pnpm run /, ""));
  for (const part of parts.filter((name) => !["test", "build"].includes(name))) {
    assert.ok(commands.includes(`pnpm run ${part}`), part);
  }
  assert.equal(scripts.test, "turbo run test && pnpm playground:verify");
  assert.ok(commands.includes("pnpm run playground:verify"));
  assert.ok(commands.includes("pnpm test:site"));
});

// Every Cargo command deletes and links `target/debug/quality` again, even when
// nothing changed. The integration tests start that binary throughout their run,
// and other impact nodes run Cargo beside them, so the tests build their own.
test("the Rust tests start a binary that no other Cargo command replaces", () => {
  const cli = JSON.parse(read("crates/quality-cli/package.json")).scripts.test;
  assert.match(cli, /^cargo test .* --target-dir \.\.\/\.\.\/target\/tests$/);
  for (const command of [...Object.values(scripts), ...commands]) {
    assert.doesNotMatch(command, /cargo test/, command);
  }
});

test("every declared impact input still exists", () => {
  const inputs = [impact.global_inputs, ...Object.values(impact.nodes).map((node) => node.inputs)].flat();
  for (const path of inputs) assert.ok(existsSync(resolve(repository, path)), path);
});

test("CI runs the plan that decides whether the browser is installed", () => {
  const workflow = read(".github/workflows/ci.yml");
  const order = ["- name: Plan affected checks", "- name: Install Chromium", "- name: Check affected projects"].map(
    (name) => workflow.indexOf(name),
  );
  assert.ok(order[0] > 0 && order[0] < order[1] && order[1] < order[2]);
  const scope =
    /scope=\(--base "\$QUALITY_CI_BASE"\)\n +if \[\[ "\$QUALITY_CI_FULL" == true \]\]; then scope=\(--full\); fi\n/g;
  assert.equal(workflow.match(scope)?.length, 2);
  assert.match(workflow, /if: steps\.plan\.outputs\.browser == 'true'/);
});
