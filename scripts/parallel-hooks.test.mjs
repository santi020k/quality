import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import {
  cachedCheck,
  inputs,
  parallelChecks,
  performanceDashboard,
  pushKey,
  recordPerformance,
  verifiedPush,
  verifiedPushBranch,
} from "../crates/quality-cli/templates/parallel-hooks.mjs";

const sha = (value) => createHash("sha256").update(JSON.stringify(value)).digest("hex");
// Lineage records are content-addressed by command and key.
const lineageFile = (directory, args, key) => join(directory, sha([args, key]));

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

// Runs each check for `ticks` milliseconds and records start, peak and resource overlap.
const observe = () => {
  const started = [];
  const finished = [];
  const using = new Map();
  let active = 0;
  let peak = 0;
  let conflicts = 0;
  const run = async ({ name, code = 0, ticks = 1, resources = [] }) => {
    started.push(name);
    active++;
    peak = Math.max(peak, active);
    for (const resource of resources) {
      if (using.get(resource)) conflicts++;
      using.set(resource, (using.get(resource) ?? 0) + 1);
    }
    await new Promise((resolve) => setTimeout(resolve, ticks));
    for (const resource of resources) using.set(resource, using.get(resource) - 1);
    active--;
    finished.push(name);
    return code;
  };
  return { run, started, finished, stats: () => ({ peak, conflicts }) };
};
const deviceOptions = {
  name: (check) => check.name,
  resources: (check) => check.resources,
  needs: (check) => check.needs,
};

test("exclusive resources never overlap while unrelated checks still run alongside", async () => {
  const { run, started, stats } = observe();
  const checks = [
    { name: "ios-a", resources: ["ios-simulator"], ticks: 3 },
    { name: "ios-b", resources: ["ios-simulator"], ticks: 3 },
    { name: "lint", ticks: 1 },
    { name: "android", resources: ["android-emulator"], ticks: 2 },
    { name: "both", resources: ["ios-simulator", "android-emulator"], ticks: 1 },
  ];
  assert.equal(await parallelChecks(checks, run, 3, deviceOptions), 0);
  assert.deepEqual(stats(), { peak: 3, conflicts: 0 });
  assert.deepEqual(started.slice(0, 3), ["ios-a", "lint", "android"]);
  assert.deepEqual(new Set(started), new Set(checks.map(({ name }) => name)));
  const serial = observe();
  assert.equal(await parallelChecks(checks, serial.run, 1, deviceOptions), 0);
  assert.deepEqual(
    serial.started,
    checks.map(({ name }) => name),
  );
});

test("prerequisites order dependents and skip only those whose prerequisite failed", async () => {
  const { run, started, finished } = observe();
  const writes = [];
  const original = process.stderr.write;
  process.stderr.write = (chunk) => writes.push(String(chunk));
  let status;
  try {
    status = await parallelChecks(
      [
        { name: "test", needs: ["build"] },
        { name: "e2e", needs: ["test"] },
        { name: "build", code: 4, ticks: 2 },
        { name: "lint", code: 6 },
        { name: "docs", needs: ["lint"] },
        { name: "types", code: 0 },
        { name: "bundle", needs: ["types"] },
      ],
      run,
      2,
      deviceOptions,
    );
  } finally {
    process.stderr.write = original;
  }
  // Exit codes keep declaration order: build (4) precedes lint (6) even though lint ends first.
  assert.equal(status, 4);
  assert.deepEqual(new Set(started), new Set(["build", "lint", "types", "bundle"]));
  assert.ok(finished.indexOf("types") < started.indexOf("bundle"));
  assert.deepEqual(writes.sort(), [
    "Failed parallel checks: build (exit 4), lint (exit 6)\n",
    "Skipping docs: prerequisite lint did not pass\n",
    "Skipping e2e: prerequisite test did not pass\n",
    "Skipping test: prerequisite build did not pass\n",
  ]);
  const chain = observe();
  assert.equal(
    await parallelChecks(
      [
        { name: "c", needs: ["b"] },
        { name: "b", needs: ["a"] },
        { name: "a", ticks: 2 },
      ],
      chain.run,
      3,
      deviceOptions,
    ),
    0,
  );
  assert.deepEqual(chain.started, ["a", "b", "c"]);
  assert.deepEqual(chain.finished, ["a", "b", "c"]);
});

test("named groups end with one sanitized summary of failed checks only", async () => {
  const capture = async (options, members) => {
    const writes = [];
    const original = process.stderr.write;
    process.stderr.write = (chunk) => writes.push(String(chunk));
    try {
      return { status: await parallelChecks(members, observe().run, 2, options), writes };
    } finally {
      process.stderr.write = original;
    }
  };
  const checks = [
    { name: "slow", ticks: 5 },
    { name: "cargo\u001b[31m\u202e\n", code: 101 },
    { name: "after", needs: ["cargo\u001b[31m\u202e\n"] },
    { name: "lint", code: 3, ticks: 2 },
  ];
  assert.deepEqual(await capture(deviceOptions, checks), {
    status: 101,
    writes: [
      "Skipping after: prerequisite cargo?[31m?? did not pass\n",
      "Failed parallel checks: cargo?[31m?? (exit 101), lint (exit 3)\n",
    ],
  });
  assert.deepEqual(await capture({}, checks.slice(0, 2)), { status: 101, writes: [] });
  assert.deepEqual(await capture(deviceOptions, [{ name: "ok" }]), { status: 0, writes: [] });
});

test("estimates still order ready checks when resources and prerequisites apply", async () => {
  const { run, started } = observe();
  const checks = [
    { name: "short", cost: 1, resources: ["device"] },
    { name: "long", cost: 9, resources: ["device"] },
    { name: "after", cost: 20, needs: ["short"] },
    { name: "free", cost: 2 },
  ];
  assert.equal(await parallelChecks(checks, run, 2, { ...deviceOptions, estimate: (check) => check.cost }), 0);
  assert.deepEqual(started, ["long", "free", "short", "after"]);
});

