import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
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

test("estimates start the longest checks first and keep declaration order otherwise", async () => {
  const schedule = async (items, jobs, options) => {
    const started = [];
    let active = 0;
    let peak = 0;
    const status = await parallelChecks(
      items,
      async ({ name, code }) => {
        started.push(name);
        active++;
        peak = Math.max(peak, active);
        await Promise.resolve();
        active--;
        return code;
      },
      jobs,
      options,
    );
    return { status, started, peak };
  };
  const checks = [
    { name: "short", cost: 1, code: 3 },
    { name: "unknown", code: 0 },
    { name: "long", cost: 9, code: 5 },
    { name: "medium", cost: 4, code: 0 },
    { name: "tie", cost: 4, code: 0 },
  ];
  const cost = (item) => item.cost;
  assert.deepEqual(await schedule(checks, 2), {
    status: 3,
    started: ["short", "unknown", "long", "medium", "tie"],
    peak: 2,
  });
  assert.deepEqual(await schedule(checks, 2, { estimate: cost }), {
    status: 3,
    started: ["long", "medium", "tie", "short", "unknown"],
    peak: 2,
  });
  assert.deepEqual(await schedule(checks, 1, { estimate: cost }), {
    status: 3,
    started: ["long", "medium", "tie", "short", "unknown"],
    peak: 1,
  });
  const invalid = ({ name }) => {
    if (name === "short") throw new Error("no estimate");
    return { unknown: Number.NaN, long: -1, medium: Number.POSITIVE_INFINITY, tie: "9" }[name];
  };
  assert.deepEqual((await schedule(checks, 2, { estimate: invalid })).started, [
    "short",
    "unknown",
    "long",
    "medium",
    "tie",
  ]);
  await assert.rejects(parallelChecks(checks, () => 0, 2, { estimate: 1 }));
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
  const head = git("rev-parse", "HEAD");
  const record = `refs/heads/topic ${head} refs/heads/topic ${"0".repeat(head.length)}\n`;
  const env = { QUALITY_HOOK: "pre-push" };
  assert.ok(pushKey({ cwd, env, args, runtime: () => 1, record }));
  assert.equal(pushKey({ cwd, env, args, runtime: () => undefined, record }), undefined);
  assert.equal(pushKey({ cwd, env, args, runtime: () => null, record }), undefined);
  writeFileSync(join(cwd, "untracked"), "dirty");
  assert.equal(pushKey({ cwd, env, args, runtime: () => 1, record }), undefined);
  rmSync(join(cwd, "untracked"));
  git("update-index", "--skip-worktree", "shared");
  assert.equal(identity(), undefined);
});

test("a nested working directory keys and checks the whole repository", (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-nested-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const root = join(directory, "repo");
  const cwd = join(root, "app");
  mkdirSync(join(root, "other"), { recursive: true });
  mkdirSync(cwd);
  const git = (...params) => execFileSync("git", params, { cwd: root, encoding: "utf8" }).trim();
  git("init", "-q", "-b", "topic");
  git("config", "user.name", "Test");
  git("config", "user.email", "test@example.com");
  const commit = (path, content = path) => {
    writeFileSync(join(root, path), content);
    git("add", path);
    git("commit", "-qm", "change");
  };
  commit("shared");
  commit("app/source");
  commit("other/file");
  const args = ["check"];
  const identity = () => {
    const head = git("rev-parse", "HEAD");
    const record = `refs/heads/topic ${head} refs/heads/topic ${"0".repeat(head.length)}\n`;
    return pushKey({ cwd, env: { QUALITY_HOOK: "pre-push" }, args, runtime: () => 1, record, independent: ["other"] });
  };
  const run = (status) => cachedCheck({ directory, args, identity, maxAge: 60000 }, () => status);
  assert.equal(run(0), 0);
  commit("other/file", "independent");
  assert.equal(run(7), 0);
  commit("shared", "edited");
  assert.equal(run(7), 7);
  assert.equal(run(0), 0);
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

test("malformed evidence is never reused", (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-evidence-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const args = ["check"];
  const file = join(directory, createHash("sha256").update(JSON.stringify(args)).digest("hex"));
  const identity = () => ({ head: "revision", key: "shared" });
  let calls = 0;
  const run = (maxAge) =>
    cachedCheck({ directory, args, identity, maxAge }, () => {
      calls++;
      return 3;
    });
  const now = Date.now();
  for (const [content, maxAge] of [
    [`shared ${now} extra`, 60000],
    [`shared ${now}\n`, 60000],
    ["shared ", Number.POSITIVE_INFINITY],
    ["shared 0x1", Number.POSITIVE_INFINITY],
    [`shared\t${now}`, 60000],
    [`shared ${now}.5`, 60000],
  ]) {
    writeFileSync(file, content);
    assert.equal(run(maxAge), 3, JSON.stringify(content));
  }
  assert.equal(calls, 6);
  writeFileSync(file, `shared ${now}`);
  assert.equal(run(60000), 0);
  assert.equal(calls, 6);
  assert.equal(
    cachedCheck({ directory, args, identity: () => ({ key: "shared" }), maxAge: 60000 }, () => 9),
    9,
  );
});

test("identity and cache write failures keep the live result and skip reuse", async (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-identity-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  let calls = 0;
  let identityCalls = 0;
  const flaky = () => {
    if (identityCalls++ % 2) throw new Error("identity unavailable");
    return { head: "revision", key: "shared" };
  };
  const run = (identity, status = 0) =>
    cachedCheck({ directory, args: ["check"], identity, maxAge: 60000 }, () => {
      calls++;
      return Promise.resolve(status);
    });
  assert.equal(await run(flaky), 0);
  assert.equal(await run(flaky), 0);
  assert.equal(calls, 2);
  assert.equal(await run(() => ({ head: "revision", key: "has space" })), 0);
  assert.equal(await run(() => ({ head: "revision", key: "has space" })), 0);
  assert.equal(calls, 4);
  const file = join(
    directory,
    createHash("sha256")
      .update(JSON.stringify(["check"]))
      .digest("hex"),
  );
  mkdirSync(file);
  assert.equal(await run(() => ({ head: "revision", key: "shared" }), 7), 7);
  assert.equal(await run(() => ({ head: "revision", key: "shared" })), 0);
  assert.equal(calls, 6);
  rmSync(file, { recursive: true });
  mkdirSync(`${file}.${process.pid}.tmp`);
  assert.equal(await run(() => ({ head: "revision", key: "shared" })), 0);
  assert.equal(await run(() => ({ head: "revision", key: "shared" })), 0);
  assert.equal(calls, 8);
});
