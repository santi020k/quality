import { appendFile, readFile } from "node:fs/promises";
import { pathToFileURL } from "node:url";
import { githubApi } from "./deployment-eligibility.mjs";

function source(run) {
  return /^Deploy Site after Release (\d+) attempt (\d+)$/.exec(run.display_title);
}

function seconds(start, end) {
  const elapsed = (Date.parse(end) - Date.parse(start)) / 1000;
  return elapsed >= 0 ? elapsed : null;
}

function step(jobs, job, name) {
  return jobs.find((item) => item.name === job)?.steps?.find((item) => item.name === name);
}

// A successful restore followed by a skipped miss-only step means an exact hit.
// Missing steps in older workflows and builds skipped entirely are not observations.
function cacheResults(jobs) {
  const results = [];
  for (const job of jobs.filter((item) => item.conclusion === "success")) {
    for (const [restore, miss] of [
      ["Restore Rust dependency cache", "Save Rust dependency cache"],
      ["Restore lockfile-pinned deploy toolchain", "Install lockfile-pinned deploy toolchain"],
    ]) {
      if (step(jobs, job.name, restore)?.conclusion !== "success") continue;
      const status = step(jobs, job.name, miss)?.conclusion;
      if (status === "success" || status === "skipped") results.push([job.name, status === "skipped"]);
    }
  }
  return results;
}

// Failed, cancelled and skipped jobs and older runs without the job are not observations.
function jobTime(jobs, name) {
  const job = jobs.find((item) => item.name === name && item.conclusion === "success");
  return job ? seconds(job.started_at, job.completed_at) : null;
}

const GOAL = 8 * 60;

function measure(release, site, jobs) {
  const published = step(jobs, "Publish to npm", "Publish the packages that npm does not have");
  const installed = step(jobs, "Install the published npm package", "Install @santi020k/quality from npm");
  const deployed = step(jobs, "Deploy site", "Deploy to Cloudflare Workers")?.conclusion === "success";
  const complete = release.conclusion === "success" && site.conclusion === "success" && deployed;
  return {
    complete,
    fullRelease: release.conclusion === "success" && release.run_attempt === 1 && installed?.conclusion === "success",
    times: {
      Release: seconds(release.run_started_at, release.updated_at),
      Deployment: deployed ? seconds(site.run_started_at, site.updated_at) : null,
      "End to end": complete ? seconds(release.run_started_at, site.updated_at) : null,
      "npm install wait":
        published?.conclusion === "success" && installed?.conclusion === "success"
          ? seconds(published.completed_at, installed.completed_at)
          : null,
      "Intel compile": jobTime(jobs, "Compile Intel Mac binary"),
      "Windows build": jobTime(jobs, "Build x86_64-pc-windows-msvc"),
    },
    caches: cacheResults(jobs),
    jobs: jobs
      .filter((job) => job.conclusion !== "skipped")
      .map((job) => ({ name: job.name, time: seconds(job.started_at, job.completed_at) }))
      .filter((job) => job.time !== null)
      .sort((a, b) => b.time - a.time),
  };
}

function median(values) {
  const samples = values.filter(Number.isFinite).sort((a, b) => a - b);
  if (!samples.length) return null;
  const mid = Math.floor(samples.length / 2);
  return (samples[mid] + samples[samples.length - 1 - mid]) / 2;
}

function duration(value) {
  if (value === null) return "—";
  return value < 60 ? `${value}s` : `${Math.floor(value / 60)}m ${value % 60}s`;
}