test("invalid scheduling input rejects before any check starts", async () => {
  let calls = 0;
  const run = () => {
    calls++;
    return 0;
  };
  const named = (checks, extra = {}) => parallelChecks(checks, run, 2, { name: (check) => check.name, ...extra });
  const cases = [
    () => parallelChecks([{}], run, 2, { resource: () => ["device"] }),
    () => parallelChecks([{}], run, 2, null),
    () => parallelChecks([{}], "run", 2),
    () => parallelChecks([{}], run, 2, { resources: ["device"] }),
    () => parallelChecks([{}], run, 2, { needs: () => [] }),
    () => parallelChecks([{}], run, 2, { resources: () => "device" }),
    () => parallelChecks([{}], run, 2, { resources: () => [""] }),
    () => parallelChecks([{}], run, 2, { resources: () => ["device", "device"] }),
    () =>
      parallelChecks([{}], run, 2, {
        resources: () => {
          throw new Error("unknown device");
        },
      }),
    () => named([{ name: "a" }, { name: "a" }]),
    () => named([{ name: "" }]),
    () => named([{ name: 1 }]),
    () => named([{ name: "a", needs: ["missing"] }], { needs: (check) => check.needs }),
    () => named([{ name: "a", needs: ["a"] }], { needs: (check) => check.needs }),
    () => named([{ name: "a", needs: ["b", "b"] }, { name: "b" }], { needs: (check) => check.needs }),
    () =>
      named([{ name: "a", needs: ["c"] }, { name: "b", needs: ["a"] }, { name: "c", needs: ["b"] }, { name: "d" }], {
        needs: (check) => check.needs,
      }),
  ];
  await Promise.all(cases.map((attempt, index) => assert.rejects(attempt(), Error, `case ${index}`)));
  await assert.rejects(
    named(
      [
        { name: "a", needs: ["b"] },
        { name: "b", needs: ["a"] },
      ],
      { needs: (check) => check.needs },
    ),
    /cycle: "a", "b"/,
  );
  assert.equal(calls, 0);
  assert.equal(await parallelChecks([{ name: "a" }], run, 2, deviceOptions), 0);
  assert.equal(calls, 1);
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

test("exact independent files are opt-in, strictly validated and keep shared inputs", (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-files-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const cwd = join(directory, "repo");
  mkdirSync(join(cwd, "tests"), { recursive: true });
  mkdirSync(join(cwd, "docs"));
  const git = (...params) => execFileSync("git", params, { cwd, encoding: "utf8" }).trim();
  git("init", "-q", "-b", "topic");
  git("config", "user.name", "Test");
  git("config", "user.email", "test@example.com");
  const commit = (path, content = path) => {
    writeFileSync(join(cwd, path), content);
    git("add", path);
    git("commit", "-qm", "change");
  };
  for (const path of ["shared", "source", "tests/unit.test.mjs", "docs/guide.md", "docs/other.md"]) commit(path);
  const env = { QUALITY_HOOK: "pre-push" };
  const args = ["check"];
  const key = (independentFiles) => {
    const head = git("rev-parse", "HEAD");
    const record = `refs/heads/topic ${head} refs/heads/topic ${"0".repeat(head.length)}\n`;
    return pushKey({ cwd, env, args, runtime: () => 1, record, independentFiles });
  };
  const scope = ["create", "refs/heads/topic", "refs/heads/topic"];
  // Without opting in, the key is unchanged and still pins the exact revision.
  assert.equal(key(undefined).key, sha([scope, args, 1, [], git("rev-parse", "HEAD")]));
  assert.equal(key([]).key, key(undefined).key);
  const files = ["tests/unit.test.mjs", "docs/guide.md"];
  const run = (status) => cachedCheck({ directory, args, identity: () => key(files), maxAge: 60000 }, () => status);
  assert.equal(run(0), 0);
  commit("tests/unit.test.mjs", "edited");
  commit("docs/guide.md", "edited");
  assert.equal(run(7), 0);
  commit("docs/other.md", "edited");
  assert.equal(run(7), 7);
  commit("source", "edited");
  assert.equal(run(8), 8);
  // A missing file or a directory keeps the exact revision instead of omitting anything.
  for (const listed of [["missing"], ["docs"]])
    assert.equal(key(listed).key, sha([scope, args, 1, [], git("rev-parse", "HEAD"), listed]));
  for (const invalid of [
    "docs/*.md",
    "docs/guide.md/",
    "/shared",
    "./shared",
    "docs/../shared",
    "docs//guide.md",
    "docs\\guide.md",
    ":(glob)shared",
    "docs/guide.[mt]d",
    " shared",
    "",
    1,
  ])
    assert.throws(() => key([invalid]), /Invalid independent files/, JSON.stringify(invalid));
  assert.throws(() => key("shared"), /Invalid independent files/);
  assert.throws(() => key(["shared", "shared"]), /Invalid independent files/);
  const nested = { cwd, env: {}, args, runtime: () => 1, independent: ["docs"], independentFiles: ["docs/guide.md"] };
  assert.throws(() => pushKey(nested), /Invalid independent files/);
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

test("retry evidence includes every prerequisite at the same revision before and after the check", (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-retry-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  let dependency = { head: "a", key: "initial" };
  const config = {
    directory,
    args: ["verify"],
    maxAge: 60000,
    identity: () => ({ head: "a", key: "source" }),
    dependencies: [() => ({ head: "a", key: "tools" }), () => dependency],
  };
  let runs = 0;
  const live = () => {
    runs++;
    return 0;
  };
  cachedCheck(config, live);
  cachedCheck(config, live);
  assert.equal(runs, 1);
  dependency = { head: "a", key: "new" };
  cachedCheck(config, live);
  assert.equal(runs, 2);
  dependency = { head: "b", key: "new" };
  cachedCheck(config, live);
  dependency = undefined;
  cachedCheck(config, live);
  assert.equal(runs, 4);
  dependency = { head: "a", key: "changed" };
  cachedCheck(config, () => {
    dependency = { head: "a", key: "later" };
    return 0;
  });
  dependency = { head: "a", key: "changed" };
  cachedCheck(config, live);
  assert.equal(runs, 5);
});

// Runs `action` while collecting what it writes to stdout.
const stdoutOf = (action) => {
  const writes = [];
  const original = process.stdout.write;
  process.stdout.write = (chunk) => writes.push(String(chunk));
  try {
    return { value: action(), writes };
  } finally {
    process.stdout.write = original;
  }
};

const lineageRepository = (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-lineage-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const cwd = join(directory, "repo");
  mkdirSync(join(cwd, "docs"), { recursive: true });
  const git = (...params) => execFileSync("git", params, { cwd, encoding: "utf8" }).trim();
  git("init", "-q", "-b", "topic");
  git("config", "user.name", "Test");
  git("config", "user.email", "test@example.com");
  let revision = 0;
  const commit = (path) => {
    revision++;
    writeFileSync(join(cwd, path), `${path} ${revision}`);
    git("add", path);
    git("commit", "-qm", "change");
    return git("rev-parse", "HEAD");
  };
  commit("shared");
  commit("docs/guide.md");
  // A verified push as Quality presents it: Git's record plus the range Quality exported.
  const push = (base, extra = {}) => {
    const head = git("rev-parse", "HEAD");
    const remote = base ?? "0".repeat(head.length);
    return {
      record: `refs/heads/topic ${head} refs/heads/topic ${remote}\n`,
      env: base
        ? { QUALITY_HOOK: "pre-push", QUALITY_PUSH_BASE: base, QUALITY_PUSH_HEAD: head, ...extra }
        : { QUALITY_HOOK: "pre-push", ...extra },
    };
  };
  return { directory, cwd, git, commit, push };
};

test("lineage reuses an independent pass across successive verified pushes to one branch", (t) => {
  const { directory, cwd, git, commit, push } = lineageRepository(t);
  const args = ["lint"];
  let current = push();
  const identity = (explain) =>
    pushKey({ cwd, ...current, args, runtime: () => "node 24", independent: ["docs"], lineage: true, explain });
  let runs = 0;
  const run = (status) =>
    stdoutOf(() =>
      cachedCheck({ directory, args, identity, maxAge: 60000, explain: true }, () => {
        runs++;
        return status;
      }),
    );
  const first = git("rev-parse", "HEAD");
  assert.deepEqual(run(0), { value: 0, writes: ["Running lint: no previous pass is recorded\n"] });
  // The branch now points at `first`. Only an independent file changed in the next push.
  const second = commit("docs/guide.md");
  current = push(first);
  assert.deepEqual(run(7), {
    value: 0,
    writes: [`Reusing passed lint: inputs unchanged since verified ${first.slice(0, 12)} on this branch\n`],
  });
  // A retry of the same push now matches the moved evidence at this exact commit.
  assert.deepEqual(run(7).writes, [`Reusing passed lint: same inputs at ${second.slice(0, 12)}\n`]);
  commit("docs/guide.md");
  current = push(second);
  assert.equal(run(7).value, 0);
  assert.equal(runs, 1);
  // A later step failed, so the remote still has the same base. Preserve this source pass.
  commit("docs/guide.md");
  current = push(second);
  assert.equal(run(7).value, 0);
  assert.equal(runs, 1);
  // A different base that is neither the last verified commit nor its base runs live.
  commit("docs/guide.md");
  current = push(first);
  const stale = run(7);
  assert.equal(stale.value, 7);
  assert.match(stale.writes[0], /^Running lint: the last pass was at [0-9a-f]{12}, not this push's base /);
  // The failure removed the evidence, so the retry runs live too, and then records a pass.
  assert.deepEqual(run(0).writes, ["Running lint: no previous pass is recorded\n"]);
  const verified = git("rev-parse", "HEAD");
  commit("shared");
  current = push(verified);
  // Records are content-addressed, so new inputs have no record of their own yet.
  assert.deepEqual(run(0).writes, ["Running lint: no previous pass is recorded\n"]);
  assert.equal(runs, 4);
});

test("without lineage, a pass never carries over to the next push on the branch", (t) => {
  const { directory, cwd, git, commit, push } = lineageRepository(t);
  const args = ["lint"];
  let current = push();
  const identity = () => pushKey({ cwd, ...current, args, runtime: () => 1, independent: ["docs"] });
  let runs = 0;
  const run = () =>
    stdoutOf(() =>
      cachedCheck({ directory, args, identity, maxAge: 60000 }, () => {
        runs++;
        return 0;
      }),
    );
  run();
  const first = git("rev-parse", "HEAD");
  commit("docs/guide.md");
  current = push(first);
  assert.deepEqual(run().writes, []);
  // Same push retried: the existing exact reuse and its unchanged line.
  assert.deepEqual(run().writes, ["Reusing passed lint\n"]);
  assert.equal(runs, 2);
});

test("lineage refuses unverified, mismatched and multi-ref pushes and explains why", (t) => {
  const { cwd, git, commit, push } = lineageRepository(t);
  const first = git("rev-parse", "HEAD");
  commit("docs/guide.md");
  const key = (pushed, record = pushed.record) => {
    const reasons = [];
    const value = pushKey({
      cwd,
      env: pushed.env,
      record,
      args: ["lint"],
      runtime: () => 1,
      lineage: true,
      explain: (reason) => reasons.push(reason),
    });
    return { value, reasons };
  };
  const verified = push(first);
  assert.equal(key(verified).value.base, first);
  assert.equal(key(verified).value.lineage, true);
  const refused = "the push is not one verified branch creation or fast-forward update of HEAD";
  const cases = [
    // Quality did not export this range, or exported another one.
    { env: { QUALITY_HOOK: "pre-push" }, record: verified.record },
    { env: { ...verified.env, QUALITY_PUSH_BASE: "0".repeat(40) }, record: verified.record },
    { env: { ...verified.env, QUALITY_PUSH_HEAD: first }, record: verified.record },
    // A creation must not carry a range, and more than one ref never qualifies.
    { env: { ...push().env, QUALITY_PUSH_BASE: first, QUALITY_PUSH_HEAD: first }, record: push().record },
    { env: verified.env, record: `${verified.record}${verified.record}` },
    { env: verified.env, record: verified.record.trimEnd() },
    { env: verified.env, record: verified.record.replace("refs/heads/topic ", "refs/tags/topic ") },
  ];
  for (const pushed of cases) assert.deepEqual(key(pushed), { value: undefined, reasons: [refused] });
  // A base that is not an ancestor of HEAD never vouches for anything.
  git("checkout", "-q", "--orphan", "other");
  const unrelated = commit("shared");
  git("checkout", "-q", "topic");
  const forged = push(unrelated);
  assert.deepEqual(key(forged), { value: undefined, reasons: [refused] });
  writeFileSync(join(cwd, "untracked"), "dirty");
  assert.deepEqual(key(verified).reasons, ["the working tree has uncommitted or untracked files"]);
  rmSync(join(cwd, "untracked"));
  assert.deepEqual(key({ env: {} }, verified.record).reasons, ["not running in the pre-push hook"]);
  const options = { cwd, env: verified.env, record: verified.record, args: ["lint"], runtime: () => 1 };
  assert.throws(() => pushKey({ ...options, lineage: "yes" }), /Invalid push key lineage/);
  assert.throws(() => pushKey({ ...options, explain: "yes" }), /Invalid push key explain/);
  assert.throws(() => cachedCheck({ directory: cwd, args: ["lint"], identity: () => undefined, explain: 1 }, () => 0));
  // A throwing reason sink never changes the result.
  assert.equal(
    pushKey({
      ...options,
      env: {},
      lineage: true,
      explain: () => {
        throw new Error("sink");
      },
    }),
    undefined,
  );
});

test("verifiedPushBranch names only the branch of one verified fast-forward update", (t) => {
  const { directory, cwd, git, commit, push } = lineageRepository(t);
  const first = git("rev-parse", "HEAD");
  commit("docs/guide.md");
  const verified = push(first);
  assert.equal(verifiedPushBranch(cwd, verified.env, verified.record), "refs/heads/topic");
  assert.deepEqual(verifiedPush(cwd, verified.env, verified.record), {
    head: git("rev-parse", "HEAD"),
    target: "refs/heads/topic",
  });
  const destination = (ref) => verified.record.replace(" refs/heads/topic ", ` ${ref} `);
  assert.equal(verifiedPushBranch(cwd, verified.env, destination("refs/heads/release/v1")), "refs/heads/release/v1");
  // A pushed branch name says nothing about the working tree, which stays pushKey's job.
  writeFileSync(join(cwd, "untracked"), "dirty");
  assert.equal(verifiedPushBranch(cwd, verified.env, verified.record), "refs/heads/topic");
  rmSync(join(cwd, "untracked"));
  const created = push();
  assert.equal(verifiedPushBranch(cwd, created.env, created.record), undefined);
  assert.deepEqual(verifiedPush(cwd, created.env, created.record), {
    head: git("rev-parse", "HEAD"),
    target: "refs/heads/topic",
  });
  git("checkout", "-q", "--orphan", "other");
  const unrelated = commit("shared");
  git("checkout", "-q", "topic");
  const forged = push(unrelated);
  const cases = [
    // Wrong or missing hook.
    { env: { ...verified.env, QUALITY_HOOK: "pre-commit" }, record: verified.record },
    { env: { ...verified.env, QUALITY_HOOK: undefined }, record: verified.record },
    // Missing, empty or mismatched exported range.
    { env: { QUALITY_HOOK: "pre-push" }, record: verified.record },
    { env: { ...verified.env, QUALITY_PUSH_BASE: "" }, record: verified.record },
    { env: { ...verified.env, QUALITY_PUSH_BASE: "0".repeat(40) }, record: verified.record },
    { env: { ...verified.env, QUALITY_PUSH_HEAD: first }, record: verified.record },
    // A branch creation has no verified base, even with a stray range.
    { env: { ...created.env, QUALITY_PUSH_BASE: first, QUALITY_PUSH_HEAD: first }, record: created.record },
    // Multiple refs, a malformed record or a non-branch destination.
    { env: verified.env, record: `${verified.record}${verified.record}` },
    { env: verified.env, record: verified.record.trimEnd() },
    { env: verified.env, record: undefined },
    { env: verified.env, record: destination("refs/tags/topic") },
    { env: verified.env, record: destination("refs/heads/broken..name") },
    // A base that is not an ancestor of HEAD.
    { env: forged.env, record: forged.record },
  ];
  for (const { env, record } of cases) {
    assert.equal(verifiedPushBranch(cwd, env, record), undefined);
    assert.equal(verifiedPush(cwd, env, record), undefined);
  }
  // An unreadable checkout fails closed instead of throwing.
  assert.equal(verifiedPushBranch(join(directory, "missing"), verified.env, verified.record), undefined);
  assert.equal(verifiedPush(join(directory, "missing"), verified.env, verified.record), undefined);
});

test("lineage evidence and plain evidence never satisfy each other", (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-lineage-evidence-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const args = ["check"];
  const file = join(directory, createHash("sha256").update(JSON.stringify(args)).digest("hex"));
  const head = "a".repeat(40);
  const base = "b".repeat(40);
  let calls = 0;
  const run = (identity) =>
    stdoutOf(() =>
      cachedCheck({ directory, args, identity, maxAge: 60000 }, () => {
        calls++;
        return 3;
      }),
    ).value;
  const now = Date.now();
  writeFileSync(file, `shared ${now}`);
  assert.equal(
    run(() => ({ head, base, key: "shared", lineage: true })),
    3,
  );
  writeFileSync(file, `shared ${now} ${base} -`);
  assert.equal(
    run(() => ({ head: "revision", key: "shared" })),
    3,
  );
  // Malformed lineage identities are not evidence at all.
  for (const identity of [
    { head: "revision", key: "shared", lineage: true },
    { head, base: "b".repeat(64), key: "shared", lineage: true },
    { head, base: "short", key: "shared", lineage: true },
    { head, key: "shared", lineage: "true" },
  ]) {
    writeFileSync(file, `shared ${now} ${base} -`);
    assert.equal(
      run(() => identity),
      3,
      JSON.stringify(identity),
    );
  }
  assert.equal(calls, 6);
  // The original pass time survives a lineage move, so expiry still counts from the live run.
  const old = now - 50000;
  const record = lineageFile(directory, args, "shared");
  writeFileSync(record, `shared ${old} ${base} -`);
  assert.equal(
    run(() => ({ head, base, key: "shared", lineage: true })),
    0,
  );
  assert.equal(readFileSync(record, "utf8"), `shared ${old} ${head} ${base}`);
  assert.equal(calls, 6);
});

test("passTime dates fresh evidence from older inputs and never extends expiry", async (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-pass-time-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const args = ["screenshots"];
  const file = join(directory, createHash("sha256").update(JSON.stringify(args)).digest("hex"));
  const identity = () => ({ head: "revision", key: "shared" });
  let runs = 0;
  let calls = 0;
  const run = (passTime, status = 0, wrap = (value) => value, maxAge = 60000) =>
    cachedCheck({ directory, args, identity, maxAge, passTime }, () => {
      runs++;
      return wrap(status);
    });
  const at = (time) => () => {
    calls++;
    return time;
  };
  t.mock.method(Date, "now", () => 1700000000000);
  const old = Date.now() - 50000;
  assert.equal(run(at(old)), 0);
  assert.equal(readFileSync(file, "utf8"), `shared ${old}`);
  // Hits never call passTime and keep the original time.
  assert.equal(run(at(Date.now())), 0);
  assert.equal(calls, 1);
  assert.equal(readFileSync(file, "utf8"), `shared ${old}`);
  // Old evidence is still bounded by maxAge from its original time.
  assert.equal(run(at(old), 0, undefined, 40000), 0);
  assert.equal(runs, 2);
  assert.throws(() => readFileSync(file));
  assert.equal(await run(at(old), 0, Promise.resolve.bind(Promise)), 0);
  assert.equal(runs, 3);
  assert.equal(readFileSync(file, "utf8"), `shared ${old}`);
  // Failed checks, throwing callbacks and invalid, future or expired times save nothing.
  const invalid = [
    () => {
      throw new Error("clock");
    },
    () => Date.now() + 60000,
    () => Date.now() - 120000,
    () => old + 0.5,
    () => -1,
    () => String(old),
    () => Number.NaN,
  ];
  rmSync(file, { force: true });
  for (const passTime of invalid) {
    assert.equal(run(passTime), 0);
    assert.throws(() => readFileSync(file));
  }
  // Each asynchronous check must run live. None may leave reusable evidence behind.
  const asyncRuns = runs;
  const results = await Promise.all(invalid.map((passTime) => run(passTime, 0, Promise.resolve.bind(Promise))));
  assert.deepEqual(
    results,
    invalid.map(() => 0),
  );
  assert.equal(runs, asyncRuns + invalid.length);
  assert.throws(() => readFileSync(file));
  calls = 0;
  assert.equal(run(at(old), 5), 5);
  assert.equal(await run(at(old), 5, Promise.resolve.bind(Promise)), 5);
  assert.equal(calls, 0);
  assert.throws(() => readFileSync(file));
  assert.throws(() => cachedCheck({ directory, args, identity, maxAge: 60000, passTime: old }, () => 0), /passTime/);
  // Changed identities during the run skip passTime as well.
  let key = "shared";
  cachedCheck(
    { directory, args, identity: () => ({ head: "revision", key }), maxAge: 60000, passTime: at(old) },
    () => {
      key = "later";
      return 0;
    },
  );
  assert.equal(calls, 0);
});

test("lineage handoff keeps the passTime of the original live run", (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-pass-time-lineage-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const args = ["screenshots"];
  const file = lineageFile(directory, args, "shared");
  const [first, second, third] = ["a", "b", "c"].map((digit) => digit.repeat(40));
  let current = { head: first, key: "shared", lineage: true };
  let calls = 0;
  const run = () =>
    stdoutOf(() =>
      cachedCheck(
        {
          directory,
          args,
          identity: () => current,
          maxAge: 60000,
          passTime: () => {
            calls++;
            return old;
          },
        },
        () => 3,
      ),
    ).value;
  t.mock.method(Date, "now", () => 1700000000000);
  const old = Date.now() - 30000;
  writeFileSync(file, "stale");
  assert.equal(
    cachedCheck({ directory, args, identity: () => current, maxAge: 60000, passTime: () => old }, () => 0),
    0,
  );
  assert.equal(readFileSync(file, "utf8"), `shared ${old} ${first} -`);
  current = { head: second, base: first, key: "shared", lineage: true };
  assert.equal(run(), 0);
  current = { head: third, base: second, key: "shared", lineage: true };
  assert.equal(run(), 0);
  assert.equal(readFileSync(file, "utf8"), `shared ${old} ${third} ${second}`);
  assert.equal(calls, 0);
});

test("onReuse verifies each hit before its original pass time carries forward", async (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-on-reuse-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const args = ["screenshots"];
  const file = join(directory, createHash("sha256").update(JSON.stringify(args)).digest("hex"));
  const record = lineageFile(directory, args, "shared");
  t.mock.method(Date, "now", () => 1700000000000);
  const old = Date.now() - 30000;
  const plain = { head: "revision", key: "shared" };
  let current = plain;
  let calls = [];
  const check = (onReuse) =>
    stdoutOf(() =>
      cachedCheck(
        {
          directory,
          args,
          identity: () => current,
          maxAge: 60000,
          onReuse,
          passTime: () => {
            calls.push("passTime");
            return old;
          },
        },
        () => {
          calls.push("run");
          return 0;
        },
      ),
    ).value;
  // A verified hit calls only this, with no arguments, after the record has been removed.
  const verify =
    (produce = () => 0) =>
    (...params) => {
      calls.push(`onReuse(${params.length})`);
      assert.throws(() => readFileSync(current.lineage ? record : file));
      return produce();
    };
  assert.equal(check(verify()), 0);
  assert.deepEqual(calls, ["run", "passTime"]);
  calls = [];
  assert.equal(check(verify()), 0);
  assert.equal(await check(verify(() => Promise.resolve(0))), 0);
  assert.deepEqual(calls, ["onReuse(0)", "onReuse(0)"]);
  assert.equal(readFileSync(file, "utf8"), `shared ${old}`);
  // Failures, throws, rejections and changed identities leave no evidence, so the next check runs live.
  const mismatch = new Error("mismatch");
  const checkFailure = async (produce, expected) => {
    calls = [];
    let result;
    try {
      result = await check(verify(produce));
    } catch (error) {
      result = error;
    }
    assert.equal(result, expected);
    assert.throws(() => readFileSync(file));
    current = plain;
    assert.equal(check(verify()), 0);
    assert.deepEqual(calls, ["onReuse(0)", "run", "passTime"]);
  };
  await checkFailure(() => 4, 4);
  await checkFailure(() => {
    throw mismatch;
  }, mismatch);
  await checkFailure(() => Promise.resolve(4), 4);
  await checkFailure(() => Promise.reject(mismatch), mismatch);
  await checkFailure(() => {
    current = { ...plain, key: "later" };
    return 0;
  }, 0);
  // Lineage evidence moves to the new commit only after a successful verification.
  const [first, second] = ["a", "b"].map((digit) => digit.repeat(40));
  current = { head: second, base: first, key: "shared", lineage: true };
  calls = [];
  writeFileSync(record, `shared ${old} ${first} -`);
  assert.equal(check(verify(() => 4)), 4);
  assert.throws(() => readFileSync(record));
  writeFileSync(record, `shared ${old} ${first} -`);
  assert.equal(await check(verify(() => Promise.resolve(0))), 0);
  assert.equal(readFileSync(record, "utf8"), `shared ${old} ${second} ${first}`);
  assert.deepEqual(calls, ["onReuse(0)", "onReuse(0)"]);
  assert.throws(
    () => cachedCheck({ directory, args, identity: () => current, maxAge: 60000, onReuse: 0 }, () => 0),
    /onReuse/,
  );
});

test("only an explicit null maxAge keeps verified evidence without expiry", (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-no-expiry-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const args = ["check"];
  const file = join(directory, createHash("sha256").update(JSON.stringify(args)).digest("hex"));
  let now = 1700000000000;
  t.mock.method(Date, "now", () => now);
  let key = "shared";
  let identity = () => ({ head: "revision", key });
  let runs = 0;
  const run = (maxAge, status = 7, extra = {}) =>
    stdoutOf(() =>
      cachedCheck({ directory, args, identity, maxAge, explain: true, ...extra }, () => {
        runs++;
        return status;
      }),
    );
  const reused = ["Reusing passed check: same inputs at this revision\n"];
  const expired = ["Running check: the previous pass expired\n"];
  const invalid = ["Running check: the previous pass has an invalid timestamp\n"];
  // Old evidence: a pass from a year ago is reused only with an explicit null window.
  assert.equal(run(null, 0).value, 0);
  const passed = now;
  assert.equal(readFileSync(file, "utf8"), `shared ${passed}`);
  now += 365 * 24 * 3600000;
  assert.deepEqual(run(null), { value: 0, writes: reused });
  assert.equal(readFileSync(file, "utf8"), `shared ${passed}`);
  assert.equal(runs, 1);
  // Changed inputs still run live, whatever the window.
  key = "changed";
  assert.deepEqual(run(null).writes, ["Running check: inputs, command or runtime changed since the last pass\n"]);
  assert.equal(runs, 2);
  assert.throws(() => readFileSync(file));
  key = "shared";
  // Numeric windows keep their exact boundary, including an infinite one.
  writeFileSync(file, `shared ${now - 59999}`);
  assert.deepEqual(run(60000), { value: 0, writes: reused });
  writeFileSync(file, `shared ${now - 60000}`);
  assert.deepEqual(run(60000), { value: 7, writes: expired });
  writeFileSync(file, `shared ${passed}`);
  assert.deepEqual(run(Number.POSITIVE_INFINITY), { value: 0, writes: reused });
  // An omitted or zero window never reuses, as before.
  for (const maxAge of [undefined, 0]) {
    writeFileSync(file, `shared ${now}`);
    assert.deepEqual(run(maxAge), { value: 7, writes: expired }, String(maxAge));
  }
  assert.equal(runs, 5);
  // Zero, future and out-of-range times are never evidence, even without expiry.
  for (const time of ["0", "0000000000000000", String(now + 1), "9999999999999999"])
    for (const maxAge of [null, Number.POSITIVE_INFINITY]) {
      writeFileSync(file, `shared ${time}`);
      assert.deepEqual(run(maxAge), { value: 7, writes: invalid }, `${time} ${maxAge}`);
    }
  assert.equal(runs, 13);
  writeFileSync(file, `shared ${now}`);
  assert.deepEqual(run(null), { value: 0, writes: reused });
  // passTime is still validated when no expiry applies.
  for (const passTime of [() => 0, () => now + 1, () => Number.MAX_SAFE_INTEGER + 1, () => now - 0.5]) {
    rmSync(file, { force: true });
    assert.equal(run(null, 0, { passTime }).value, 0);
    assert.throws(() => readFileSync(file));
  }
  assert.equal(run(null, 0, { passTime: () => 1 }).value, 0);
  assert.equal(readFileSync(file, "utf8"), "shared 1");
  // An unavailable identity fails closed: it runs live, removes the record and saves nothing.
  identity = () => {
    throw new Error("identity unavailable");
  };
  assert.deepEqual(run(null), { value: 7, writes: ["Running check: no verified identity\n"] });
  assert.equal(run(null, 0).value, 0);
  assert.throws(() => readFileSync(file));
});

test("an explicit null maxAge keeps lineage reuse bound to the verified branch", (t) => {
  const { directory, cwd, git, commit, push } = lineageRepository(t);
  const args = ["lint"];
  let now = 1700000000000;
  t.mock.method(Date, "now", () => now);
  let current = push();
  let runtime = () => "node 24";
  const identity = (explain) =>
    pushKey({ cwd, ...current, args, runtime, independent: ["docs"], lineage: true, explain });
  let runs = 0;
  const run = (status = 7, maxAge = null) =>
    stdoutOf(() =>
      cachedCheck({ directory, args, identity, maxAge, explain: true }, () => {
        runs++;
        return status;
      }),
    );
  const file = lineageFile(directory, args, identity().key);
  const first = git("rev-parse", "HEAD");
  assert.equal(run(0).value, 0);
  const passed = now;
  now += 365 * 24 * 3600000;
  const second = commit("docs/guide.md");
  assert.equal(inputs(cwd, first, ["docs"], []), inputs(cwd, second, ["docs"], []));
  assert.notEqual(inputs(cwd, first, [], []), inputs(cwd, second, [], []));
  current = push(first);
  assert.deepEqual(run().writes, [
    `Reusing passed lint: inputs unchanged since verified ${first.slice(0, 12)} on this branch\n`,
  ]);
  // The move keeps the original pass time instead of renewing it.
  assert.equal(readFileSync(file, "utf8").split(" ")[1], String(passed));
  assert.equal(runs, 1);
  // A numeric window still expires the same lineage record.
  const record = readFileSync(file, "utf8");
  commit("docs/guide.md");
  current = push(second);
  assert.deepEqual(run(7, 60000).writes, ["Running lint: the previous pass expired\n"]);
  writeFileSync(file, record);
  assert.equal(run().value, 0);
  assert.equal(runs, 2);
  // A push from an unrelated base runs live even without expiry.
  commit("docs/guide.md");
  current = push(first);
  assert.match(run().writes[0], /^Running lint: the last pass was at [0-9a-f]{12}, not this push's base /);
  assert.equal(run(0).value, 0);
  // A changed shared input runs live.
  const verified = git("rev-parse", "HEAD");
  commit("shared");
  current = push(verified);
  assert.deepEqual(run().writes, ["Running lint: no previous pass is recorded\n"]);
  assert.equal(run(0).value, 0);
  assert.equal(runs, 6);
  const changed = lineageFile(directory, args, identity().key);
  const kept = readFileSync(changed, "utf8");
  // An unknown runtime gives no identity, so the check runs live and saves nothing.
  runtime = () => undefined;
  assert.deepEqual(run().writes, ["Running lint: no verified identity (the runtime version is unknown)\n"]);
  assert.equal(run(0).value, 0);
  assert.throws(() => readFileSync(join(directory, sha(args))));
  assert.equal(readFileSync(changed, "utf8"), kept);
});

test("explained plain checks state why they run live", () => {
  const directory = mkdtempSync(join(tmpdir(), "quality-explain-"));
  try {
    const args = ["check"];
    const missing = stdoutOf(() =>
      cachedCheck(
        {
          directory,
          args,
          maxAge: 60000,
          explain: true,
          identity: (explain) => pushKey({ cwd: directory, env: {}, args, runtime: () => 1, explain }),
        },
        () => 0,
      ),
    );
    assert.deepEqual(missing.writes, ["Running check: no verified identity (not running in the pre-push hook)\n"]);
    const identity = () => ({ head: "revision", key: "shared" });
    stdoutOf(() => cachedCheck({ directory, args, identity, maxAge: 60000, explain: true }, () => 0));
    assert.deepEqual(
      stdoutOf(() => cachedCheck({ directory, args, identity, maxAge: 60000, explain: true }, () => 0)).writes,
      ["Reusing passed check: same inputs at this revision\n"],
    );
    assert.deepEqual(
      stdoutOf(() => cachedCheck({ directory, args, identity, maxAge: 0, explain: true }, () => 0)).writes,
      ["Running check: the previous pass expired\n"],
    );
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test("diagnostics name changed inputs, keep unrelated lineage passes and report time saved", (t) => {
  const { directory, cwd, git, commit, push } = lineageRepository(t);
  const args = ["lint"];
  let current = push();
  let runtime = "node 24";
  const identity = (explain) =>
    pushKey({ cwd, ...current, args, runtime: () => runtime, independent: ["docs"], lineage: true, explain });
  let runs = 0;
  const run = (status = 0) =>
    stdoutOf(() =>
      cachedCheck({ directory, args, identity, maxAge: 60000, diagnostics: true }, () => {
        runs++;
        return status;
      }),
    );
  const changed = "Running lint: inputs, command or runtime changed since the last pass (changed:";
  const history = join(directory, `${sha(args)}.last`);
  assert.deepEqual(run().writes, ["Running lint: no previous pass is recorded\n"]);
  // History holds digests, a commit and a duration only, never the runtime itself.
  const saved = readFileSync(history, "utf8");
  assert.doesNotMatch(saved, /node/);
  assert.deepEqual(Object.keys(JSON.parse(saved)).sort(), ["head", "key", "ms", "policy", "runtime", "scope"]);
  const first = git("rev-parse", "HEAD");
  commit("docs/guide.md");
  current = push(first);
  const hit = run(7);
  assert.equal(hit.value, 0);
  assert.match(hit.writes[1], /^Reused lint in \d+ms, saving about \d+ms against the last successful run \(\d+ms\)\n$/);
  // Only relevant paths are named, not independent ones.
  const second = git("rev-parse", "HEAD");
  writeFileSync(join(cwd, "docs/guide.md"), "again");
  git("add", "docs/guide.md");
  const third = commit("shared");
  current = push(second);
  assert.deepEqual(run().writes, [`${changed} paths shared)\n`]);
  runtime = "node 25";
  assert.deepEqual(run().writes, [`${changed} runtime)\n`]);
  assert.equal(runs, 3);
  // The node 24 pass at this commit was not evicted by the node 25 run.
  runtime = "node 24";
  const back = run(7);
  assert.equal(back.value, 0);
  assert.equal(back.writes[0], `Reusing passed lint: same inputs at ${third.slice(0, 12)}\n`);
  assert.equal(runs, 3);
  // Path lists are bounded and sanitized.
  for (const path of ["evil\u202ename", "f1", "f2", "f3", "f4", "f5", "f6"]) writeFileSync(join(cwd, path), path);
  git("add", "-A");
  git("commit", "-qm", "many");
  current = push(third);
  assert.deepEqual(run(7).writes, [`${changed} runtime; paths evil?name, f1, f2, f3, f4 (+2 more))\n`]);
  assert.equal(runs, 4);
});

test("diagnostics are opt-in and estimate savings from valid history only", (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-diagnostics-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const args = ["check"];
  const history = join(directory, `${sha(args)}.last`);
  let key = "shared";
  const identity = () => ({ head: "revision", key });
  const check = (extra = {}, live = () => 0) =>
    stdoutOf(() => cachedCheck({ directory, args, identity, maxAge: 60000, ...extra }, live));
  check();
  assert.throws(() => readFileSync(history));
  assert.deepEqual(check().writes, ["Reusing passed check\n"]);
  assert.throws(() => cachedCheck({ directory, args, identity, diagnostics: 1 }, () => 0), /diagnostics/);
  writeFileSync(history, JSON.stringify({ key: "other", head: "revision", ms: 40000 }));
  assert.match(
    check({ diagnostics: true }).writes[1],
    /^Reused check in \d+ms, saving about (?:39\.\d|40\.0)s against the last successful run \(40\.0s\)\n$/,
  );
  for (const content of [
    "{",
    JSON.stringify({ key: "other", head: "revision", ms: -1 }),
    JSON.stringify({ key: "has space", head: "revision", ms: 1 }),
    JSON.stringify({ key: "other", head: "revision", ms: 1, runtime: "node 24" }),
    JSON.stringify({ key: "other", head: "revision", ms: 1, pad: "x".repeat(4096) }),
  ]) {
    writeFileSync(history, content);
    const { value, writes } = check({ diagnostics: true });
    assert.equal(value, 0);
    assert.match(writes[1], /^Reused check in \d+ms; no successful run duration is recorded\n$/, content);
  }
  // A verified onReuse reports its timing only after it succeeds.
  writeFileSync(history, JSON.stringify({ key: "other", head: "revision", ms: 5000 }));
  const verified = check({ diagnostics: true, onReuse: () => 0 });
  assert.equal(verified.value, 0);
  assert.match(verified.writes[1], /^Reused check in \d+ms, saving about \d/);
  assert.equal(check({ diagnostics: true, onReuse: () => 4 }).writes.length, 1);
  // Identities without facets still distinguish a changed key, and the live run is recorded.
  key = "changed";
  assert.deepEqual(check({ diagnostics: true }).writes, [
    "Running check: inputs, command or runtime changed since the last pass (changed: dependencies or other inputs)\n",
  ]);
  assert.equal(JSON.parse(readFileSync(history, "utf8")).key, "changed");
  assert.equal(check({ diagnostics: true }, () => 3).value, 0);
});

const performanceFolder = (directory, label) => join(directory, "performance", sha(label).slice(0, 32));
const performanceFiles = (directory) => {
  const root = join(directory, "performance");
  return readdirSync(root).flatMap((folder) => readdirSync(join(root, folder)).map((file) => join(root, folder, file)));
};
const EMPTY_DASHBOARD = "Quality performance: no history recorded yet.\n";

test("diagnostics record categorized runs without changing output or evidence", (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-performance-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  let key = "shared";
  const identity = () => ({ head: "revision", key });
  const args = ["lint", "/Users/someone/project", "--token", "abc123"];
  const check = (status, extra = {}) =>
    stdoutOf(() => cachedCheck({ directory, args, identity, maxAge: 60000, ...extra }, () => status));
  // Telemetry is opt-in with diagnostics.
  assert.equal(check(3).value, 3);
  assert.throws(() => readdirSync(join(directory, "performance")));
  assert.deepEqual(check(0, { diagnostics: true }).writes.length, 1);
  const hit = check(7, { diagnostics: true });
  assert.equal(hit.value, 0);
  assert.equal(hit.writes.length, 2);
  key = "changed";
  assert.equal(check(5, { diagnostics: true }).value, 5);
  assert.equal(check(0, { diagnostics: true }).value, 0);
  assert.equal(readFileSync(join(directory, sha(args)), "utf8").split(" ")[0], "changed");
  const files = performanceFiles(directory);
  assert.equal(files.length, 4);
  const stored = files.map((file) => readFileSync(file, "utf8")).join("\n");
  assert.doesNotMatch(stored, /Users|someone|abc123|revision|shared/);
  assert.deepEqual(files.map((file) => JSON.parse(readFileSync(file, "utf8")).outcome).sort(), [
    "failed",
    "hit",
    "miss",
    "miss",
  ]);
  const text = performanceDashboard(directory);
  assert.match(text, /^Quality performance: 4 runs across 1 checks\n/);
  assert.match(text, /^lint <path> --token <redacted>\s+4\s+1\s+2\s+1\s/m);
  assert.match(text, /^Actual time spent: \S+ \(measured\); 1 of 4 runs reused \(25%\)$/m);
  assert.match(text, /^Estimated time saved: \S+ \(estimate from earlier live runs, not measured\)$/m);
  // Sub-millisecond checks may all round to zero. Fixed-duration records below test the ranking.
  assert.match(text, /^Why checks ran live: inputs-changed 2, first-run 1\n$/m);
});

test("external measurements are validated, bounded and summarized despite corrupt records", (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-performance-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  assert.equal(performanceDashboard(directory), EMPTY_DASHBOARD);
  assert.equal(performanceDashboard(join(directory, "missing")), EMPTY_DASHBOARD);
  assert.equal(performanceDashboard(undefined), EMPTY_DASHBOARD);
  for (const invalid of [
    undefined,
    null,
    {},
    { label: " ", outcome: "hit", ms: 1 },
    { label: "x", outcome: "passed", ms: 1 },
    { label: "x", outcome: "hit", ms: -1 },
    { label: "x", outcome: "hit", ms: Number.NaN },
    { label: "x", outcome: "hit", ms: "1" },
  ])
    assert.equal(recordPerformance(directory, invalid), false, JSON.stringify(invalid));
  assert.equal(recordPerformance("", { label: "x", outcome: "hit", ms: 1 }), false);
  assert.throws(() => readdirSync(join(directory, "performance")));
  for (let index = 0; index < 55; index++) {
    const reason = `changed /Users/me/secret.txt ${index}`;
    assert.equal(recordPerformance(directory, { label: "build", outcome: "miss", ms: 1000, reason }), true);
  }
  // Without savedMs, a hit is estimated from this check's live median.
  assert.equal(recordPerformance(directory, { label: "build", outcome: "hit", ms: 100 }), true);
  const deploy = "deploy TOKEN=hunter2 https://user:pw@example.com";
  assert.equal(recordPerformance(directory, { label: deploy, outcome: "hit", ms: 50, savedMs: 2000 }), true);
  assert.equal(recordPerformance(directory, { label: "e2e", outcome: "hit", ms: 10 }), true);
  assert.equal(recordPerformance(directory, { label: "e2e", outcome: "failed", ms: 3000, reason: "mystery" }), true);
  // The oldest build records were pruned: 49 misses and the hit remain.
  assert.equal(readdirSync(performanceFolder(directory, "build")).length, 50);
  const stored = performanceFiles(directory)
    .map((file) => readFileSync(file, "utf8"))
    .join("\n");
  assert.doesNotMatch(stored, /Users|secret\.txt|hunter2|user:pw|example/);
  // Partial, oversized, unknown and in-flight records are ignored.
  const e2e = performanceFolder(directory, "e2e");
  const record = (extra) => JSON.stringify({ v: 1, t: 1, label: "e2e", outcome: "hit", ms: 1, ...extra });
  writeFileSync(join(e2e, "a.json"), "{");
  writeFileSync(join(e2e, "b.json"), record({ pad: "x".repeat(2048) }));
  writeFileSync(join(e2e, "c.json"), record({ outcome: "skipped" }));
  writeFileSync(join(e2e, "d.json"), record({ reason: "/etc" }));
  writeFileSync(join(e2e, "e.tmp"), record({}));
  const row = (label, cells) => `${label.padEnd(30)}${cells}`;
  assert.equal(
    performanceDashboard(directory),
    [
      "Quality performance: 53 runs across 3 checks",
      row("Check", "  Runs  Hits  Misses  Failed  Live p50  Reuse p50  Actual  Est. saved"),
      row("build", "    50     1      49       0      1.0s      100ms   49.1s       900ms"),
      row("e2e", "     2     1       0       1         -       10ms    3.0s         0ms"),
      row("deploy TOKEN=<redacted> <path>", "     1     1       0       0         -       50ms    50ms        2.0s"),
      "Actual time spent: 52.2s (measured); 3 of 53 runs reused (6%)",
      "Estimated time saved: 2.9s (estimate from earlier live runs, not measured); 1 hits had no live run to compare",
      "Bottlenecks: build 49.1s (94%), e2e 3.0s (6%), deploy TOKEN=<redacted> <path> 50ms (0%)",
      "Why checks ran live: inputs-changed 49, other 1",
      "",
    ].join("\n"),
  );
});

test("telemetry failures never change results and concurrent writers keep readable bounded history", async (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-performance-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const blocked = join(directory, "blocked");
  mkdirSync(blocked);
  writeFileSync(join(blocked, "performance"), "not a directory");
  assert.equal(recordPerformance(blocked, { label: "x", outcome: "miss", ms: 1 }), false);
  const options = { directory: blocked, args: ["x"], identity: () => ({ head: "h", key: "k" }), maxAge: 60000 };
  assert.deepEqual(stdoutOf(() => cachedCheck({ ...options, diagnostics: true }, () => 0)).writes, [
    "Running x: no previous pass is recorded\n",
  ]);
  const hit = stdoutOf(() => cachedCheck({ ...options, diagnostics: true }, () => 7));
  assert.equal(hit.value, 0);
  assert.equal(hit.writes[0], "Reusing passed x: same inputs at this revision\n");
  assert.equal(performanceDashboard(blocked), EMPTY_DASHBOARD);
  const helper = new URL("../crates/quality-cli/templates/parallel-hooks.mjs", import.meta.url).href;
  const writer = (id) =>
    new Promise((resolve, reject) => {
      const script = `import { recordPerformance } from ${JSON.stringify(helper)};
for (let i = 0; i < 15; i++)
  if (!recordPerformance(process.argv[1], { label: "shared", outcome: "miss", ms: ${id} })) process.exit(3);`;
      const child = spawn(process.execPath, ["--input-type=module", "-e", script, directory], { stdio: "ignore" });
      child.on("error", reject);
      child.on("exit", resolve);
    });
  assert.deepEqual(await Promise.all([1, 2, 3, 4].map(writer)), [0, 0, 0, 0]);
  const files = readdirSync(performanceFolder(directory, "shared"));
  assert.ok(files.length >= 40 && files.length <= 50, String(files.length));
  assert.ok(files.every((file) => file.endsWith(".json")));
  assert.match(
    performanceDashboard(directory),
    new RegExp(`^Quality performance: ${files.length} runs across 1 checks\n`),
  );
});

test("a group retry runs failed and blocked checks while reusing only an independent pass", async (t) => {
  const directory = mkdtempSync(join(tmpdir(), "quality-group-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const checks = [{ name: "ios" }, { name: "android" }, { name: "report", needs: ["ios", "android"] }];
  const calls = [];
  const attempt = (code) =>
    parallelChecks(
      checks,
      ({ name }) => {
        const args = [name];
        const identity = () => ({ head: "revision", key: name });
        return cachedCheck({ directory, args, identity, maxAge: 60000 }, () => {
          calls.push(name);
          return name === "ios" ? code : 0;
        });
      },
      2,
      deviceOptions,
    );
  assert.equal(await attempt(7), 7);
  assert.deepEqual(calls, ["ios", "android"]);
  calls.length = 0;
  assert.equal(await attempt(0), 0);
  assert.deepEqual(calls, ["ios", "report"]);
});
