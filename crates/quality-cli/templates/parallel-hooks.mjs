// Quality pre-push helper. Keep this file self-contained for pinned CLI consumers.
import { Buffer } from "node:buffer";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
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

function reuseTiming(label, last, started) {
  const elapsed = Math.max(0, performance.now() - started);
  const took = `Reused ${label} in ${duration(elapsed)}`;
  if (!last) return `${took}; no successful run duration is recorded\n`;
  const saved = duration(Math.max(0, last.ms - elapsed));
  return `${took}, saving about ${saved} against the last successful run (${duration(last.ms)})\n`;
}

// `diagnostics` explains each miss, names what changed since the last successful run, and
// reports the time a hit saved. It records digests, a commit and a duration, never plaintext.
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
        if (diagnostics) process.stdout.write(reuseTiming(label, last, started));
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
        if (diagnostics && !reused)
          writeEvidence(directory, history, lastRecord(before, Math.round(Math.max(0, performance.now() - began))));
      } else if (diagnostics) {
        process.stdout.write(
          `Not recording ${label}: ${noted ?? "inputs, revision or runtime changed during the check"}\n`,
        );
      }
    }
    if (diagnostics && reused && status === 0) process.stdout.write(reuseTiming(label, last, started));
    return status;
  };
  const result = reused ? onReuse() : run();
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
