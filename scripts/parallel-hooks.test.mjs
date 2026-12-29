import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { cachedCheck, parallelChecks, pushKey } from "../crates/quality-cli/templates/parallel-hooks.mjs";

test("bounded groups drain after failure and return the first failure in declaration order", async () => {
  let active = 0;
  let peak = 0;
  const done = [];
  const status = await parallelChecks(
    [17, 19, 0],
    async (code) => {
      active++;
      peak = Math.max(peak, active);
      await new Promise((resolve) => setTimeout(resolve, code === 17 ? 20 : 1));
      active--;
      done.push(code);
      return code;
    },
    2,
  );
  assert.equal(status, 17);
  assert.equal(peak, 2);
  assert.equal(done.length, 3);
  assert.equal(await parallelChecks([1], () => null), 1);
  await assert.rejects(parallelChecks([], () => 0));
});

test("verified new branches reuse only matching inputs and successful clean runs", (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-hooks-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const cwd = join(directory, "repo");
  mkdirSync(cwd);
  const git = (...params) => execFileSync("git", params, { cwd, encoding: "utf8" }).trim();
  git("init", "-q", "-b", "topic");
  git("config", "user.name", "Test");
  git("config", "user.email", "test@example.com");
  const commit = (path) => {
    writeFileSync(join(cwd, path), path);
    git("add", path);
    git("commit", "-qm", "change");
  };
  commit("shared");
  const args = ["check"];
  const identity = (suffix = "") => {
    const head = git("rev-parse", "HEAD");
    const record = `refs/heads/topic ${head} refs/heads/topic ${"0".repeat(head.length)}\n${suffix}`;
    return pushKey({ cwd, env: { QUALITY_HOOK: "pre-push" }, args, runtime: () => 1, record, independent: ["other"] });
  };
  const run = (status) => cachedCheck({ directory, args, identity, maxAge: 60000 }, () => status);
  assert.equal(identity("extra"), undefined);
  assert.equal(run(0), 0);
  mkdirSync(join(cwd, "other"));
  commit("other/file");
  assert.equal(run(7), 0);
  commit("another");
  assert.equal(run(7), 7);
  assert.equal(run(8), 8);
  git("update-index", "--skip-worktree", "shared");
  assert.equal(identity(), undefined);
});

test("parallel retries retain a passing sibling and invalidate failures and changed inputs", async (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-siblings-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const calls = [];
  let key = "shared";
  const identity = () => ({ head: "revision", key });
  const group = (failure) =>
    parallelChecks(["a", "b"], (name) =>
      cachedCheck({ directory, args: [name], identity, maxAge: 60000 }, () => {
        calls.push(name);
        return Promise.resolve(name === "b" ? failure : 0);
      }),
    );
  assert.equal(await group(17), 17);
  assert.equal(await group(0), 0);
  assert.deepEqual(calls, ["a", "b", "b"]);
  key = "changed";
  assert.equal(await group(0), 0);
  assert.deepEqual(calls, ["a", "b", "b", "a", "b"]);
});
