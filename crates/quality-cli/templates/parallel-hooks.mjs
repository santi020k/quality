// Quality pre-push helper. Keep this file self-contained for pinned CLI consumers.
import { Buffer } from "node:buffer";
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { mkdirSync, readdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";
import { availableParallelism } from "node:os";
import { join } from "node:path";
import { performance } from "node:perf_hooks";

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
export function inputs(cwd, head, independent, independentFiles) {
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

const OBJECT_ID = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;

// Lineage keys name the destination branch instead of the push range, so successive pushes to
// one branch can share a key. Only one branch creation, or one fast-forward update that Quality
// verified and exported, qualifies. Returns `[scope, base]`, with no base for a creation.
function lineageScope(cwd, env, head, record) {
  if (typeof record !== "string" || !/^[^\n]*\n$/.test(record)) return;
  const fields = record.slice(0, -1).split(" ");
  if (fields.length !== 4) return;
  const [local, tip, remote, base] = fields;
  if (tip !== head || !remote.startsWith("refs/heads/")) return;
  if (local !== "HEAD" && !local.startsWith("refs/heads/")) return;
  git(cwd, "check-ref-format", remote);
  if (local !== "HEAD" && git(cwd, "symbolic-ref", "HEAD").trim() !== local) return;
  if (base === "0".repeat(head.length)) {
    if (env.QUALITY_PUSH_BASE || env.QUALITY_PUSH_HEAD) return;
    return [["lineage", remote]];
  }
  if (
    base.length !== head.length ||
    !OBJECT_ID.test(base) ||
    env.QUALITY_PUSH_BASE !== base ||
    env.QUALITY_PUSH_HEAD !== head
  )
    return;
  // Quality already verified this; repeat it so a stray variable can never vouch for a base.
  try {
    git(cwd, "merge-base", "--is-ancestor", base, head);
  } catch {
    return;
  }
  return [["lineage", remote], base];
}

// Names HEAD and the destination branch of one verified branch creation or fast-forward of HEAD. It is not
// proof of clean inputs by itself, so pair it with `pushKey` or another verified source identity.
export function verifiedPush(cwd, env, record) {
  if (env.QUALITY_HOOK !== "pre-push") return;
  try {
    const head = git(cwd, "rev-parse", "--verify", "HEAD").trim();
    const found = lineageScope(cwd, env, head, record);
    if (found) return { head, target: found[0][1] };
  } catch {
    // Only share captures across local branch names after verifying Git's update.
  }
}

export function verifiedPushBranch(cwd, env, record) {
  if (env.QUALITY_PUSH_BASE) return verifiedPush(cwd, env, record)?.target;
}

// Relevant paths changed since `from`, for diagnostics only. Undefined when `from` is unknown.
function changedPaths(cwd, from, head, independent, omitted, exact) {
  if (typeof from !== "string" || !OBJECT_ID.test(from) || from.length !== head.length) return;
  try {
    // Plumbing lists root-relative paths and ignores diff configuration.
    const files = Buffer.from(git(cwd, "diff-tree", "-r", "-z", "--name-only", "--no-renames", from, head), "latin1")
      .toString("utf8")
      .split("\0")
      .filter(Boolean);
    if (exact) return files;
    return files.filter(
      (file) => !omitted.includes(file) && !independent.some((directory) => file.startsWith(`${directory}/`)),
    );
  } catch {
    // An unavailable revision gives no path detail.
  }
}

// Keep diagnostic details out of the public identity and its serialized cache key.
const details = new WeakMap();

export function pushKey({
  cwd,
  env,
  args,
  runtime,
  record,
  independent = [],
  independentFiles = [],
  lineage = false,
  explain,
}) {
  const omittedFiles = exactFiles(independentFiles, independent);
  if (typeof lineage !== "boolean") throw new Error("Invalid push key lineage");
  if (explain !== undefined && typeof explain !== "function") throw new Error("Invalid push key explain");
  const fresh = (reason) => {
    try {
      explain?.(reason);
    } catch {
      // A reason is informational only.
    }
  };
  if (env.QUALITY_HOOK !== "pre-push") return fresh("not running in the pre-push hook");
  try {
    const head = git(cwd, "rev-parse", "--verify", "HEAD").trim();
    let scope;
    let base;
    if (lineage) {
      const found = lineageScope(cwd, env, head, record);
      if (!found) return fresh("the push is not one verified branch creation or fast-forward update of HEAD");
      [scope, base] = found;
    } else {
      scope = pushScope(cwd, env, head, record);
      if (!scope) return fresh("the push is not one verified branch creation or update of HEAD");
    }
    if (git(cwd, "status", "--porcelain=v1", "--untracked-files=all", "--ignore-submodules=none"))
      return fresh("the working tree has uncommitted or untracked files");
    if (
      // `:/` covers every tracked path, even when the hook runs from a nested directory.
      git(cwd, "ls-files", "-v", "-z", "--", ":/")
        .split("\0")
        .some((entry) => entry && !entry.startsWith("H "))
    )
      return fresh("index flags can hide edits to tracked files");
    // An unknown runtime would collide with every other unknown runtime. Run live instead.
    const version = runtime();
    if (version === undefined || version === null) return fresh("the runtime version is unknown");
    const source = inputs(cwd, head, independent, omittedFiles);
    const parts = [scope, args, version, independent, source];
    // Consumers that do not opt in keep their existing key.
    if (omittedFiles.length) parts.push(omittedFiles);
    const key = digest(parts);
    if (head !== git(cwd, "rev-parse", "HEAD").trim()) return fresh("HEAD changed while reading inputs");
    // Diagnostic facets are digests only, so no runtime plaintext is ever recorded.
    const result = { key, head };
    if (lineage) result.lineage = true;
    if (base) result.base = base;
    details.set(result, {
      runtime: digest(["runtime", version]),
      policy: digest([independent, omittedFiles]),
      scope: digest(scope),
      paths: (from) => changedPaths(cwd, from, head, independent, omittedFiles, source === head),
    });
    return result;
  } catch {
    // An unavailable tool or unreadable checkout must run live.
    return fresh("the checkout or runtime could not be verified");
  }
}

// Identity is evidence only. A failing or malformed identity disables reuse and never fails a check.
function readIdentity(identity, note) {
  try {
    const value = note ? identity(note) : identity();
    if (!value || typeof value.head !== "string" || !value.head) return;
    if (typeof value.key !== "string" || !/^\S+$/.test(value.key)) return;
    if (value.lineage === undefined) return value;
    // Lineage evidence names commits, so both must be real object IDs of the same kind.
    if (value.lineage !== true || !OBJECT_ID.test(value.head)) return;
    if (value.base !== undefined && (!OBJECT_ID.test(value.base) || value.base.length !== value.head.length)) return;
    return value;
  } catch {
    // Run live without saving evidence.
  }
}

// Re-read every dependency before saving. A missing or mixed revision disables reuse.
function combinedIdentity(identity, dependencies, note) {
  const own = readIdentity(identity, note);
  if (!own || !Array.isArray(dependencies)) return;
  if (!dependencies.length) return own;
  const keys = [own.key];
  for (const dependency of dependencies) {
    const evidence = readIdentity(dependency, note);
    if (!evidence || evidence.head !== own.head) return;
    keys.push(evidence.key);
  }
  const combined = { ...own, key: digest(keys) };
  details.set(combined, details.get(own));
  return combined;
}

const short = (id) => id.slice(0, 12);

// Plain evidence is `<key> <milliseconds>`. Lineage evidence adds the verified commit that passed:
// `<key> <milliseconds> <commit> <base or ->`. A failure later in the hook leaves
// the remote base unchanged. Retaining that base also permits the old same-base retry.
function previousPass(file, before, maxAge) {
  let content;
  try {
    content = readFileSync(file, "utf8");
  } catch {
    return { reason: "no previous pass is recorded" };
  }
  const match = before.lineage
    ? /^(\S+) (\d{1,16}) ([0-9a-f]{40}|[0-9a-f]{64}) (-|[0-9a-f]{40}|[0-9a-f]{64})$/.exec(content)
    : /^(\S+) (\d{1,16})$/.exec(content);
  if (!match) return { reason: "the previous record is not valid evidence" };
  if (match[1] !== before.key) return { reason: "inputs, command or runtime changed since the last pass" };
  // Only an explicit `null` window keeps verified evidence without expiry. A record from the
  // future or outside the safe integer range is never evidence, whatever the window.
  const time = Number(match[2]);
  const now = Date.now();
  if (!Number.isSafeInteger(time) || time <= 0 || time > now)
    return { reason: "the previous pass has an invalid timestamp" };
  if (maxAge !== null && !(now - time < maxAge)) return { reason: "the previous pass expired" };
  if (!before.lineage) return { time: match[2], reason: "same inputs at this revision" };
  const passed = match[3];
  const previousBase = match[4] === "-" ? undefined : match[4];
  if (passed.length !== before.head.length || (previousBase && previousBase.length !== before.head.length))
    return { reason: "the previous record is not valid evidence" };
  if (passed === before.head && previousBase === before.base)
    return { time: match[2], reason: `same inputs at ${short(passed)}` };
  if (passed === before.base)
    return { time: match[2], passed, reason: `inputs unchanged since verified ${short(passed)} on this branch` };
  if (previousBase === before.base)
    return { time: match[2], passed, reason: "same inputs on a retry of the same push range" };
  return {
    reason: before.base
      ? `the last pass was at ${short(passed)}, not this push's base ${short(before.base)}`
      : `the last pass was at ${short(passed)}, and a new branch has no verified base`,
  };
}

function writeEvidence(directory, file, content) {
  const temporary = `${file}.${process.pid}.tmp`;
  try {
    mkdirSync(directory, { recursive: true });
    writeFileSync(temporary, content);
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

// `passTime` dates the evidence when the live check began from older inputs, such as a reused
// capture. Without a valid, past and unexpired time, nothing is saved. A `null` `maxAge` still
// requires a valid, past time.
function evidenceTime(passTime, maxAge) {
  let time;
  try {
    time = passTime === undefined ? Date.now() : passTime();
  } catch {
    return;
  }
  const now = Date.now();
  if (Number.isSafeInteger(time) && time > 0 && time <= now && (maxAge === null || now - time < maxAge)) return time;
}

const FACETS = ["runtime", "policy", "scope"];
const FACET_NAMES = { runtime: "runtime", policy: "policy", scope: "push scope" };
const DIGEST = /^[0-9a-f]{64}$/;
const NO_PASS = "no previous pass is recorded";
const MAX_PATHS = 5;

// The last successful live run of one command, for diagnostics only: identity digests, the
// commit and its duration. It is never evidence that anything passed.
function readLast(file) {
  try {
    const content = readFileSync(file, "utf8");
    if (content.length > 2048) return;
    const value = JSON.parse(content);
    if (!value || typeof value !== "object" || Array.isArray(value)) return;
    if (typeof value.key !== "string" || !/^\S{1,512}$/.test(value.key)) return;
    if (typeof value.head !== "string" || !/^\S{1,128}$/.test(value.head)) return;
    if (!Number.isSafeInteger(value.ms) || value.ms < 0) return;
    const invalid = (name) =>
      value[name] !== undefined && !(typeof value[name] === "string" && DIGEST.test(value[name]));
    if (FACETS.some(invalid)) return;
    const { key, head, ms, runtime, policy, scope } = value;
    return { key, head, ms, runtime, policy, scope };
  } catch {
    // Missing or malformed history only removes detail.
  }
}

function lastRecord(identity, ms) {
  const record = { key: identity.key, head: identity.head, ms };
  for (const name of FACETS) {
    const value = details.get(identity)?.[name];
    if (typeof value === "string" && DIGEST.test(value)) record[name] = value;
  }
  return JSON.stringify(record);
}

// Names what differs from the last successful run: runtime, policy, scope or relevant paths.
function changes(last, before) {
  if (!last || last.key === before.key) return;
  const facets = details.get(before) ?? {};
  const found = FACETS.filter(
    (name) => last[name] && typeof facets[name] === "string" && facets[name] !== last[name],
  ).map((name) => FACET_NAMES[name]);
  if (last.head !== before.head && typeof facets.paths === "function") {
    let paths;
    try {
      paths = facets.paths(last.head);
    } catch {
      // Detail only.
    }
    if (!Array.isArray(paths)) found.push("paths since an unavailable revision");
    else if (paths.length) {
      const shown = paths.slice(0, MAX_PATHS).map((path) => printable(String(path)).slice(0, 120));
      const more = paths.length > MAX_PATHS ? ` (+${paths.length - MAX_PATHS} more)` : "";
      found.push(`paths ${shown.join(", ")}${more}`);
    }
  }
  return found.length ? found.join("; ") : "dependencies or other inputs";
}

const duration = (ms) => (ms < 1000 ? `${Math.round(ms)}ms` : `${(ms / 1000).toFixed(1)}s`);

function reuseTiming(label, last, elapsed) {
  const took = `Reused ${label} in ${duration(elapsed)}`;
  if (!last) return `${took}; no successful run duration is recorded\n`;
  const saved = duration(Math.max(0, last.ms - elapsed));
  return `${took}, saving about ${saved} against the last successful run (${duration(last.ms)})\n`;
}

// Performance telemetry: one small JSON file per run under `<directory>/performance/<check>/`,
// at most HISTORY_LIMIT per check. Unique names and atomic renames let concurrent hooks write
// safely. Telemetry is never evidence, never prints and never fails a check.
const PERFORMANCE = "performance";
const HISTORY_LIMIT = 50;
const MAX_CHECKS = 200;
const OUTCOMES = new Set(["hit", "miss", "failed"]);
const REASONS = new Set([
  "first-run",
  "inputs-changed",
  "expired",
  "invalid-record",
  "no-identity",
  "lineage-base",
  "reused",
  "reuse-failed",
  "other",
]);
const SECRET = /token|secret|pass|pwd|credential|auth|api[-_]?key|private/i;
const RAW_PATH = /^(?:[a-z][\w+.-]*:\/\/|[a-z]:[\\/]|[\\/~]|\.\.?[\\/])|\\/i;

// Keep command names readable while dropping control characters, paths, URLs and secret values.
function safeLabel(label) {
  if (typeof label !== "string") return;
  let hide = false;
  const words = printable(label)
    .split(/\s+/)
    .filter(Boolean)
    .map((word) => {
      if (hide) {
        hide = false;
        return "<redacted>";
      }
      const equals = word.indexOf("=");
      const name = equals > 0 ? word.slice(0, equals) : word;
      const value = equals > 0 ? word.slice(equals + 1) : word;
      if (SECRET.test(name)) {
        if (equals > 0) return `${name}=<redacted>`;
        hide = word.startsWith("-");
        return word;
      }
      if (RAW_PATH.test(value)) return equals > 0 ? `${name}=<path>` : "<path>";
      return word;
    });
  return words.join(" ").slice(0, 80) || undefined;
}

// Free-form reasons can name paths or commits, so only a fixed category is ever stored.
function reasonCategory(reason) {
  if (typeof reason !== "string") return "other";
  if (REASONS.has(reason)) return reason;
  const text = reason.toLowerCase();
  if (text.includes("no verified identity")) return "no-identity";
  if (text.includes("no previous pass")) return "first-run";
  if (text.includes("expired")) return "expired";
  if (text.includes("not valid evidence") || text.includes("invalid timestamp")) return "invalid-record";
  if (text.includes("the last pass was at")) return "lineage-base";
  if (text.includes("changed")) return "inputs-changed";
  return "other";
}

let sequence = 0;

function writeRecord(directory, record) {
  const folder = join(directory, PERFORMANCE, digest(record.label).slice(0, 32));
  const order = String(sequence++ % 1e6).padStart(6, "0");
  const name = `${String(record.t).padStart(16, "0")}-${order}-${process.pid}-${randomBytes(4).toString("hex")}`;
  const temporary = join(folder, `${name}.tmp`);
  try {
    mkdirSync(folder, { recursive: true });
    writeFileSync(temporary, JSON.stringify(record), { flag: "wx" });
    renameSync(temporary, join(folder, `${name}.json`));
  } catch {
    try {
      rmSync(temporary, { force: true });
    } catch {
      // Nothing else to clean up.
    }
    return false;
  }
  try {
    // Names sort by time. A concurrent pruner may already have removed a file.
    const files = readdirSync(folder)
      .filter((file) => file.endsWith(".json"))
      .sort();
    for (const file of files.slice(0, Math.max(0, files.length - HISTORY_LIMIT)))
      rmSync(join(folder, file), { force: true });
  } catch {
    // An unpruned folder is still bounded on read.
  }
  return true;
}

// Records one external measurement. Returns whether it was saved; invalid input is ignored.
export function recordPerformance(directory, measurement) {
  try {
    const { label, outcome, ms, reason, savedMs } = measurement;
    const name = safeLabel(label);
    const rounded = typeof ms === "number" ? Math.round(ms) : Number.NaN;
    if (typeof directory !== "string" || !directory || !name || !OUTCOMES.has(outcome)) return false;
    if (!Number.isSafeInteger(rounded) || rounded < 0) return false;
    const record = { v: 1, t: Date.now(), label: name, outcome, ms: rounded };
    if (reason !== undefined) record.reason = reasonCategory(reason);
    const saved = typeof savedMs === "number" ? Math.round(savedMs) : Number.NaN;
    if (outcome === "hit" && Number.isSafeInteger(saved) && saved >= 0) record.savedMs = saved;
    return writeRecord(directory, record);
  } catch {
    return false;
  }
}

function readRecord(file) {
  try {
    if (statSync(file).size > 1024) return;
    const value = JSON.parse(readFileSync(file, "utf8"));
    if (!value || typeof value !== "object" || value.v !== 1) return;
    const label = safeLabel(value.label);
    const { outcome, ms, t, reason, savedMs } = value;
    if (!label || !OUTCOMES.has(outcome) || !Number.isSafeInteger(ms) || ms < 0 || !Number.isSafeInteger(t)) return;
    if (reason !== undefined && !REASONS.has(reason)) return;
    if (savedMs !== undefined && (!Number.isSafeInteger(savedMs) || savedMs < 0)) return;
    return { label, outcome, ms, reason, savedMs: outcome === "hit" ? savedMs : undefined };
  } catch {
    // A missing, partial or corrupt record only removes detail.
  }
}

function readRecords(directory) {
  const root = join(directory, PERFORMANCE);
  const records = [];
  let folders;
  try {
    folders = readdirSync(root)
      .filter((folder) => /^[0-9a-f]{32}$/.test(folder))
      .slice(0, MAX_CHECKS);
  } catch {
    return records;
  }
  for (const folder of folders) {
    let files;
    try {
      files = readdirSync(join(root, folder))
        .filter((file) => file.endsWith(".json"))
        .sort()
        .slice(-HISTORY_LIMIT);
    } catch {
      continue;
    }
    for (const file of files) {
      const record = readRecord(join(root, folder, file));
      if (record) records.push(record);
    }
  }
  return records;
}

const span = (ms) => {
  if (ms < 1000) return `${Math.round(ms)}ms`;
  if (ms < 60000) return `${(ms / 1000).toFixed(1)}s`;
  return `${Math.floor(ms / 60000)}m ${Math.floor((ms % 60000) / 1000)}s`;
};

const median = (values) => {
  if (!values.length) return;
  const sorted = [...values].sort((left, right) => left - right);
  const middle = sorted.length >> 1;
  return sorted.length % 2 ? sorted[middle] : Math.round((sorted[middle - 1] + sorted[middle]) / 2);
};

const sum = (values) => values.reduce((total, value) => total + value, 0);

// Readable terminal summary of the recorded history. Actual durations are measured; savings are
// estimates from the last successful live run, or this history's live median when none was saved.
export function performanceDashboard(directory) {
  let records = [];
  try {
    if (typeof directory === "string" && directory) records = readRecords(directory);
  } catch {
    // Unreadable history reads as empty.
  }
  if (!records.length) return "Quality performance: no history recorded yet.\n";
  const checks = new Map();
  const reasons = new Map();
  for (const record of records) {
    if (!checks.has(record.label)) checks.set(record.label, { label: record.label, hit: [], miss: [], failed: [] });
    checks.get(record.label)[record.outcome].push(record);
    if (record.outcome !== "hit" && record.reason) reasons.set(record.reason, (reasons.get(record.reason) ?? 0) + 1);
  }
  let withoutBaseline = 0;
  const rows = [...checks.values()].map((check) => {
    const live = median(check.miss.map(({ ms }) => ms));
    const saved = sum(
      check.hit.map(({ ms, savedMs }) => {
        if (savedMs !== undefined) return savedMs;
        if (live === undefined) withoutBaseline++;
        return live === undefined ? 0 : Math.max(0, live - ms);
      }),
    );
    const all = [...check.hit, ...check.miss, ...check.failed];
    const reuse = median(check.hit.map(({ ms }) => ms));
    return { ...check, runs: all.length, live, reuse, spent: sum(all.map(({ ms }) => ms)), saved };
  });
  rows.sort((left, right) => right.spent - left.spent || left.label.localeCompare(right.label));
  const width = Math.min(40, Math.max(5, ...rows.map(({ label }) => label.length)));
  const header = ["Runs", "Hits", "Misses", "Failed", "Live p50", "Reuse p50", "Actual", "Est. saved"];
  const line = (name, cells) =>
    [name.slice(0, width).padEnd(width), ...cells.map((cell, index) => String(cell).padStart(header[index].length))]
      .join("  ")
      .trimEnd();
  const percent = (part, whole) => `${Math.round((part / (whole || 1)) * 100)}%`;
  const lines = [
    `Quality performance: ${records.length} runs across ${rows.length} checks`,
    line("Check", header),
    ...rows.map((row) =>
      line(row.label, [
        row.runs,
        row.hit.length,
        row.miss.length,
        row.failed.length,
        row.live === undefined ? "-" : span(row.live),
        row.reuse === undefined ? "-" : span(row.reuse),
        span(row.spent),
        row.hit.length ? span(row.saved) : "-",
      ]),
    ),
  ];
  const spent = sum(rows.map((row) => row.spent));
  const hits = sum(rows.map((row) => row.hit.length));
  const saved = span(sum(rows.map((row) => row.saved)));
  const missing = withoutBaseline ? `; ${withoutBaseline} hits had no live run to compare` : "";
  const rate = percent(hits, records.length);
  lines.push(
    `Actual time spent: ${span(spent)} (measured); ${hits} of ${records.length} runs reused (${rate})`,
    `Estimated time saved: ${saved} (estimate from earlier live runs, not measured)${missing}`,
  );
  const slow = rows.filter((row) => row.spent > 0).slice(0, 3);
  if (slow.length)
    lines.push(
      `Bottlenecks: ${slow.map((row) => `${row.label} ${span(row.spent)} (${percent(row.spent, spent)})`).join(", ")}`,
    );
  const why = [...reasons].sort((left, right) => right[1] - left[1] || left[0].localeCompare(right[0]));
  if (why.length) lines.push(`Why checks ran live: ${why.map(([name, count]) => `${name} ${count}`).join(", ")}`);
  return `${lines.join("\n")}\n`;
}

// `diagnostics` explains each miss, names what changed since the last successful run, and
// reports the time a hit saved. It records digests, a commit and a duration, never plaintext.
// It also appends a categorized run to the performance history read by `performanceDashboard`.
export function cachedCheck(
  { directory, args, identity, maxAge, dependencies = [], explain = false, diagnostics = false, passTime, onReuse },
  run,
) {
  if (typeof explain !== "boolean") throw new Error("Invalid cached check explain");
  if (typeof diagnostics !== "boolean") throw new Error("Invalid cached check diagnostics");
  if (passTime !== undefined && typeof passTime !== "function") throw new Error("Invalid cached check passTime");
  if (onReuse !== undefined && typeof onReuse !== "function") throw new Error("Invalid cached check onReuse");
  const started = performance.now();
  const verbose = explain || diagnostics;
  const label = args.join(" ");
  let noted;
  const note = verbose
    ? (message) => {
        noted ??= printable(String(message));
      }
    : undefined;
  const before = combinedIdentity(identity, dependencies, note);
  // Lineage records are content-addressed, so a pass for other inputs is never evicted.
  const file = join(directory, digest(before?.lineage ? [args, before.key] : args));
  const history = join(directory, `${digest(args)}.last`);
  const last = diagnostics ? readLast(history) : undefined;
  const track = (outcome, ms, why, savedMs) => {
    if (diagnostics) recordPerformance(directory, { label, outcome, ms, reason: why, savedMs });
  };
  const reportHit = () => {
    if (!diagnostics) return;
    const elapsed = Math.max(0, performance.now() - started);
    process.stdout.write(reuseTiming(label, last, elapsed));
    track("hit", elapsed, "reused", last ? Math.max(0, last.ms - elapsed) : undefined);
  };
  let reused;
  let reason = `no verified identity${noted ? ` (${noted})` : ""}`;
  if (before) {
    const previous = previousPass(file, before, maxAge);
    if (previous.time) {
      // Lineage reuse moves the evidence to this commit but keeps the original pass time, so
      // `maxAge` still counts from the last live run and a chain of reuses never extends it.
      if (!onReuse && previous.passed)
        writeEvidence(directory, file, `${before.key} ${previous.time} ${before.head} ${before.base ?? "-"}`);
      process.stdout.write(
        verbose || previous.passed ? `Reusing passed ${label}: ${previous.reason}\n` : `Reusing passed ${label}\n`,
      );
      if (!onReuse) {
        reportHit();
        return 0;
      }
      // Some consumers still need to check the reused output against current references.
      // Remove the record first. Only a successful comparison may carry its original time forward.
      reused = previous.time;
    }
    reason = previous.reason;
    const changed = diagnostics && !reused ? changes(last, before) : undefined;
    if (changed) {
      const summary = reason === NO_PASS ? "inputs, command or runtime changed since the last pass" : reason;
      reason = `${summary} (changed: ${changed})`;
    }
  }
  if (verbose && !reused) process.stdout.write(`Running ${label}: ${reason}\n`);
  try {
    rmSync(file, { force: true });
  } catch {
    // A blocked cache path must not prevent the check from running.
    return run();
  }
  const began = performance.now();
  const save = (status) => {
    const ms = Math.max(0, performance.now() - began);
    if (status === 0 && before) {
      const after = combinedIdentity(identity, dependencies, note);
      const time =
        after?.key === before.key && after.head === before.head && after.base === before.base
          ? evidenceTime(reused ? () => Number(reused) : passTime, maxAge)
          : undefined;
      if (time !== undefined) {
        writeEvidence(
          directory,
          file,
          before.lineage ? `${before.key} ${time} ${before.head} ${before.base ?? "-"}` : `${before.key} ${time}`,
        );
        if (diagnostics && !reused) writeEvidence(directory, history, lastRecord(before, Math.round(ms)));
      } else if (diagnostics) {
        process.stdout.write(
          `Not recording ${label}: ${noted ?? "inputs, revision or runtime changed during the check"}\n`,
        );
      }
    }
    if (reused && status === 0) reportHit();
    else if (reused) track("failed", ms, "reuse-failed");
    else track(status === 0 ? "miss" : "failed", ms, reason);
    return status;
  };
  const failed = (error) => {
    track("failed", performance.now() - started, reused ? "reuse-failed" : reason);
    throw error;
  };
  let result;
  try {
    result = reused ? onReuse() : run();
  } catch (error) {
    return failed(error);
  }
  return result instanceof Promise ? result.then(save, failed) : save(result);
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
