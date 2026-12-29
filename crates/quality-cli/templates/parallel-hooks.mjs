// Quality pre-push helper. Keep this file self-contained for pinned CLI consumers.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { availableParallelism } from "node:os";
import { join } from "node:path";

const digest = (value) => createHash("sha256").update(JSON.stringify(value)).digest("hex");

// An estimate only orders work. A missing, invalid or failing estimate counts as zero.
const estimated = (estimate, check) => {
  try {
    const value = estimate(check);
    return typeof value === "number" && Number.isFinite(value) && value > 0 ? value : 0;
  } catch {
    return 0;
  }
};

// Replace control, format (including bidirectional) and line separator characters.
const printable = (label) => label.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu, "?");

const OPTIONS = new Set(["estimate", "name", "resources", "needs"]);

// Resources and prerequisites decide correctness, so unlike estimates they fail closed: any
// invalid value rejects the whole group before a single check starts.
const listed = (select, check, index, kind) => {
  let value;
  try {
    value = select(check);
  } catch (error) {
    throw new Error(`Invalid parallel check ${kind} for check ${index}: ${String(error)}`, { cause: error });
  }
  if (value === undefined) return [];
  if (!Array.isArray(value) || value.some((item) => typeof item !== "string" || !item.trim()))
    throw new Error(`Invalid parallel check ${kind} for check ${index}`);
  if (new Set(value).size !== value.length) throw new Error(`Duplicate parallel check ${kind} for check ${index}`);
  return [...value];
};

function plan(checks, { name, resources, needs }) {
  for (const [kind, value] of [
    ["name", name],
    ["resources", resources],
    ["needs", needs],
  ])
    if (value !== undefined && typeof value !== "function") throw new Error(`Invalid parallel check ${kind}`);
  if (needs && !name) throw new Error("Parallel check prerequisites require a name function");
  const labels = checks.map((check, index) => {
    if (!name) return `check ${index}`;
    let value;
    try {
      value = name(check);
    } catch (error) {
      throw new Error(`Invalid parallel check name for check ${index}: ${String(error)}`, { cause: error });
    }
    if (typeof value !== "string" || !value.trim()) throw new Error(`Invalid parallel check name for check ${index}`);
    return value;
  });
  /** @type {Map<string, number>} */
  const indexes = new Map();
  labels.forEach((label, index) => {
    if (name && indexes.has(label)) throw new Error(`Duplicate parallel check name ${JSON.stringify(label)}`);
    indexes.set(label, index);
  });
  const held = checks.map((check, index) => (resources ? listed(resources, check, index, "resources") : []));
  const prerequisites = checks.map((check, index) =>
    (needs ? listed(needs, check, index, "needs") : []).map((label) => {
      const prerequisite = indexes.get(label);
      if (typeof prerequisite !== "number")
        throw new Error(`Unknown parallel check prerequisite ${JSON.stringify(label)} for ${labels[index]}`);
      if (prerequisite === index) throw new Error(`Parallel check ${JSON.stringify(label)} requires itself`);
      return Number(prerequisite);
    }),
  );
  // Kahn's algorithm: anything left unvisited lies on a cycle and could never start.
  const waiting = prerequisites.map((list) => list.length);
  const ready = waiting.flatMap((count, index) => (count ? [] : [index]));
  const children = checks.map(() => []);
  prerequisites.forEach((list, index) => {
    for (const parent of list) children[parent].push(index);
  });
  for (const parent of ready) {
    for (const child of children[parent]) if (!--waiting[child]) ready.push(child);
  }
  if (ready.length !== checks.length) {
    const cycle = labels.filter((_, index) => waiting[index]).map((label) => JSON.stringify(label));
    throw new Error(`Parallel check prerequisites form a cycle: ${cycle.join(", ")}`);
  }
  return { labels, held, prerequisites, sequenced: ready };
}

