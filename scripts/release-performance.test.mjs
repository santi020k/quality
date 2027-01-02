import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { report } from "./release-performance.mjs";

const time = (seconds) => new Date(seconds * 1000).toISOString();

function pair(id, duration, attempt = 1) {
  const start = id * 1000;
  const release = {
    id,
    run_attempt: attempt,
    head_sha: String(id),
    run_started_at: time(start),
    updated_at: time(start + duration),
    conclusion: "success",
    html_url: `https://example.org/runs/${id}`,
  };
  const site = {
    ...release,
    id: id + 100,
    run_attempt: 1,
    head_sha: "newer-docs",
    display_title: `Deploy Site after Release ${id} attempt ${attempt}`,
    run_started_at: time(start + duration + 1),
    updated_at: time(start + duration + 31),
  };
  return { release, site };
}

function fixture(current, history = [], deployed = true) {
  const { release } = current;
  const responses = new Map([
    [`runs/${release.id}/attempts/${release.run_attempt}`, release],
    [
      "workflows/release.yml/runs?branch=main&status=success&per_page=100",
      { workflow_runs: history.map((entry) => entry.release) },
    ],
    [
      "workflows/deploy-site.yml/runs?branch=main&status=success&per_page=100&event=workflow_run",
      { workflow_runs: history.map((entry) => entry.site) },
    ],
  ]);
  for (const entry of [current, ...history]) {
    const { release: run, site } = entry;
    responses.set(`runs/${run.id}/attempts/${run.run_attempt}/jobs?per_page=100`, {
      jobs: [
        {
          name: "Prepare release",
          conclusion: "success",
          started_at: time(0),
          completed_at: time(25),
          steps: [
            { name: "Restore Rust dependency cache", conclusion: "success" },
            { name: "Save Rust dependency cache", conclusion: "skipped" },
          ],
        },
        {
          name: "Publish to npm",
          steps: [
            { name: "Publish the packages that npm does not have", conclusion: "success", completed_at: time(32) },
          ],
        },
        {
          name: "Install the published npm package",
          steps: [{ name: "Install @santi020k/quality from npm", conclusion: "success", completed_at: time(51) }],
        },
        ...(entry.builds ?? []),
      ],
    });
    responses.set(`runs/${site.id}/attempts/1/jobs?per_page=100`, {
      jobs: [
        {
          name: "Verify release and plan deployment",
          conclusion: "success",
          steps: [
            { name: "Restore Rust dependency cache", conclusion: "skipped" },
            { name: "Save Rust dependency cache", conclusion: "skipped" },
          ],
        },
        {
          name: "Prepare deploy toolchain",
          conclusion: "success",
          steps: [
            { name: "Restore lockfile-pinned deploy toolchain", conclusion: "success" },
            { name: "Install lockfile-pinned deploy toolchain", conclusion: "success" },
          ],
        },
        {
          name: "Deploy site",
          started_at: time(0),
          completed_at: time(28),
          steps: [
            { name: "Deploy to Cloudflare Workers", conclusion: deployed && !entry.skipped ? "success" : "skipped" },
          ],
        },
      ],
    });
  }
  return (path) => {
    assert.ok(responses.has(path), path);
    const response = responses.get(path);
    if (!response.jobs) return Promise.resolve(response);
    const jobs = response.jobs.map((job, index) => ({
      id: index + 1,
      runner_id: 1,
      started_at: time(0),
      completed_at: time(1),
      ...job,
    }));
    return Promise.resolve({ jobs, total_count: jobs.length });
  };
}

test("performance compares five successful deployments, excluding plans, reruns and mismatched releases", async () => {
  const current = pair(10, 130, 2);
  const history = [
    pair(9, 400, 2),
    { ...pair(8, 400), skipped: true },
    pair(7, 400),
    pair(6, 80),
    pair(5, 90),
    pair(4, 100),
    pair(3, 110),
    pair(2, 120),
    pair(1, 400),
  ];
  history[2].site.display_title = "Deploy Site after Release 900 attempt 1";
  history[3].site.display_title = "Deploy Site";
  history[3].site.head_sha = history[3].release.head_sha;
  const summary = await report(current.site, fixture(current, history));
  assert.match(summary, /5 previous successful/);
  assert.ok(summary.includes("| Release | 2m 10s | 1m 40s | **+30s** |"));
  assert.ok(summary.includes("| End to end | 2m 41s | 2m 11s | **+30s** |"));
  assert.ok(summary.includes("| npm install wait | 19s | 19s | 0s |"));
  assert.ok(summary.includes("1/2 exact hits (50%)"));
  assert.ok(summary.includes("Deploy site · 28s\n- Prepare release · 25s"));
  assert.ok(summary.includes("| Intel compile | — | — | — |"));
  assert.ok(summary.includes("Only complete, successful first attempts count toward the release goal (under 8m)."));
});

test("expired job listings leave current timings intact and backfill the comparison", async () => {
  const current = pair(10, 130);
  const history = [pair(9, 400), pair(8, 400), pair(7, 80), pair(6, 90), pair(5, 100), pair(4, 110), pair(3, 120)];
  const api = fixture(current, history);
  const summary = await report(current.site, (path) => {
    if (path.startsWith("runs/9/") || path.startsWith("runs/108/")) return Promise.resolve(null);
    return api(path);
  });
  assert.match(summary, /5 previous successful/);
  assert.ok(summary.includes("| Release | 2m 10s | 1m 40s | **+30s** |"));
});

