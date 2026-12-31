#!/usr/bin/env node
// Central Turborepo cache policy. Reads local files only: no network, no Git commands, no secrets.
import { existsSync, lstatSync, readdirSync, readFileSync, statSync } from "node:fs";
import { basename, join, relative, resolve } from "node:path";
import { pathToFileURL } from "node:url";

import { parse } from "yaml";

const MB = 1024 * 1024;
export const POLICY = Object.freeze({
  cacheMaxAge: "7d",
  cacheMaxAgeMs: 7 * 24 * 60 * 60 * 1000,
  cacheMaxSizeTiers: ["250MB", "500MB", "1GB", "3GB"],
  largestArchiveBytes: 90 * MB,
  recentRuns: 20,
});

const DURATION_UNITS = { s: 1000, m: 60_000, h: 3_600_000, d: 86_400_000, w: 604_800_000 };
const SIZE_UNITS = { mb: MB, gb: 1024 * MB, tb: 1024 * 1024 * MB };
const UNSAFE_TASK_WORDS = new Set([
  "deploy",
  "deployment",
  "deploys",
  "sign",
  "signing",
  "publish",
  "publishing",
  "live",
]);
const SECRET_OUTPUT = [
  /^\.env(\*|\..+)?$/,
  /\.(pem|key|p12|pfx|jks|keystore|p8|mobileprovision)$/,
  /^\.(npmrc|netrc|pypirc)$/,
  /^id_(rsa|dsa|ecdsa|ed25519)$/,
  /^(credentials|secrets?)(\..+)?$/,
];
const SAFE_ENV_SUFFIX = /^\.env\.(example|sample|template|defaults|schema)$/;

/** Parses a Turbo duration such as "7d". Returns milliseconds, 0 when disabled, or null when invalid. */
export function parseDuration(value) {
  const match = /^(\d+(?:\.\d+)?)\s*(s|m|h|d|w)?$/i.exec(String(value ?? "").trim());
  if (!match) return null;
  const amount = Number(match[1]);
  if (amount === 0) return 0;
  return match[2] ? amount * DURATION_UNITS[match[2].toLowerCase()] : null;
}

/** Parses a Turbo size such as "500MB". Returns bytes, 0 when disabled, or null when invalid. */
export function parseSize(value) {
  const match = /^(\d+(?:\.\d+)?)\s*(mb|gb|tb)?$/i.exec(String(value ?? "").trim());
  if (!match) return null;
  const amount = Number(match[1]);
  if (amount === 0) return 0;
  return match[2] ? amount * SIZE_UNITS[match[2].toLowerCase()] : null;
}

/** Parses JSON with comments and trailing commas, as accepted in turbo.json and turbo.jsonc. */
export function parseJsonc(text) {
  let out = "";
  let inString = false;
  for (let i = 0; i < text.length; i += 1) {
    const char = text[i];
    if (inString) {
      out += char;
      if (char === "\\") out += text[++i] ?? "";
      else if (char === '"') inString = false;
    } else if (char === '"') {
      inString = true;
      out += char;
    } else if (char === "/" && text[i + 1] === "/") {
      while (i < text.length && text[i] !== "\n") i += 1;
      out += "\n";
    } else if (char === "/" && text[i + 1] === "*") {
      const end = text.indexOf("*/", i + 2);
      if (end === -1) throw new SyntaxError("Unclosed comment");
      i = end + 1;
    } else if (char === "}" || char === "]") {
      out = out.trimEnd();
      if (out.endsWith(",")) out = out.slice(0, -1);
      out += char;
    } else {
      out += char;
    }
  }
  /** @type {unknown} */
  const config = JSON.parse(out);
  if (!config || typeof config !== "object" || Array.isArray(config))
    throw new SyntaxError("Expected a configuration object");
  return Object.fromEntries(Object.entries(config));
}

function words(name) {
  return name
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter(Boolean);
}

function taskName(key) {
  const hash = key.lastIndexOf("#");
  return hash === -1 ? key : key.slice(hash + 1);
}

function outputLooksSecret(glob) {
  if (glob.startsWith("!")) return false;
  const leaf = basename(glob.replaceAll("\\", "/"));
  if (SAFE_ENV_SUFFIX.test(leaf)) return false;
  return SECRET_OUTPUT.some((pattern) => pattern.test(leaf.toLowerCase()));
}

function globalOption(config, key) {
  return config.global && typeof config.global === "object" && key in config.global ? config.global[key] : config[key];
}