function format(release, site, current, history) {
  const lines = [
    "## Release performance",
    "",
    `[Release](${release.html_url}) (${release.conclusion}) · [Deploy Site](${site.html_url}) (${site.conclusion})`,
    "",
    `Compared with ${history.length} previous successful release deployments. Positive changes are slower.`,
    "",
    "| Stage | Current | Previous median | Change |",
    "| --- | ---: | ---: | ---: |",
  ];
  for (const [name, value] of Object.entries(current.times)) {
    const base = median(history.map((item) => item.times[name]));
    const delta = value === null || base === null ? null : value - base;
    const change = delta === null ? "—" : `${delta > 0 ? "+" : ""}${delta}s`;
    lines.push(
      `| ${name} | ${duration(value)} | ${duration(base)} | ${delta > 0 ? "**" : ""}${change}${delta > 0 ? "**" : ""} |`,
    );
  }
  if (!current.complete) lines.push("", "No successful release and deployment pair. End-to-end time is unavailable.");
  const elapsed = current.times.Release;
  lines.push(
    "",
    !current.fullRelease || elapsed === null
      ? "Only complete, successful first attempts count toward the release goal (under 8m)."
      : `Release ${elapsed < GOAL ? "met" : "**missed**"} the goal of under 8m at ${duration(elapsed)}.`,
  );
  lines.push(
    "",
    "npm wait includes scheduling, registry propagation, retries and installation.",
    "",
    "### Slowest jobs",
    "",
  );
  for (const { name, time } of current.jobs.slice(0, 5)) lines.push(`- ${name} · ${duration(time)}`);
  const hits = current.caches.filter(([, hit]) => hit).length;
  const total = current.caches.length;
  lines.push(
    "",
    "### Rust and Wrangler caches",
    "",
    total ? `${hits}/${total} exact hits (${Math.round((100 * hits) / total)}%)` : "No observations.",
  );
  for (const [name, hit] of current.caches) lines.push(`- ${name} · ${hit ? "hit" : "miss"}`);
  return `${lines.join("\n")}\n`;
}

export async function report(site, api) {
  const match = source(site);
  if (!match) throw new Error("Missing triggering release identity.");
  const release = await api(`runs/${match[1]}/attempts/${match[2]}`);
  const jobs = async (run) => {
    const data = await api(`runs/${run.id}/attempts/${run.run_attempt}/jobs?per_page=100`);
    return data.jobs;
  };
  async function sample(run, deployment) {
    const [first, second] = await Promise.all([jobs(run), jobs(deployment)]);
    return measure(run, deployment, [...first, ...second]);
  }
  const current = await sample(release, site);
  const list = async (file, filter = "") => {
    const data = await api(`workflows/${file}.yml/runs?branch=main&status=success&per_page=100${filter}`);
    return data.workflow_runs.filter((run) => run.run_attempt === 1);
  };
  const [releases, deployments] = await Promise.all([list("release"), list("deploy-site", "&event=workflow_run")]);
  const pairs = [];
  for (const run of releases) {
    if (run.id === release.id || run.updated_at > release.run_started_at) continue;
    const deployment = deployments.find((candidate) => {
      if (candidate.run_started_at < run.updated_at || candidate.updated_at > release.run_started_at) return false;
      const parent = source(candidate);
      // Before run titles recorded the parent, only use same-commit deployments.
      return parent ? parent[1] === String(run.id) && parent[2] === "1" : candidate.head_sha === run.head_sha;
    });
    if (deployment) pairs.push([run, deployment]);
  }
  // Bound concurrent requests and backfill any plan-only runs without counting them as deployments.
  async function baseline(history = []) {
    if (!pairs.length || history.length === 5) return history;
    const batch = await Promise.all(
      pairs.splice(0, 5 - history.length).map(([run, deployment]) => sample(run, deployment)),
    );
    return baseline([...history, ...batch.filter((item) => item.complete)]);
  }
  return format(release, site, current, await baseline());
}

async function main({ GITHUB_EVENT_PATH, GITHUB_REPOSITORY, GH_TOKEN, GITHUB_STEP_SUMMARY }) {
  const event = JSON.parse(await readFile(GITHUB_EVENT_PATH, "utf8"));
  const summary = await report(event.workflow_run, (path) =>
    githubApi(`/repos/${GITHUB_REPOSITORY}/actions/${path}`, { token: GH_TOKEN }),
  );
  await appendFile(GITHUB_STEP_SUMMARY, summary);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  await main(process.env);
}