// Groups are barriers. Each member owns its outputs and may finish even if a peer fails.
// `estimate` optionally starts the longest checks first. Ties keep declaration order and the
// returned failure is always the first one in declaration order.
// `resources` names exclusive devices such as a simulator; checks sharing one never overlap.
// `needs` lists the `name`s a check waits for. A check whose prerequisite fails is skipped,
// while every check that does not depend on the failure still runs.
export async function parallelChecks(checks, run, jobs = Math.min(2, availableParallelism()), options = {}) {
  if (!Array.isArray(checks) || !checks.length || !Number.isSafeInteger(jobs) || jobs < 1)
    throw new Error("Invalid parallel check group");
  if (typeof run !== "function") throw new Error("Invalid parallel check runner");
  if (!options || typeof options !== "object" || Array.isArray(options))
    throw new Error("Invalid parallel check options");
  const unknown = Object.keys(options).filter((key) => !OPTIONS.has(key));
  if (unknown.length) throw new Error(`Unknown parallel check option ${unknown.join(", ")}`);
  const { estimate } = options;
  if (estimate !== undefined && typeof estimate !== "function") throw new Error("Invalid parallel check estimate");
  const { labels, held, prerequisites, sequenced } = plan(checks, options);
  const order = checks.map((_, index) => index);
  if (estimate) {
    const costs = checks.map((check) => estimated(estimate, check));
    order.sort((left, right) => costs[right] - costs[left] || left - right);
  }
  // pending -> running -> passed | failed, or pending -> blocked when a prerequisite did not pass.
  const state = checks.map(() => "pending");
  const results = [];
  const busy = new Set();
  let active = 0;
  await new Promise((resolve, reject) => {
    const pump = () => {
      for (const index of sequenced) {
        if (state[index] !== "pending") continue;
        const failed = prerequisites[index].find((other) => state[other] === "failed" || state[other] === "blocked");
        if (failed === undefined) continue;
        state[index] = "blocked";
        process.stderr.write(
          `Skipping ${printable(labels[index])}: prerequisite ${printable(labels[failed])} did not pass\n`,
        );
      }
      // Scan in priority order so a check waiting for a device never delays an unrelated one.
      for (const index of order) {
        if (active >= jobs) break;
        if (state[index] !== "pending") continue;
        if (!prerequisites[index].every((other) => state[other] === "passed")) continue;
        if (held[index].some((resource) => busy.has(resource))) continue;
        state[index] = "running";
        active++;
        for (const resource of held[index]) busy.add(resource);
        Promise.resolve()
          .then(() => run(checks[index]))
          .then(
            (status) => (Number.isInteger(status) && status >= 0 && status < 256 ? status : 1),
            (error) => {
              process.stderr.write(`${String(error)}\n`);
              return 1;
            },
          )
          .then((status) => {
            results[index] = status;
            state[index] = status === 0 ? "passed" : "failed";
            for (const resource of held[index]) busy.delete(resource);
            active--;
            return pump();
          })
          .catch(reject);
      }
      if (!active) resolve();
    };
    pump();
  });
  // Named groups end with one line naming every failed check, so a failure stays visible
  // after long sibling output. Blocked checks already printed their own line.
  if (options.name) {
    const failed = labels.flatMap((label, index) =>
      state[index] === "failed" ? [`${printable(label)} (exit ${results[index]})`] : [],
    );
    if (failed.length) process.stderr.write(`Failed parallel checks: ${failed.join(", ")}\n`);
  }
  const failure = results.find((status) => status !== undefined && status !== 0);
  // A skipped check always has a failed ancestor; fail closed if that ever stops holding.
  return failure ?? (state.every((value) => value === "passed") ? 0 : 1);
}

const git = (cwd, ...args) =>
  execFileSync("git", args, {
    cwd,
    stdio: ["ignore", "pipe", "ignore"],
    encoding: "latin1",
    maxBuffer: 32 * 1024 * 1024,
  });