/** Applies the turbo.json rules. Returns findings without touching the filesystem. */
export function checkTurboConfig(config, file = "turbo.json") {
  const findings = [];
  const add = (severity, code, message) => findings.push({ severity, code, message, file });

  const age = globalOption(config, "cacheMaxAge");
  const ageMs = parseDuration(age);
  if (age === undefined || ageMs === 0) {
    add("error", "cache-max-age-missing", `Set "cacheMaxAge": "${POLICY.cacheMaxAge}" so local entries expire.`);
  } else if (ageMs === null) {
    add("error", "cache-max-age-invalid", `cacheMaxAge "${age}" is not a Turbo duration.`);
  } else if (ageMs > POLICY.cacheMaxAgeMs) {
    add("error", "cache-max-age-too-long", `cacheMaxAge "${age}" exceeds ${POLICY.cacheMaxAge}.`);
  } else if (ageMs !== POLICY.cacheMaxAgeMs) {
    add("warning", "cache-max-age-nonstandard", `cacheMaxAge "${age}" differs from the ${POLICY.cacheMaxAge} policy.`);
  }

  const size = globalOption(config, "cacheMaxSize");
  const sizeBytes = parseSize(size);
  const tiers = POLICY.cacheMaxSizeTiers;
  const maxTier = parseSize(tiers.at(-1));
  if (size === undefined || sizeBytes === 0) {
    add("error", "cache-max-size-missing", `Set "cacheMaxSize" to one of ${tiers.join(", ")}.`);
  } else if (sizeBytes === null) {
    add("error", "cache-max-size-invalid", `cacheMaxSize "${size}" is not a Turbo size.`);
  } else if (sizeBytes > maxTier) {
    add("error", "cache-max-size-too-large", `cacheMaxSize "${size}" exceeds ${tiers.at(-1)}.`);
  } else if (!tiers.some((tier) => parseSize(tier) === sizeBytes)) {
    const next = tiers.find((tier) => parseSize(tier) >= sizeBytes);
    add("warning", "cache-max-size-nonstandard", `cacheMaxSize "${size}" is not a policy tier; use ${next}.`);
  }

  const tasks = config.tasks && typeof config.tasks === "object" ? config.tasks : {};
  for (const [key, task] of Object.entries(tasks)) {
    const definition = task && typeof task === "object" ? task : {};
    const cached = definition.cache !== false && definition.persistent !== true;
    if (cached && words(taskName(key)).some((word) => UNSAFE_TASK_WORDS.has(word))) {
      add("error", "unsafe-cached-task", `Task "${key}" has side effects; set "cache": false.`);
    }
    if (!cached) continue;
    const outputs = Array.isArray(definition.outputs) ? definition.outputs.filter((o) => typeof o === "string") : [];
    for (const output of outputs.filter(outputLooksSecret)) {
      add("error", "secret-in-outputs", `Task "${key}" caches "${output}", which can contain secrets.`);
    }
  }
  return findings;
}

