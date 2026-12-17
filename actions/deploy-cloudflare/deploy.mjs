import { spawnSync } from "node:child_process";
import { accessSync, appendFileSync, constants } from "node:fs";
import { dirname, join, relative, resolve, sep } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const commitPattern = /^[0-9a-f]{40}$/u;
const credentials = ["CLOUDFLARE_ACCOUNT_ID", "CLOUDFLARE_API_TOKEN"];
const smokeAttempts = 6;
const smokeDelayMs = 10_000;
const requestTimeoutMs = 20_000;
// GitHub lists at most this many files in a comparison and does not say when it left some out.
const comparisonFileLimit = 300;

const lines = (value) =>
  value
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);

const httpsUrl = (name, value) => {
  if (!URL.canParse(value) || new URL(value).protocol !== "https:") {
    throw new Error(`${name} needs HTTPS URLs, received ${value}.`);
  }
  return value;
};

const isInside = (parent, path) => path === parent || path.startsWith(parent + sep);

function pathPattern(pattern) {
  if (/[?+[\]\\]/u.test(pattern)) {
    throw new Error(`superseded-paths supports *, ** and a leading !, received ${pattern}.`);
  }
  const source = pattern.replaceAll(/\*\*\/|\*\*|\*|[.$^{}()|]/gu, (token) => {
    if (token === "**/") return "(?:.*/)?";
    if (token === "**") return ".*";
    return token === "*" ? "[^/]*" : `\\${token}`;
  });
  return new RegExp(`^${source}$`, "u");
}

// Same rules as a workflow's paths filter: the last matching pattern decides, and ! excludes.
// Only excluded patterns means paths-ignore, so every other file counts.
export function pathFilter(patterns) {
  const rules = patterns.map((pattern) => {
    const excluded = pattern.startsWith("!");
    return { excluded, expression: pathPattern(excluded ? pattern.slice(1) : pattern) };
  });
  const initial = rules.every((rule) => rule.excluded);
  return (file) => {
    const rule = rules.findLast(({ expression }) => expression.test(file));
    return rule ? !rule.excluded : initial;
  };
}

export function readOptions(env) {
  const input = (name) => (env[`INPUT_${name.toUpperCase()}`] ?? "").trim();
  const workspace = resolve(env.GITHUB_WORKSPACE || ".");
  const workingDirectory = resolve(workspace, input("working-directory") || ".");
  if (!isInside(workspace, workingDirectory)) throw new Error("working-directory must be inside the checkout.");

  const skipSuperseded = input("skip-superseded") || "false";
  if (skipSuperseded !== "true" && skipSuperseded !== "false") {
    throw new Error("skip-superseded must be true or false.");
  }

  const pagesProject = input("pages-project");
  const directory = input("directory");
  if (pagesProject && !directory) throw new Error("pages-project needs directory, the built files to deploy.");
  if (directory && !pagesProject) {
    throw new Error("directory needs pages-project. A Worker reads its files from the Wrangler configuration.");
  }

  const supersededPaths = lines(input("superseded-paths"));
  if (supersededPaths.length > 0 && skipSuperseded !== "true") {
    throw new Error("superseded-paths needs skip-superseded: true.");
  }
  // Reject a bad pattern before anything is deployed, even when the branch has not moved.
  pathFilter(supersededPaths);

  const revisionUrl = input("revision-url");

  return {
    arguments: lines(input("arguments")),
    branch: input("branch") || "main",
    directory,
    githubToken: input("github-token"),
    pagesProject,
    revisionUrl: revisionUrl && httpsUrl("revision-url", revisionUrl),
    skipSuperseded: skipSuperseded === "true",
    smokeUrls: lines(input("smoke-urls")).map((value) => httpsUrl("smoke-urls", value)),
    supersededPaths,
    workingDirectory,
    workspace,
  };
}

export function requireProduction(env, branch) {
  const expected = `refs/heads/${branch}`;
  if (env.GITHUB_REF !== expected) {
    throw new Error(`Production deploys only from ${expected}. This run is on ${env.GITHUB_REF || "an unknown ref"}.`);
  }
  const missing = credentials.filter((name) => !env[name]);
  if (missing.length > 0) throw new Error(`Missing ${missing.join(" and ")}. Set them in the env of this step.`);
}

export function wranglerArguments(options) {
  const target = options.pagesProject
    ? ["pages", "deploy", options.directory, `--project-name=${options.pagesProject}`, `--branch=${options.branch}`]
    : ["deploy"];
  return [...target, ...options.arguments];
}

// Never fall back to a global or downloaded Wrangler: the lockfile decides which version holds the credentials.
export function findWrangler({ workingDirectory, workspace }) {
  for (let directory = workingDirectory; isInside(workspace, directory); directory = dirname(directory)) {
    const candidate = join(directory, "node_modules", ".bin", "wrangler");
    try {
      accessSync(candidate, constants.X_OK);
      return candidate;
    } catch {
      if (directory === dirname(directory)) break;
    }
  }
  const searched = relative(workspace, workingDirectory) || "the repository root";
  throw new Error(`Wrangler is not installed in ${searched}. Add it to the repository and install dependencies first.`);
}

export function wranglerEnvironment(env) {
  return Object.fromEntries(Object.entries(env).filter(([name]) => !name.startsWith("INPUT_")));
}