// A new branch has no usable comparison base. Never export a synthetic range to affected checks.
function pushScope(cwd, env, head, record) {
  if (env.QUALITY_PUSH_BASE || env.QUALITY_PUSH_HEAD) {
    if (env.QUALITY_PUSH_BASE && env.QUALITY_PUSH_HEAD === head) return ["update", env.QUALITY_PUSH_BASE];
    return;
  }
  const fields = record?.split(" ");
  if (fields?.length !== 4) return;
  const [local, tip, remote, base] = fields;
  if (tip !== head || base !== `${"0".repeat(head.length)}\n` || !remote.startsWith("refs/heads/")) return;
  if (local !== "HEAD" && !local.startsWith("refs/heads/")) return;
  git(cwd, "check-ref-format", remote);
  if (local !== "HEAD" && git(cwd, "symbolic-ref", "HEAD").trim() !== local) return;
  return ["create", local, remote];
}

// Include every tracked path by default, including new files, modes, shared scripts and pins.
// Only explicitly independent directories and exact files can be omitted by a source-only check.
function inputs(cwd, head, independent, independentFiles) {
  if (!independent.length && !independentFiles.length) return head;
  // A nested working directory must still hash the whole repository with root-relative paths.
  const files = git(cwd, "ls-tree", "--full-tree", "-rz", head).split("\0");
  // Links may point into an omitted tree. Keep the exact revision in that case.
  if (files.some((entry) => entry.startsWith("120000 ") || entry.startsWith("160000 "))) return head;
  const path = (entry) => entry.slice(entry.indexOf("\t") + 1);
  // Every listed file must be a tracked regular file, or the key keeps the exact revision.
  if (independentFiles.length) {
    const regular = new Set(files.filter((entry) => /^100(?:644|755) blob /.test(entry)).map(path));
    if (!independentFiles.every((file) => regular.has(file))) return head;
  }
  const omitted = new Set(independentFiles);
  return digest(
    files.filter((entry) => {
      const file = path(entry);
      return !omitted.has(file) && !independent.some((directory) => file.startsWith(`${directory}/`));
    }),
  );
}

// Exact repository-relative paths only: no globs, pathspec magic, escapes, `.` or `..` segments.
const EXACT_FILE = /^[\w.@+-]+(?:\/[\w.@+-]+)*$/;
function exactFiles(files, independent) {
  if (
    !Array.isArray(files) ||
    files.some(
      (file) =>
        typeof file !== "string" ||
        !EXACT_FILE.test(file) ||
        file.split("/").some((part) => part === "." || part === "..") ||
        independent.some((directory) => file.startsWith(`${directory}/`)),
    ) ||
    new Set(files).size !== files.length
  )
    throw new Error("Invalid independent files");
  return [...files];
}

export function pushKey({ cwd, env, args, runtime, record, independent = [], independentFiles = [] }) {
  const omittedFiles = exactFiles(independentFiles, independent);
  if (env.QUALITY_HOOK !== "pre-push") return;
  try {
    const head = git(cwd, "rev-parse", "--verify", "HEAD").trim();
    const scope = pushScope(cwd, env, head, record);
    if (!scope || git(cwd, "status", "--porcelain=v1", "--untracked-files=all", "--ignore-submodules=none")) return;
    if (
      // `:/` covers every tracked path, even when the hook runs from a nested directory.
      git(cwd, "ls-files", "-v", "-z", "--", ":/")
        .split("\0")
        .some((entry) => entry && !entry.startsWith("H "))
    )
      return;
    // An unknown runtime would collide with every other unknown runtime. Run live instead.
    const version = runtime();
    if (version === undefined || version === null) return;
    const parts = [scope, args, version, independent, inputs(cwd, head, independent, omittedFiles)];
    // Consumers that do not opt in keep their existing key.
    if (omittedFiles.length) parts.push(omittedFiles);
    const key = digest(parts);
    if (head === git(cwd, "rev-parse", "HEAD").trim()) return { key, head };
  } catch {
    // An unavailable tool or unreadable checkout must run live.
  }
}

// Identity is evidence only. A failing or malformed identity disables reuse and never fails a check.
function readIdentity(identity) {
  try {
    const value = identity();
    if (!value || typeof value.head !== "string" || !value.head) return;
    if (typeof value.key === "string" && /^\S+$/.test(value.key)) return value;
  } catch {
    // Run live without saving evidence.
  }
}