function cachesTurbo(step, cacheDir) {
  const fallback = String(step.if ?? "");
  if (fallback.includes("env.TURBO_TOKEN == ''")) return false;
  const paths =
    step.with?.["task-cache-path"] ??
    (/^actions\/cache(?:\/(?:restore|save))?@/.test(step.uses ?? "") ? step.with?.path : undefined);
  const dirs = new Set([".turbo", ".turbo/cache", cacheDir]);
  return [paths]
    .flat()
    .some(
      (path) =>
        typeof path === "string" &&
        path.split("\n").some((line) => dirs.has(line.trim().replace(/^\.\//, "").replace(/\/+$/, ""))),
    );
}

export function checkWorkflow(text, file, cacheDir) {
  const workflow = parse(text, { maxAliasCount: 100 }) ?? {};
  const references = { token: false, team: false };
  const findings = [];
  function inspect(env) {
    if (!env) return;
    references.team ||= Boolean(env.TURBO_TEAM);
    if (!env.TURBO_TOKEN) return;
    references.token = true;
    if (!String(env.TURBO_TOKEN).trim().startsWith("${{")) {
      findings.push({
        severity: "error",
        code: "hardcoded-turbo-token",
        message: "Use a secret for TURBO_TOKEN.",
        file,
      });
    }
  }
  inspect(workflow.env);
  for (const [name, job] of Object.entries(workflow.jobs ?? {})) {
    inspect(job.env);
    const steps = job.steps ?? [];
    for (const step of steps) inspect(step.env);
    const remote = workflow.env?.TURBO_TOKEN || job.env?.TURBO_TOKEN || steps.some((step) => step.env?.TURBO_TOKEN);
    if (remote && steps.some((step) => cachesTurbo(step, cacheDir))) {
      findings.push({
        severity: "warning",
        code: "duplicate-turbo-cache",
        message: `Job "${name}" uses both GitHub and remote task caches.`,
        file,
      });
    }
  }
  return { findings, references };
}

function readTurboConfig(root) {
  for (const file of ["turbo.json", "turbo.jsonc"]) {
    const path = join(root, file);
    if (existsSync(path)) return { file, path };
  }
  return null;
}

function listFiles(dir, filter) {
  try {
    return readdirSync(dir, { withFileTypes: true })
      .filter((entry) => entry.isFile() && filter(entry.name))
      .map((entry) => join(dir, entry.name));
  } catch {
    return [];
  }
}

function cacheArchives(root, cacheDir) {
  const dir = resolve(root, cacheDir ?? ".turbo/cache");
  const files = listFiles(dir, (name) => /\.tar(\.zst|\.gz)?$/.test(name));
  let totalBytes = 0;
  let largest = null;
  for (const path of files) {
    const bytes = statSync(path, { throwIfNoEntry: false })?.size ?? 0;
    totalBytes += bytes;
    if (!largest || bytes > largest.bytes) largest = { file: relative(root, path), bytes };
  }
  return { dir: relative(root, dir) || ".", archives: files.length, totalBytes, largest };
}

/** Summarizes `turbo run --summarize` files. Unreadable or unexpected files are counted and ignored. */
export function summarizeRuns(root, limit = POLICY.recentRuns) {
  const files = listFiles(join(root, ".turbo", "runs"), (name) => name.endsWith(".json"))
    .map((path) => ({ path, mtime: statSync(path, { throwIfNoEntry: false })?.mtimeMs ?? 0 }))
    .sort((a, b) => b.mtime - a.mtime)
    .slice(0, limit);
  const summary = {
    files: files.length,
    parsed: 0,
    tasks: 0,
    hits: 0,
    localHits: 0,
    remoteHits: 0,
    hitRate: null,
    timeSavedMs: 0,
  };
  for (const { path } of files) {
    let run;
    try {
      run = JSON.parse(readFileSync(path, "utf8"));
    } catch {
      continue;
    }
    if (!run || !Array.isArray(run.tasks)) continue;
    summary.parsed += 1;
    for (const task of run.tasks) {
      const cache = task?.cache;
      if (!cache || typeof cache !== "object") continue;
      summary.tasks += 1;
      if (cache.status !== "HIT") continue;
      summary.hits += 1;
      if (cache.source === "REMOTE" || (cache.remote && !cache.local)) summary.remoteHits += 1;
      else summary.localHits += 1;
      if (Number.isFinite(cache.timeSaved)) summary.timeSavedMs += cache.timeSaved;
    }
  }
  if (summary.tasks) summary.hitRate = Math.round((summary.hits / summary.tasks) * 1000) / 10;
  return summary;
}

function statusOf(findings) {
  if (findings.some((f) => f.severity === "error")) return "error";
  return findings.some((f) => f.severity === "warning") ? "warning" : "ok";
}

/** Inspects one project directory. Projects without turbo.json or turbo.jsonc are skipped. */
export function inspectProject(root, name = basename(root)) {
  const turbo = readTurboConfig(root);
  if (!turbo) return { name, path: root, status: "skipped", reason: "no turbo.json", findings: [] };

  const findings = [];
  let config = {};
  try {
    config = parseJsonc(readFileSync(turbo.path, "utf8"));
    findings.push(...checkTurboConfig(config, turbo.file));
  } catch {
    findings.push({
      severity: "error",
      code: "turbo-config-invalid",
      message: "Cannot read Turbo configuration.",
      file: turbo.file,
    });
  }
  const cacheDir = globalOption(config, "cacheDir");

  const workflowsDir = join(root, ".github", "workflows");
  const remoteCache = {
    localConfig: existsSync(join(root, ".turbo", "config.json")),
    tokenWorkflows: [],
    teamWorkflows: [],
  };
  for (const path of listFiles(workflowsDir, (file) => /\.ya?ml$/.test(file)).sort()) {
    const file = relative(root, path);
    let result;
    try {
      result = checkWorkflow(readFileSync(path, "utf8"), file, cacheDir);
    } catch {
      findings.push({ severity: "warning", code: "workflow-unreadable", message: "Unable to inspect workflow.", file });
      continue;
    }
    findings.push(...result.findings);
    if (result.references.token) remoteCache.tokenWorkflows.push(file);
    if (result.references.team) remoteCache.teamWorkflows.push(file);
  }
  const remoteConfig = globalOption(config, "remoteCache") ?? {};
  const teamInConfig = Boolean(remoteConfig.teamId || remoteConfig.teamSlug);
  for (const file of remoteCache.tokenWorkflows) {
    if (!remoteCache.teamWorkflows.includes(file) && !teamInConfig) {
      findings.push({
        severity: "warning",
        code: "turbo-team-missing",
        message: "TURBO_TOKEN is referenced without TURBO_TEAM.",
        file,
      });
    }
  }

  const cache = cacheArchives(root, cacheDir);
  if (cache.largest && cache.largest.bytes > POLICY.largestArchiveBytes) {
    findings.push({
      severity: "warning",
      code: "large-cache-archive",
      message: `Largest archive is ${(cache.largest.bytes / MB).toFixed(1)}MB (limit 90MB); narrow its task outputs.`,
      file: cache.largest.file,
    });
  }

  return { name, path: root, status: statusOf(findings), findings, remoteCache, cache, runs: summarizeRuns(root) };
}

function isRealGitRoot(dir) {
  const stat = lstatSync(join(dir, ".git"), { throwIfNoEntry: false });
  return Boolean(stat?.isDirectory());
}

/** Inspects every top-level child of a workspace folder that is a real Git root (not a worktree or link). */
export function inspectWorkspace(workspace) {
  let entries;
  try {
    entries = readdirSync(workspace, { withFileTypes: true });
  } catch {
    return [];
  }
  return entries
    .filter((entry) => entry.isDirectory() && !entry.isSymbolicLink())
    .map((entry) => join(workspace, entry.name))
    .filter(isRealGitRoot)
    .sort()
    .map((dir) => inspectProject(dir));
}

export function buildReport(projects) {
  const all = projects.flatMap((project) => project.findings);
  return {
    schemaVersion: 1,
    policy: { ...POLICY },
    summary: {
      projects: projects.length,
      inspected: projects.filter((p) => p.status !== "skipped").length,
      skipped: projects.filter((p) => p.status === "skipped").length,
      errors: all.filter((f) => f.severity === "error").length,
      warnings: all.filter((f) => f.severity === "warning").length,
    },
    projects,
  };
}

function formatMs(ms) {
  if (ms < 1000) return `${ms}ms`;
  const seconds = ms / 1000;
  return seconds < 60 ? `${seconds.toFixed(1)}s` : `${(seconds / 60).toFixed(1)}m`;
}

export function formatText(report) {
  const lines = [];
  for (const project of report.projects) {
    if (project.status === "skipped") {
      lines.push(`- ${project.name}: skipped (${project.reason})`);
      continue;
    }
    lines.push(`${{ ok: "✓", warning: "!", error: "✗" }[project.status]} ${project.name}: ${project.status}`);
    for (const f of project.findings) lines.push(`  ${f.severity} ${f.code} ${f.file ?? ""}: ${f.message}`);
    const { remoteCache: rc, runs, cache } = project;
    lines.push(
      `  remote cache: TURBO_TOKEN in ${rc.tokenWorkflows.length} workflow(s), TURBO_TEAM in ${rc.teamWorkflows.length}; .turbo/config.json ${rc.localConfig ? "present" : "absent"}`,
    );
    lines.push(`  local cache: ${cache.archives} archive(s), ${(cache.totalBytes / MB).toFixed(1)}MB in ${cache.dir}`);
    lines.push(
      runs.tasks
        ? `  recent runs: ${runs.parsed} run(s), ${runs.hits}/${runs.tasks} hits (${runs.hitRate}%), ${runs.localHits} local, ${runs.remoteHits} remote, ${formatMs(runs.timeSavedMs)} saved`
        : "  recent runs: none in .turbo/runs",
    );
  }
  const s = report.summary;
  lines.push(`${s.inspected} inspected, ${s.skipped} skipped, ${s.errors} error(s), ${s.warnings} warning(s)`);
  return `${lines.join("\n")}\n`;
}

/** Runs the CLI. Returns the exit code and output instead of writing, so tests can call it directly. */
export function main(argv, cwd = process.cwd()) {
  let workspace = null;
  let json = false;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--json") json = true;
    else if (arg === "--workspace" && argv[i + 1]) workspace = argv[++i];
    else if (arg.startsWith("--workspace=")) workspace = arg.slice("--workspace=".length);
    else
      return {
        code: 2,
        stdout: "",
        stderr: `Usage: turbo-cache-policy.mjs [--workspace path] [--json]\nUnknown argument: ${arg}\n`,
      };
  }
  const projects = workspace ? inspectWorkspace(resolve(cwd, workspace)) : [inspectProject(resolve(cwd))];
  const report = buildReport(projects);
  return {
    code: report.summary.errors ? 1 : 0,
    stdout: json ? `${JSON.stringify(report, null, 2)}\n` : formatText(report),
    stderr: "",
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const result = main(process.argv.slice(2));
  process.stdout.write(result.stdout);
  process.stderr.write(result.stderr);
  process.exitCode = result.code;
}
