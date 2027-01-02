// Quality background validation helper. Keep this file self-contained for pinned CLI consumers.
//
// A post-commit hook may start one low-priority validation of the committed HEAD in a disposable
// checkout. It never edits the original checkout, its index, hooks or branches, and it never pushes.
// Its status is a log only and is never evidence that a check passed. Results are shared only
// through a content-addressed local Turbo cache, which stores nothing for failing tasks.
import { execFileSync, spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import {
  closeSync,
  existsSync,
  linkSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readdirSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { setPriority, tmpdir } from "node:os";
import { basename, join, resolve, win32 } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";

const WORKER = "--quality-background-worker";
const SELF = fileURLToPath(import.meta.url);
const PART = /^[\w.+-]+$/u;
const FINAL = new Set(["passed", "failed", "cancelled", "timeout", "error"]);
const IN_PROGRESS = ["rebase-merge", "rebase-apply", "MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_LOG"];
// The disposable run may only read and write the local cache.

// `<node_version>-<pnpm_version>-<platform>`, for example `v24.11.0-10.20.0-darwin/arm64`. Undefined when
// any part is unknown, so callers such as `pushKey` run live instead of sharing an unknown runtime.
export function turboRuntime({
  env = process.env,
  node = process.version,
  pnpm,
  platform = process.platform,
  arch = process.arch,
  execute = execFileSync,
} = {}) {
  try {
    let version = pnpm ?? /(?:^|\s)pnpm\/(\S+)/u.exec(env.npm_config_user_agent ?? "")?.[1];
    version ??= String(
      execute("pnpm", ["--version"], {
        encoding: "utf8",
        stdio: ["ignore", "pipe", "ignore"],
        timeout: 10000,
        // Windows resolves pnpm.cmd only through a shell. The arguments are constant.
        shell: platform === "win32",
      }),
    ).trim();
    const parts = [node, version, platform, arch];
    if (parts.every((part) => typeof part === "string" && PART.test(part)))
      return `${node}-${version}-${platform}/${arch}`;
  } catch {
    // An unknown runtime is reported as undefined.
  }
}

// Hook variables such as GIT_DIR or GIT_INDEX_FILE must not redirect the disposable checkout, and a
// background run must never look like a push.
function cleanEnv(env) {
  return Object.fromEntries(
    Object.entries(env).filter(
      ([key, value]) =>
        value !== undefined && !key.startsWith("GIT_") && key !== "QUALITY_HOOK" && !key.startsWith("QUALITY_PUSH_"),
    ),
  );
}

// Optional locks off: `git status` must not refresh the original index.
const git = (cwd, env, ...args) =>
  execFileSync("git", args, {
    cwd,
    env: { ...env, GIT_OPTIONAL_LOCKS: "0", GIT_TERMINAL_PROMPT: "0" },
    encoding: "utf8",
    stdio: ["ignore", "pipe", "ignore"],
    maxBuffer: 32 * 1024 * 1024,
  }).trim();

// State lives in the Git common directory, so every worktree of a repository shares one lock.
function locate(cwd, env, directory) {
  const root = git(cwd, env, "rev-parse", "--show-toplevel");
  const common = git(cwd, env, "rev-parse", "--path-format=absolute", "--git-common-dir");
  const gitDir = git(cwd, env, "rev-parse", "--path-format=absolute", "--git-dir");
  const dir = directory ? resolve(cwd, directory) : join(common, "quality", "background");
  return {
    root,
    gitDir,
    dir,
    lock: join(dir, "lock"),
    push: join(dir, "pushes"),
    status: join(dir, "status.json"),
    log: join(dir, "validation.log"),
  };
}

function readJson(file) {
  try {
    const value = JSON.parse(readFileSync(file, "utf8"));
    if (value && typeof value === "object" && !Array.isArray(value)) return { ...value };
  } catch {
    // Missing or malformed state counts as absent.
  }
}

function writeJson(file, value) {
  const temporary = `${file}.${process.pid}.${randomBytes(4).toString("hex")}.tmp`;
  writeFileSync(temporary, JSON.stringify(value));
  renameSync(temporary, file);
}

function alive(pid) {
  if (!Number.isSafeInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error.code === "EPERM";
  }
}

function pushing(folder) {
  try {
    return readdirSync(folder).some((name) => {
      if (!/^\d+-[a-f0-9]{16}$/.test(name)) return false;
      if (alive(Number(name.split("-")[0]))) return true;
      rmSync(join(folder, name), { force: true });
      return false;
    });
  } catch (error) {
    return error.code !== "ENOENT";
  }
}

// One exclusive lock per repository. A record whose process has exited is stale and replaced once.
// An unreadable record may be mid-write, so it counts as held.
function acquire(file, record, retried = false) {
  try {
    const descriptor = openSync(file, "wx");
    try {
      writeFileSync(descriptor, JSON.stringify(record));
    } finally {
      closeSync(descriptor);
    }
    return true;
  } catch (error) {
    if (error.code !== "EEXIST") throw error;
    if (retried) return false;
  }
  const held = readJson(file);
  if (!held || alive(held.pid)) return false;
  const moved = `${file}.${record.token}.stale`;
  try {
    renameSync(file, moved);
  } catch {
    return false;
  }
  // Another contender may have replaced the stale record first. Put a live record back.
  if (readJson(moved)?.token !== held.token) {
    try {
      linkSync(moved, file);
    } catch {
      // Someone else holds the lock now.
    }
    rmSync(moved, { force: true });
    return false;
  }
  rmSync(moved, { force: true });
  return acquire(file, record, true);
}

function release(file, token) {
  try {
    if (readJson(file)?.token === token) rmSync(file, { force: true });
  } catch {
    // A missing lock needs no release.
  }
}

const OPT_IN = "QUALITY_BACKGROUND_VALIDATION";

// Starts one background validation of HEAD and returns at once. Nothing starts unless the user opted
// in with QUALITY_BACKGROUND_VALIDATION=1, outside CI, with a clean committed tree, no Git operation
// or push in progress and no other validation running for the repository.
export function startValidation({
  cwd,
  command,
  args = [],
  prepare,
  directory,
  env = process.env,
  cacheDir,
  timeout = 30 * 60 * 1000,
  log = (message) => process.stderr.write(`${message}\n`),
}) {
  const strings = (list) => Array.isArray(list) && list.every((item) => typeof item === "string");
  if (typeof command !== "string" || !command || !strings(args))
    throw new Error("Invalid background validation command");
  if (prepare !== undefined && (!strings(prepare) || !prepare.length || !prepare[0]))
    throw new Error("Invalid background validation prepare command");
  if (!Number.isSafeInteger(timeout) || timeout <= 0) throw new Error("Invalid background validation timeout");
  if (env[OPT_IN] !== "1") return { started: false, reason: `${OPT_IN} is not 1` };
  const skip = (reason) => {
    try {
      log(`Background validation skipped: ${reason}`);
    } catch {
      // Logging is informational.
    }
    return { started: false, reason };
  };
  if (env.CI || env.GITHUB_ACTIONS) return skip("running in CI");
  if (env.QUALITY_BACKGROUND_CHILD) return skip("already inside a background validation");
  const clean = cleanEnv(env);
  let where;
  let head;
  try {
    where = locate(cwd, clean, directory);
    head = git(cwd, clean, "rev-parse", "--verify", "HEAD");
    if (IN_PROGRESS.some((name) => existsSync(join(where.gitDir, name))))
      return skip("a rebase, merge or other Git operation is in progress");
    if (git(cwd, clean, "status", "--porcelain=v1", "--untracked-files=all", "--ignore-submodules=none"))
      return skip("the working tree has uncommitted or untracked files");
    if (
      git(cwd, clean, "ls-files", "-v", "-z", "--", ":/")
        .split("\0")
        .some((entry) => entry && !entry.startsWith("H "))
    )
      return skip("index flags can hide edits to tracked files");
  } catch {
    return skip("the checkout could not be verified");
  }
  const cache = cacheDir ?? env.TURBO_CACHE_DIR;
  const job = {
    token: randomBytes(16).toString("hex"),
    head,
    root: where.root,
    command,
    args,
    prepare,
    timeout,
    cacheDir: cache ? resolve(where.root, cache) : undefined,
    lock: where.lock,
    push: where.push,
    status: where.status,
  };
  let acquired = false;
  try {
    mkdirSync(where.dir, { recursive: true });
    if (pushing(where.push)) return skip("a push is in progress");
    acquired = acquire(where.lock, { token: job.token, pid: process.pid, head });
    if (!acquired) return skip("another background validation is running for this repository");
    const file = join(where.dir, `job-${job.token}.json`);
    writeJson(file, job);
    const output = openSync(where.log, "w", 0o600);
    let child;
    try {
      child = spawn(process.execPath, [SELF, WORKER, file], {
        cwd: where.dir,
        detached: true,
        stdio: ["ignore", output, output],
        env: { ...clean, QUALITY_BACKGROUND_CHILD: "1" },
        windowsHide: true,
      });
    } finally {
      closeSync(output);
    }
    child.on("error", () => release(where.lock, job.token));
    if (!child.pid) throw new Error("The background validation did not start");
    child.unref();
    writeJson(where.lock, { token: job.token, pid: child.pid, head });
    try {
      log(`Background validation started for ${head.slice(0, 12)}; log: ${where.log}`);
    } catch {
      // Logging is informational.
    }
    return { started: true, pid: child.pid, head, log: where.log, status: where.status };
  } catch {
    if (acquired) release(where.lock, job.token);
    return skip("the background validation could not start");
  }
}

// Call at the start of a pre-push check and release when it ends. A running background validation
// stops within a moment, and none starts while the push runs. Never throws.
export function beginPush({ cwd, directory, env = process.env, owner = process.pid }) {
  try {
    const where = locate(cwd, cleanEnv(env), directory);
    if (owner === process.pid && env[OPT_IN] !== "1" && !existsSync(where.lock)) return () => undefined;
    mkdirSync(where.dir, { recursive: true });
    const token = randomBytes(8).toString("hex");
    if (!alive(owner)) return () => undefined;
    mkdirSync(where.push, { recursive: true });
    const marker = join(where.push, `${owner}-${token}`);
    writeJson(marker, { pid: owner, token });
    return () => release(marker, token);
  } catch {
    return () => undefined;
  }
}

// The last finished background validation of the current HEAD, for logs only. It never vouches that
// anything passed: reuse must still come from verified evidence such as the Turbo cache.
export function lastValidation({ cwd, directory, env = process.env }) {
  try {
    const clean = cleanEnv(env);
    const where = locate(cwd, clean, directory);
    const status = readJson(where.status);
    if (
      status?.version === 1 &&
      FINAL.has(status.state) &&
      Number.isSafeInteger(status.finished) &&
      status.head === git(cwd, clean, "rev-parse", "--verify", "HEAD")
    )
      return status;
  } catch {
    // No status is available.
  }
}

// Windows variables are case-insensitive, but a copied environment keeps each key's spelling.
function variable(env, name) {
  const key = Object.keys(env).find((candidate) => candidate.toUpperCase() === name);
  return key === undefined ? undefined : env[key];
}

// Shell-free spawn cannot start Windows command shims such as pnpm.cmd, and it never searches
// PATHEXT. Resolve the executable like Windows does and run a .cmd or .bat file through cmd.exe
// with every argument quoted. Characters that cmd.exe or the shim would still expand inside quotes
// are refused instead of escaped, so no argument can change the command line.
export function launchCommand(
  [command, ...args],
  { platform = process.platform, env = process.env, cwd = process.cwd(), exists = existsSync } = {},
) {
  if (platform !== "win32") return { file: command, args, verbatim: false };
  const pathExtensions = (variable(env, "PATHEXT") ?? ".COM;.EXE;.BAT;.CMD").split(";").filter(Boolean);
  const extensions = win32.extname(command) ? [""] : pathExtensions.map((ext) => ext.toLowerCase());
  const folders = /[\\/]/u.test(command)
    ? [win32.dirname(win32.resolve(cwd, command))]
    : (variable(env, "PATH") ?? "").split(";").filter(Boolean);
  const name = win32.basename(command);
  let found;
  for (const folder of folders) {
    found = extensions.map((extension) => win32.join(folder, name + extension)).find((file) => exists(file));
    if (found) break;
  }
  if (!found) return { file: command, args, verbatim: false };
  if (!/\.(?:cmd|bat)$/iu.test(found)) return { file: found, args, verbatim: false };
  const quote = (value) => {
    if (/["%!\r\n\0]/u.test(value))
      throw new Error('Windows command shims cannot safely receive ", %, !, line breaks or NUL');
    // Backslashes before the closing quote are doubled so they stay literal.
    return `"${value.replace(/(\\+)$/u, "$1$1")}"`;
  };
  const line = [found, ...args].map(quote).join(" ");
  // /d skips AutoRun, /v:off keeps ! literal and /s strips only the outer quotes.
  const shell = variable(env, "COMSPEC") ?? "cmd.exe";
  return { file: shell, args: ["/d", "/s", "/v:off", "/c", `"${line}"`], verbatim: true };
}

const GRACE = 5000;

// A process group exists while any member does, including descendants that outlive the leader.
function groupAlive(pid) {
  try {
    process.kill(-pid, 0);
    return true;
  } catch (error) {
    return error.code === "EPERM";
  }
}

// The leader can exit before a worker. Hold the lock while the group shuts down,
// and never leave a delayed signal scheduled after the group has gone away.
async function terminate(child) {
  if (process.platform === "win32") {
    // A command shim adds a shell between the worker and the actual tool.
    try {
      const killer = join(variable(process.env, "SYSTEMROOT"), "System32", "taskkill.exe");
      execFileSync(killer, ["/PID", String(child.pid), "/T", "/F"], {
        stdio: "ignore",
        windowsHide: true,
        timeout: GRACE,
      });
    } catch {
      child.kill("SIGTERM");
    }
    return;
  }
  const signalGroup = (signal) => {
    try {
      process.kill(-child.pid, signal);
    } catch (error) {
      if (error.code !== "ESRCH") child.kill(signal);
    }
  };
  const waitForExit = async (deadline) => {
    if (!groupAlive(child.pid)) return true;
    if (Date.now() >= deadline) return false;
    await sleep(50);
    return waitForExit(deadline);
  };
  signalGroup("SIGTERM");
  if (await waitForExit(Date.now() + GRACE)) return;
  signalGroup("SIGKILL");
  if (!(await waitForExit(Date.now() + GRACE)))
    process.stderr.write("Background validation process group did not stop after SIGKILL\n");
}

function run(argv, options, track) {
  return new Promise((done) => {
    let child;
    try {
      const { file, args, verbatim } = launchCommand(argv, { env: options.env, cwd: options.cwd });
      child = spawn(file, args, {
        ...options,
        stdio: ["ignore", "inherit", "inherit"],
        detached: process.platform !== "win32",
        windowsHide: true,
        windowsVerbatimArguments: verbatim,
      });
    } catch {
      process.stderr.write("Could not start the background validation step\n");
      done({ code: 127, signal: null });
      return;
    }
    track(child);
    child.on("error", () => done({ code: 127, signal: null }));
    child.on("exit", (code, signal) => done({ code, signal }));
  });
}

async function work(file) {
  const job = readJson(file);
  if (
    !job ||
    !/^[a-f0-9]{32}$/.test(job.token) ||
    basename(file) !== `job-${job.token}.json` ||
    readJson(job.lock)?.token !== job.token
  )
    return;
  rmSync(file, { force: true });
  try {
    setPriority(19);
  } catch {
    // Priority is best effort.
  }
  const started = Date.now();
  const record = (phase, extra) =>
    writeJson(job.status, { version: 1, state: phase, head: job.head, started, ...extra });
  record("running", { pid: process.pid });
  let child;
  let stopping;
  let reason;
  let checkout;
  const stop = (why) => {
    reason ??= why;
    if (child?.pid && child.exitCode === null && child.signalCode === null) stopping ??= terminate(child);
  };
  const interrupted = () => {
    if (pushing(job.push)) stop("cancelled");
    else if (readJson(job.lock)?.token !== job.token) stop("cancelled");
    return reason;
  };
  const watch = setInterval(interrupted, 250);
  const limit = setTimeout(() => stop("timeout"), job.timeout);
  for (const signal of ["SIGTERM", "SIGINT", "SIGHUP"]) process.on(signal, () => stop("cancelled"));
  let result = { code: null, signal: null };
  try {
    if (!interrupted()) {
      checkout = mkdtempSync(join(tmpdir(), "quality-validation-"));
      const options = { cwd: checkout, stdio: ["ignore", "pipe", "inherit"], encoding: "utf8" };
      const local = (...params) => execFileSync("git", params, options).trim();
      local("clone", "--quiet", "--shared", "--no-checkout", job.root, checkout);
      local("checkout", "--quiet", "--detach", job.head);
      if (local("rev-parse", "HEAD") !== job.head) throw new Error("The disposable checkout has another HEAD");
      const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("TURBO_")));
      env.TURBO_CACHE = "local:rw";
      if (job.cacheDir) env.TURBO_CACHE_DIR = job.cacheDir;
      const steps = job.prepare ? [job.prepare, [job.command, ...job.args]] : [[job.command, ...job.args]];
      const next = async (index) => {
        if (index >= steps.length || interrupted()) return;
        result = await run(steps[index], { cwd: checkout, env }, (spawned) => {
          child = spawned;
        });
        child = undefined;
        if (result.code === 0) await next(index + 1);
      };
      await next(0);
    }
  } catch {
    reason ??= "error";
  }
  clearInterval(watch);
  clearTimeout(limit);
  await stopping;
  try {
    if (checkout) rmSync(checkout, { recursive: true, force: true, maxRetries: 3 });
  } catch {
    reason ??= "error";
    process.stderr.write(`Could not remove temporary checkout ${checkout}\n`);
  }
  const state = reason ?? (result.code === 0 ? "passed" : "failed");
  record(state, { finished: Date.now(), exit: result.code, signal: result.signal });
  process.stdout.write(`[quality] background validation ${state} for ${job.head.slice(0, 12)}\n`);
  release(job.lock, job.token);
  process.exit(0);
}

if (process.argv[2] === WORKER && process.argv[3]) {
  let main = false;
  try {
    main = realpathSync(process.argv[1]) === realpathSync(SELF);
  } catch {
    // Not launched as the worker.
  }
  if (main) await work(process.argv[3]);
}