// Re-read every dependency before saving. A missing or mixed revision disables reuse.
function combinedIdentity(identity, dependencies) {
  const own = readIdentity(identity);
  if (!own || !Array.isArray(dependencies)) return;
  if (!dependencies.length) return own;
  const keys = [own.key];
  for (const dependency of dependencies) {
    const evidence = readIdentity(dependency);
    if (!evidence || evidence.head !== own.head) return;
    keys.push(evidence.key);
  }
  return { head: own.head, key: digest(keys) };
}

export function cachedCheck({ directory, args, identity, maxAge, dependencies = [] }, run) {
  const file = join(directory, digest(args));
  const before = combinedIdentity(identity, dependencies);
  if (before) {
    try {
      // Accept only the exact `<key> <decimal milliseconds>` record this helper writes.
      const match = /^(\S+) (\d{1,16})$/.exec(readFileSync(file, "utf8"));
      const age = match ? Date.now() - Number(match[2]) : Number.NaN;
      if (match?.[1] === before.key && age >= 0 && age < maxAge) {
        process.stdout.write(`Reusing passed ${args.join(" ")}\n`);
        return 0;
      }
    } catch {
      // No readable previous pass.
    }
  }
  try {
    rmSync(file, { force: true });
  } catch {
    // A blocked cache path must not prevent the check from running.
    return run();
  }
  const save = (status) => {
    if (status === 0 && before) {
      const after = combinedIdentity(identity, dependencies);
      if (after?.key === before.key && after.head === before.head) {
        const temporary = `${file}.${process.pid}.tmp`;
        try {
          mkdirSync(directory, { recursive: true });
          writeFileSync(temporary, `${before.key} ${Date.now()}`);
          renameSync(temporary, file);
        } catch {
          // If saving fails, keep the result of the live check.
          try {
            rmSync(temporary, { force: true });
          } catch {
            // Nothing else to clean up.
          }
        }
      }
    }
    return status;
  };
  const result = run();
  return result instanceof Promise ? result.then(save) : save(result);
}

// Opt in only for HTTPS pushes authenticated by the same GitHub CLI account.
// This read-only probe is never evidence that any validation step has passed.
export function checkGitHubPush({ repository, workflows }, execute = execFileSync) {
  if (
    typeof repository !== "string" ||
    !/^[\w-]+\/[\w.-]+$/u.test(repository) ||
    [".", ".."].includes(repository.split("/")[1]) ||
    typeof workflows !== "boolean"
  ) {
    throw new Error("Expected a GitHub owner/repository and an explicit workflows flag");
  }
  let response;
  try {
    response = execute(
      "gh",
      [
        "api",
        "--hostname",
        "github.com",
        "--include",
        `repos/${repository}`,
        "--jq",
        "[.full_name,.permissions.push] | @tsv",
      ],
      {
        encoding: "utf8",
        timeout: 15000,
        stdio: ["ignore", "pipe", "ignore"],
        env: { ...process.env, GH_PROMPT_DISABLED: "1" },
      },
    );
  } catch {
    // A subprocess error can contain captured headers. Never propagate it.
    response = "";
  }
  if (!response) {
    throw new Error("Could not verify GitHub push access. Check gh auth status for github.com.");
  }
  const lines = response.trimEnd().split(/\r?\n/u);
  if (lines.pop()?.toLowerCase() !== `${repository.toLowerCase()}\ttrue`) {
    throw new Error(`GitHub did not confirm push access to ${repository}`);
  }
  if (workflows) {
    const scopes = lines.filter((line) => /^x-oauth-scopes:/iu.test(line));
    if (
      scopes.length !== 1 ||
      !scopes[0]
        .split(":")[1]
        .split(",")
        .some((scope) => scope.trim() === "workflow")
    ) {
      throw new Error("GitHub did not confirm the workflow scope for this HTTPS push.");
    }
  }
}
