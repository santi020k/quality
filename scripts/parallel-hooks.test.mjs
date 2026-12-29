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
  const sha = (value) => createHash("sha256").update(JSON.stringify(value)).digest("hex");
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
