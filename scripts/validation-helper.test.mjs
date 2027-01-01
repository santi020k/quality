import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import {
  beginPush,
  lastValidation,
  startValidation,
  turboRuntime,
} from "../crates/quality-cli/templates/validation-helper.mjs";

// Tests may run inside a Git hook, so never let its variables redirect the fixture repository.
const baseEnv = Object.fromEntries(
  Object.entries(process.env).filter(
    ([key]) =>
      !key.startsWith("GIT_") &&
      ![
        "CI",
        "GITHUB_ACTIONS",
        "QUALITY_BACKGROUND_VALIDATION",
        "QUALITY_BACKGROUND_CHILD",
        "TURBO_CACHE_DIR",
      ].includes(key),
  ),
);
const optedIn = { ...baseEnv, QUALITY_BACKGROUND_VALIDATION: "1" };

function repository(t) {
  const directory = mkdtempSync(join(tmpdir(), "quality-validation-test-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const cwd = join(directory, "repo");
  const git = (...params) => execFileSync("git", params, { cwd, env: baseEnv, encoding: "utf8" }).trim();
  execFileSync("git", ["init", "-q", "-b", "topic", cwd], { env: baseEnv });
  git("config", "user.name", "Test");
  git("config", "user.email", "test@example.com");
  git("config", "commit.gpgsign", "false");
  writeFileSync(join(cwd, "shared"), "committed");
  git("add", "shared");
  git("commit", "-qm", "initial");
  const state = join(cwd, ".git", "quality", "background");
  return { directory, cwd, git, lock: join(state, "lock"), log: join(state, "validation.log") };
}

// A Node script as the validation command, so the test does not depend on pnpm or Turbo.
const node = (source) => ({ command: process.execPath, args: ["-e", source] });
const quiet = () => undefined;

async function poll(check, remaining = 300) {
  const result = check();
  if (result) return result;
  if (!remaining) throw new Error("Timed out waiting for background validation");
  await sleep(50);
  return poll(check, remaining - 1);
}

const settle = (cwd, lock) => poll(() => !existsSync(lock) && lastValidation({ cwd, env: baseEnv }));
const running = (cwd) =>
  poll(() => {
    const file = join(cwd, ".git", "quality", "background", "status.json");
    return existsSync(file) && JSON.parse(readFileSync(file, "utf8")).state === "running";
  });

test("turboRuntime joins the Node, pnpm, platform and architecture exactly", () => {
  const execute = () => "10.20.0\n";
  const darwin = { node: "v24.11.0", platform: "darwin", arch: "arm64" };
  assert.equal(turboRuntime({ ...darwin, env: {}, execute }), "v24.11.0-10.20.0-darwin/arm64");
  const agent = { npm_config_user_agent: "pnpm/10.21.1 npm/? node/v24.11.0 linux x64" };
  const unused = () => {
    throw new Error("pnpm should not run");
  };
  const fromAgent = turboRuntime({ node: "v24.11.0", platform: "linux", arch: "x64", env: agent, execute: unused });
  assert.equal(fromAgent, "v24.11.0-10.21.1-linux/x64");
  assert.equal(turboRuntime({ ...darwin, env: {}, execute: unused }), undefined);
  assert.equal(turboRuntime({ ...darwin, pnpm: "" }), undefined);
  assert.equal(turboRuntime({ ...darwin, node: "v24 11", pnpm: "10.0.0" }), undefined);
  assert.equal(turboRuntime({ ...darwin, pnpm: "10.0.0\nx" }), undefined);
  assert.equal(turboRuntime({ ...darwin, pnpm: "10.0.0", arch: "arm/64" }), undefined);
  assert.equal(turboRuntime({ pnpm: "10.0.0" }), `${process.version}-10.0.0-${process.platform}/${process.arch}`);
});

test("a passing validation runs HEAD in a disposable checkout and leaves the original untouched", async (t) => {
  const { directory, cwd, git, lock, log } = repository(t);
  const head = git("rev-parse", "HEAD");
  const report = join(directory, "report.json");
  const cache = join(directory, "turbo-cache");
  const before = readFileSync(join(cwd, ".git", "index"));
  const messages = [];
  const started = startValidation({
    cwd,
    ...node(`require("node:fs").writeFileSync(process.env.REPORT, JSON.stringify({
      cwd: process.cwd(),
      shared: require("node:fs").readFileSync("shared", "utf8"),
      hook: process.env.QUALITY_HOOK ?? null,
      cache: process.env.TURBO_CACHE,
      dir: process.env.TURBO_CACHE_DIR,
      token: process.env.TURBO_TOKEN ?? null,
    }))`),
    env: { ...optedIn, REPORT: report, QUALITY_HOOK: "pre-push", TURBO_TOKEN: "secret" },
    cacheDir: cache,
    log: (message) => messages.push(message),
  });
  assert.equal(started.started, true);
  assert.equal(started.head, head);
  assert.match(messages[0], /^Background validation started for [0-9a-f]{12}; log: /);
  const status = await settle(cwd, lock);
  assert.equal(status.state, "passed");
  assert.equal(status.exit, 0);
  assert.equal(status.head, head);
  const seen = JSON.parse(readFileSync(report, "utf8"));
  assert.equal(seen.shared, "committed");
  assert.notEqual(seen.cwd, cwd);
  assert.equal(existsSync(seen.cwd), false);
  assert.deepEqual([seen.hook, seen.cache, seen.dir, seen.token], [null, "local:rw", cache, null]);
  // The original checkout, index and branch are unchanged, with no worktree or clone left behind.
  assert.deepEqual(readFileSync(join(cwd, ".git", "index")), before);
  assert.equal(git("status", "--porcelain=v1", "--untracked-files=all"), "");
  assert.equal(git("symbolic-ref", "HEAD"), "refs/heads/topic");
  assert.equal(git("worktree", "list", "--porcelain").split("\n\n").filter(Boolean).length, 1);
  assert.match(readFileSync(log, "utf8"), /\[quality\] background validation passed for [0-9a-f]{12}\n/);
});

test("a failing validation records its exit code and releases the lock", async (t) => {
  const { cwd, lock } = repository(t);
  assert.equal(startValidation({ cwd, ...node("process.exit(3)"), env: optedIn, log: quiet }).started, true);
  const status = await settle(cwd, lock);
  assert.equal(status.state, "failed");
  assert.equal(status.exit, 3);
  // A failed prepare step skips the command.
  const marker = join(cwd, "..", "ran");
  const prepared = startValidation({
    cwd,
    ...node(`require("node:fs").writeFileSync(${JSON.stringify(marker)}, "")`),
    prepare: [process.execPath, "-e", "process.exit(4)"],
    env: optedIn,
    log: quiet,
  });
  assert.equal(prepared.started, true);
  assert.equal((await settle(cwd, lock)).exit, 4);
  assert.equal(existsSync(marker), false);
});

test("one validation runs per repository and a stale lock is replaced", async (t) => {
  const { cwd, lock } = repository(t);
  const slow = node("setTimeout(() => {}, 1500)");
  assert.equal(startValidation({ cwd, ...slow, env: optedIn, log: quiet }).started, true);
  const messages = [];
  const second = startValidation({ cwd, ...slow, env: optedIn, log: (message) => messages.push(message) });
  const contended = "another background validation is running for this repository";
  assert.deepEqual(second, { started: false, reason: contended });
  assert.deepEqual(messages, [
    "Background validation skipped: another background validation is running for this repository",
  ]);
  assert.equal((await settle(cwd, lock)).state, "passed");
  const { pid } = spawnSync(process.execPath, ["-e", ""]);
  writeFileSync(lock, JSON.stringify({ token: "stale", pid, head: "old" }));
  assert.equal(startValidation({ cwd, ...node(""), env: optedIn, log: quiet }).started, true);
  assert.equal((await settle(cwd, lock)).state, "passed");
  // An unreadable lock may be mid-write, so it is never replaced.
  writeFileSync(lock, "");
  assert.equal(startValidation({ cwd, ...node(""), env: optedIn, log: quiet }).started, false);
});

test("a push stops a running validation and prevents new ones until it ends", async (t) => {
  const { cwd, lock } = repository(t);
  const slow = node("setTimeout(() => {}, 30000)");
  assert.equal(startValidation({ cwd, ...slow, env: optedIn, log: quiet }).started, true);
  await running(cwd);
  const done = beginPush({ cwd, env: optedIn });
  const status = await settle(cwd, lock);
  assert.equal(status.state, "cancelled");
  assert.equal(startValidation({ cwd, ...node(""), env: optedIn, log: quiet }).reason, "a push is in progress");
  done();
  assert.equal(startValidation({ cwd, ...node(""), env: optedIn, log: quiet }).started, true);
  assert.equal((await settle(cwd, lock)).state, "passed");
});

test("dirty trees, Git operations and unverifiable checkouts never start a validation", (t) => {
  const { directory, cwd, git, lock } = repository(t);
  const attempt = () => startValidation({ cwd, ...node(""), env: optedIn, log: quiet }).reason;
  writeFileSync(join(cwd, "untracked"), "dirty");
  assert.equal(attempt(), "the working tree has uncommitted or untracked files");
  rmSync(join(cwd, "untracked"));
  writeFileSync(join(cwd, "shared"), "edited");
  assert.equal(attempt(), "the working tree has uncommitted or untracked files");
  git("checkout", "--", "shared");
  git("update-index", "--skip-worktree", "shared");
  assert.equal(attempt(), "index flags can hide edits to tracked files");
  git("update-index", "--no-skip-worktree", "shared");
  writeFileSync(join(cwd, ".git", "MERGE_HEAD"), git("rev-parse", "HEAD"));
  assert.equal(attempt(), "a rebase, merge or other Git operation is in progress");
  rmSync(join(cwd, ".git", "MERGE_HEAD"));
  assert.equal(
    startValidation({ cwd: directory, ...node(""), env: optedIn, log: quiet }).reason,
    "the checkout could not be verified",
  );
  assert.equal(existsSync(lock), false);
});

test("validation is opt-in, local only and never nested", (t) => {
  const { cwd } = repository(t);
  const messages = [];
  const attempt = (env) => startValidation({ cwd, ...node(""), env, log: (message) => messages.push(message) });
  assert.deepEqual(attempt(baseEnv), { started: false, reason: "QUALITY_BACKGROUND_VALIDATION is not 1" });
  assert.equal(attempt({ ...baseEnv, QUALITY_BACKGROUND_VALIDATION: "true" }).started, false);
  assert.deepEqual(messages, []);
  assert.equal(existsSync(join(cwd, ".git", "quality")), false);
  // Without an opt-in or a running validation, a push leaves no state behind either.
  beginPush({ cwd, env: baseEnv })();
  assert.equal(existsSync(join(cwd, ".git", "quality")), false);
  assert.equal(attempt({ ...optedIn, CI: "true" }).reason, "running in CI");
  assert.equal(attempt({ ...optedIn, QUALITY_BACKGROUND_CHILD: "1" }).reason, "already inside a background validation");
  assert.throws(() => startValidation({ cwd, command: "", env: optedIn }), /Invalid background validation command/);
  assert.throws(() => startValidation({ cwd, ...node(""), prepare: [], env: optedIn }), /prepare/);
  assert.throws(() => startValidation({ cwd, ...node(""), timeout: 0, env: optedIn }), /timeout/);
});
