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

// Groups are barriers. Each member owns its outputs and may finish even if a peer fails.
// `estimate` optionally starts the longest checks first. Ties keep declaration order and the
// returned failure is always the first one in declaration order.
export async function parallelChecks(checks, run, jobs = Math.min(2, availableParallelism()), { estimate } = {}) {
  if (!checks.length || !Number.isSafeInteger(jobs) || jobs < 1) throw new Error("Invalid parallel check group");
  if (estimate !== undefined && typeof estimate !== "function") throw new Error("Invalid parallel check estimate");
  const order = checks.map((_, index) => index);
  if (estimate) {
    const costs = checks.map((check) => estimated(estimate, check));
    order.sort((left, right) => costs[right] - costs[left] || left - right);
  }
  let next = 0;
  const results = [];
  const worker = async () => {
    if (next < order.length) {
      const index = order[next++];
      try {
        const status = await Promise.resolve().then(() => run(checks[index]));
        results[index] = Number.isInteger(status) && status >= 0 && status < 256 ? status : 1;
      } catch (error) {
        process.stderr.write(`${String(error)}\n`);
        results[index] = 1;
      }
      return worker();
    }
  };
  await Promise.all(Array.from({ length: Math.min(jobs, checks.length) }, worker));
  return results.find((status) => status !== 0) ?? 0;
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
// Only explicitly independent directories can be omitted by a source-only check.
function inputs(cwd, head, independent) {
  if (!independent.length) return head;
  // A nested working directory must still hash the whole repository with root-relative paths.
  const files = git(cwd, "ls-tree", "--full-tree", "-rz", head).split("\0");
  // Links may point into an omitted tree. Keep the exact revision in that case.
  if (files.some((entry) => entry.startsWith("120000 ") || entry.startsWith("160000 "))) return head;
  return digest(
    files.filter((entry) => {
      const path = entry.slice(entry.indexOf("\t") + 1);
      return !independent.some((directory) => path.startsWith(`${directory}/`));
    }),
  );
}

export function pushKey({ cwd, env, args, runtime, record, independent = [] }) {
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
    const key = digest([scope, args, version, independent, inputs(cwd, head, independent)]);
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

export function cachedCheck({ directory, args, identity, maxAge }, run) {
  const file = join(directory, digest(args));
  const before = readIdentity(identity);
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
      const after = readIdentity(identity);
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