async function readGitHub(path, { env, token, request = fetch }) {
  const repository = env.GITHUB_REPOSITORY ?? "";
  if (!/^[\w.-]+\/[\w.-]+$/u.test(repository) || !token) {
    throw new Error("skip-superseded needs GITHUB_REPOSITORY and github-token.");
  }
  const api = env.GITHUB_API_URL || "https://api.github.com";
  const response = await request(`${api}/repos/${repository}/${path}`, {
    headers: { Accept: "application/vnd.github+json", Authorization: `Bearer ${token}` },
    signal: AbortSignal.timeout(requestTimeoutMs),
  });
  if (!response.ok) throw new Error(`Cannot read the production branch from GitHub (HTTP ${response.status}).`);
  return response.json();
}

export async function branchHead(branch, context) {
  const commit = await readGitHub(`commits/${encodeURIComponent(`refs/heads/${branch}`)}`, context);
  if (!commitPattern.test(commit?.sha ?? "")) throw new Error(`GitHub returned no commit for ${branch}.`);
  return commit.sha;
}

// Without patterns, any newer commit supersedes this one. With them, a newer commit that cannot have
// started its own deployment must not cancel this one.
export async function isSuperseded({ source, head, patterns }, context) {
  if (head === source) return false;
  if (patterns.length === 0) return true;
  const comparison = await readGitHub(`compare/${source}...${head}`, context);
  if (comparison?.status !== "ahead" || !Array.isArray(comparison.files)) {
    throw new Error(`The production branch no longer contains ${source}. Deploy its latest commit instead.`);
  }
  const matches = pathFilter(patterns);
  if (comparison.files.some((file) => [file.filename, file.previous_filename].some((name) => name && matches(name)))) {
    return true;
  }
  if (comparison.files.length >= comparisonFileLimit) {
    throw new Error("Too many files changed since this commit to compare. Deploy the latest commit instead.");
  }
  return false;
}

async function checkFailure({ url, revision }, request) {
  try {
    const response = await request(url, { cache: "no-store", signal: AbortSignal.timeout(requestTimeoutMs) });
    const body = await response.text();
    if (!response.ok) return `HTTP ${response.status}`;
    // A login page on another host also answers 200.
    const { origin } = new URL(response.url || url);
    if (origin !== new URL(url).origin) return `redirected to ${origin}`;
    if (!revision) return null;
    const live = JSON.parse(body)?.revision;
    if (live === revision) return null;
    return commitPattern.test(live ?? "") ? `still serves ${live}` : "has no revision field with a full commit";
  } catch (error) {
    if (error instanceof SyntaxError) return "is not JSON";
    return error instanceof Error ? error.message : "request failed";
  }
}

async function checkUntilHealthy(check, context, attempt = 1) {
  const failure = await checkFailure(check, context.request);
  if (!failure) {
    context.log(check.revision ? `${check.url} serves ${check.revision}.` : `${check.url} responded.`);
    return null;
  }
  if (attempt === smokeAttempts) return `${check.url} (${failure})`;
  context.log(`${check.url}: ${failure}. Trying again.`);
  await context.sleep(smokeDelayMs);
  return checkUntilHealthy(check, context, attempt + 1);
}

export async function checkDeployment(checks, context) {
  const failures = (await Promise.all(checks.map((check) => checkUntilHealthy(check, context)))).filter(Boolean);
  if (failures.length > 0) {
    throw new Error(
      `The deployment finished, but these checks failed: ${failures.join(", ")}. Nothing was rolled back.`,
    );
  }
}

function checkedOutCommit(workspace, spawn) {
  const result = spawn("git", ["rev-parse", "HEAD"], { cwd: workspace, encoding: "utf8" });
  const commit = result.status === 0 ? result.stdout.trim() : "";
  if (!commitPattern.test(commit)) {
    throw new Error("skip-superseded and revision-url need a Git checkout of the deployed commit.");
  }
  return commit;
}

export async function runAction({ env = process.env, request = fetch, sleep = delay, spawn = spawnSync } = {}) {
  const log = (message) => process.stdout.write(`${message}\n`);
  const setDeployed = (value) => {
    if (env.GITHUB_OUTPUT) appendFileSync(env.GITHUB_OUTPUT, `deployed=${value}\n`);
  };
  const options = readOptions(env);
  requireProduction(env, options.branch);
  const wrangler = findWrangler(options);

  const source = options.skipSuperseded || options.revisionUrl ? checkedOutCommit(options.workspace, spawn) : "";

  if (options.skipSuperseded) {
    const context = { env, token: options.githubToken, request };
    const head = await branchHead(options.branch, context);
    if (await isSuperseded({ source, head, patterns: options.supersededPaths }, context)) {
      setDeployed(false);
      log(`::notice::Skipped: ${options.branch} is at ${head}, and this run would deploy ${source}.`);
      return;
    }
  }

  const result = spawn(wrangler, wranglerArguments(options), {
    cwd: options.workingDirectory,
    env: wranglerEnvironment(env),
    stdio: "inherit",
  });
  if (result.error) throw new Error(`Cannot run Wrangler: ${result.error.message}`);
  if (result.status !== 0) {
    throw new Error(`Wrangler failed (${result.signal ? `signal ${result.signal}` : `exit code ${result.status}`}).`);
  }
  setDeployed(true);
  const checks = options.smokeUrls.map((url) => ({ url }));
  if (options.revisionUrl) checks.push({ url: options.revisionUrl, revision: source });
  await checkDeployment(checks, { request, sleep, log });
}
