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

// Count overlapping jobs separately. A cancelled job with a runner still consumed time.
function runnerSeconds(jobs) {
  let total = 0;
  for (const job of jobs) {
    if (
      job.conclusion === "skipped" ||
      (job.conclusion === "cancelled" && (job.runner_id === null || job.runner_id === 0))
    )
      continue;
    const elapsed = seconds(job.started_at, job.completed_at);
    if (elapsed === null || !job.runner_id) return null;
    total += elapsed;
  }
  return total;
}

function measure(release, site, jobs, executed, earlier) {
  const published = step(jobs, "Publish to npm", "Publish the packages that npm does not have");
  const installed = step(jobs, "Install the published npm package", "Install @santi020k/quality from npm");
  const deployed = step(jobs, "Deploy site", "Deploy to Cloudflare Workers")?.conclusion === "success";
  const complete = release.conclusion === "success" && site.conclusion === "success" && deployed;
  return {
    complete,
    fullRelease: release.conclusion === "success" && release.run_attempt === 1 && installed?.conclusion === "success",
    times: {
      "Runner time (all attempts)": earlier === null ? null : runnerSeconds([...earlier, ...executed]),
      "Runner time (prior attempts)": earlier === null ? null : runnerSeconds(earlier),
      Release: seconds(release.run_started_at, release.updated_at),
      Deployment: deployed ? seconds(site.run_started_at, site.updated_at) : null,
      "End to end": complete ? seconds(release.run_started_at, site.updated_at) : null,
      "npm install wait":
        published?.conclusion === "success" && installed?.conclusion === "success"
          ? seconds(published.completed_at, installed.completed_at)
          : null,
      "Apple Silicon build": jobTime(jobs, "Build aarch64-apple-darwin"),
      "Site preparation": jobTime(jobs, "Build site"),
      "Intel compile": jobTime(jobs, "Compile Intel Mac binary"),
      "Windows build": jobTime(jobs, "Build x86_64-pc-windows-msvc"),
    },
    siteBuild: step(jobs, "Build site", "Build the website")?.conclusion,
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
    // History includes only first attempts, so there is no retry baseline.
    const base = name === "Runner time (prior attempts)" ? null : median(history.map((item) => item.times[name]));
    const delta = value === null || base === null ? null : value - base;
    const change = delta === null ? "—" : `${delta > 0 ? "+" : ""}${delta}s`;
    lines.push(
      `| ${name} | ${duration(value)} | ${duration(base)} | ${delta > 0 ? "**" : ""}${change}${delta > 0 ? "**" : ""} |`,
    );
  }
  if (!current.complete) lines.push("", "No successful release and deployment pair. End-to-end time is unavailable.");
  if (current.siteBuild === "skipped" && current.complete) {
    lines.push("", "Reused the verified release website. Deployment skipped the site checks and build.");
  } else if (current.siteBuild === "success") {
    lines.push("", "Built the website during deployment.");
  }
  const elapsed = current.times.Release;
  lines.push(
    "",
    !current.fullRelease || elapsed === null
      ? "Only complete, successful first attempts count toward the release goal (under 8m)."
      : `Release ${elapsed < GOAL ? "met" : "**missed**"} the goal of under 8m at ${duration(elapsed)}.`,
  );
  lines.push(
    "",
    "Runner time sums overlapping jobs across release and deployment attempts, including failures. It excludes queue time and is not billed usage. Missing data shows as —.",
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

class MissingJobs extends Error {}

export async function report(site, api) {
  const match = source(site);
  if (!match) throw new Error("Missing triggering release identity.");
  const release = await api(`runs/${match[1]}/attempts/${match[2]}`);
  if (release === null) throw new Error(`Missing release ${match[1]} attempt ${match[2]}.`);
  const jobs = async (run, attempt = run.run_attempt) => {
    const path = `runs/${run.id}/attempts/${attempt}/jobs?per_page=100`;
    const page = async (number) => {
      const result = await api(number === 1 ? path : `${path}&page=${number}`);
      if (result === null) throw new MissingJobs(`Missing jobs for run ${run.id} attempt ${attempt}.`);
      return result;
    };
    const data = await page(1);
    const entries = [...data.jobs];
    const pages = Math.ceil(data.total_count / 100);
    if (pages > 10) throw new Error("Too many job pages");
    const rest = await Promise.all(Array.from({ length: pages - 1 }, (_, index) => page(index + 2)));
    for (const next of rest) {
      if (next.total_count !== data.total_count || !next.jobs.length) throw new Error("Inconsistent job listing");
      entries.push(...next.jobs);
    }
    if (entries.length !== data.total_count || new Set(entries.map((job) => job.id)).size !== entries.length) {
      throw new Error("Incomplete job listing");
    }
    // Carried jobs still describe the completed stages, but consumed time on their original attempt.
    return { entries, executed: entries.filter((job) => job.run_attempt === undefined || job.run_attempt === attempt) };
  };
  async function priorAttempts(runs) {
    try {
      if (runs.some(({ run_attempt: count }) => !Number.isSafeInteger(count) || count < 1 || count > 10)) return null;
      const collect = async (run, attempt = 1) => {
        if (attempt === run.run_attempt) return [];
        const batch = await jobs(run, attempt);
        return batch.executed.concat(await collect(run, attempt + 1));
      };
      return (await Promise.all(runs.map((run) => collect(run)))).flat();
    } catch {
      // Older attempts can expire. Keep the current stage timings.
      return null;
    }
  }
  async function sample(run, deployment) {
    const [first, second] = await Promise.all([jobs(run), jobs(deployment)]);
    return measure(
      run,
      deployment,
      [...first.entries, ...second.entries],
      [...first.executed, ...second.executed],
      await priorAttempts([run, deployment]),
    );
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
      pairs.splice(0, 5 - history.length).map(async ([run, deployment]) => {
        try {
          return await sample(run, deployment);
        } catch (error) {
          // Older jobs may have expired. Only skip missing listings, never API or validation failures.
          if (error instanceof MissingJobs) return null;
          throw error;
        }
      }),
    );
    return baseline([...history, ...batch.filter((item) => item?.complete)]);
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