test("missing current jobs and unexpected API errors are still reported", async () => {
  const current = pair(10, 130);
  const api = fixture(current, [pair(9, 80)]);
  await assert.rejects(
    report(current.site, (path) => (path.startsWith("runs/110/") ? Promise.resolve(null) : api(path))),
    /jobs.*110/i,
  );
  await assert.rejects(
    report(current.site, (path) => {
      if (path.startsWith("runs/9/")) return Promise.reject(new Error("request failed"));
      return api(path);
    }),
    /request failed/,
  );
});

const build = (name, length, conclusion = "success") => ({
  name,
  conclusion,
  started_at: time(0),
  completed_at: time(length),
});

test("Intel and Windows builds compare only successful jobs and leave missing history unavailable", async () => {
  const intel = "Compile Intel Mac binary";
  const windows = "Build x86_64-pc-windows-msvc";
  const current = { ...pair(10, 200), builds: [build(intel, 300), build(windows, 250, "failure")] };
  const history = [
    { ...pair(3, 100), builds: [build(intel, 200), build(windows, 900, "cancelled")] },
    { ...pair(2, 100), builds: [build(intel, 400, "failure")] },
    pair(1, 100),
  ];
  const summary = await report(current.site, fixture(current, history));
  assert.ok(summary.includes("| Intel compile | 5m 0s | 3m 20s | **+100s** |"));
  assert.ok(summary.includes("| Windows build | — | — | — |"));
});

test("the release goal is met only below eight minutes and only for successful releases", async () => {
  const goal = (length, conclusion = "success") => {
    const current = pair(1, length);
    current.release.conclusion = conclusion;
    return report(current.site, fixture(current));
  };
  assert.ok((await goal(479)).includes("Release met the goal of under 8m at 7m 59s."));
  assert.ok((await goal(480)).includes("Release **missed** the goal of under 8m at 8m 0s."));
  const failed = await goal(100, "failure");
  assert.ok(failed.includes("Only complete, successful first attempts count toward the release goal (under 8m)."));
  assert.doesNotMatch(failed, /(met|missed).*goal/);
});

test("a skipped deployment and an empty history are not reported as fast deployments", async () => {
  const current = pair(1, 60);
  const summary = await report(current.site, fixture(current, [], false));
  assert.ok(summary.includes("| Deployment | — | — | — |"));
  assert.ok(summary.includes("| End to end | — | — | — |"));
  await assert.rejects(
    report({ ...current.site, display_title: "Deploy Site" }, fixture(current)),
    /Missing triggering release/,
  );
});

test("the read-only report runs after deployment and uses the triggering release attempt", () => {
  const workflow = (name) => readFileSync(`.github/workflows/${name}.yml`, "utf8");
  assert.match(
    workflow("deploy-site"),
    /Deploy Site after Release \{0\} attempt \{1\}.*workflow_run.id.*workflow_run.run_attempt/,
  );
  const metrics = workflow("release-performance");
  assert.match(metrics, /workflows: \[Deploy Site\]\s+types: \[completed\]/);
  assert.match(metrics, /actions: read/);
  assert.doesNotMatch(metrics, /: write|secrets\.|download-artifact/);
});

test("runner totals include earlier failed attempts, pagination and concurrent jobs", async () => {
  const current = pair(10, 90, 2);
  const api = fixture(current);
  const previous = "runs/10/attempts/1/jobs?per_page=100";
  const summary = await report(current.site, (path) => {
    if (!path.startsWith(previous)) return api(path);
    const page = path === previous ? 1 : 2;
    const jobs =
      page === 1
        ? Array.from({ length: 100 }, (_, id) => ({ id, runner_id: 1, ...build("test", 1, "failure") }))
        : [
            { id: 100, runner_id: 2, ...build("cancelled", 20, "cancelled") },
            { id: 101, conclusion: "skipped" },
          ];
    return Promise.resolve({ jobs, total_count: 102 });
  });
  assert.ok(summary.includes("| Runner time (prior attempts) | 2m 0s |"));
  assert.ok(summary.includes("| Runner time (all attempts) | 2m 57s |"));
  const missing = await report(current.site, api);
  assert.ok(missing.includes("| Runner time (all attempts) | — |"));
  assert.ok(missing.includes("| Release | 1m 30s |"));
});

test("carried-over jobs count once and cancellations before assignment use no runner time", async () => {
  const current = pair(10, 90, 2);
  const history = [pair(1, 60)];
  const api = fixture(current, history);
  const original = { id: 501, run_attempt: 1, runner_id: 99, ...build("Compile Intel Mac binary", 30) };
  const summary = await report(current.site, async (path) => {
    if (path.startsWith("runs/10/attempts/1/jobs")) return { jobs: [original], total_count: 1 };
    const data = await api(path);
    if (path.startsWith("runs/10/attempts/2/jobs")) {
      data.jobs.push(original, { id: 502, run_attempt: 2, runner_id: null, started_at: null, conclusion: "cancelled" });
      data.jobs.push({ id: 503, run_attempt: 2, runner_id: 0, ...build("queued", 0, "cancelled") });
      data.total_count += 3;
    }
    return data;
  });
  assert.ok(summary.includes("| Intel compile | 30s |"));
  assert.ok(summary.includes("| Runner time (all attempts) | 1m 27s | 57s |"));
  assert.ok(summary.includes("| Runner time (prior attempts) | 30s | — | — |"));
});

test("release timing distinguishes a reused website from a new build", async () => {
  await Promise.all(
    ["success", "skipped"].map(async (conclusion) => {
      const current = pair(9, 420);
      current.builds = [
        {
          name: "Build site",
          conclusion: "success",
          steps: [{ name: "Build the website", conclusion }],
        },
      ];
      const summary = await report(current.site, fixture(current));
      assert.equal(summary.includes("Reused the verified release website"), conclusion === "skipped");
      assert.equal(summary.includes("Built the website during deployment"), conclusion === "success");
    }),
  );
});
