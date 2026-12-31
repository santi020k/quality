import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, dirname, join } from "node:path";
import test from "node:test";

const workflowPath = ".github/workflows/reusable-pnpm-ci.yml";
const contractPath = "docs/pawl-policy-protection.md";

// Hooks and CI export GIT_DIR and GitHub variables; neither may leak into the fixtures.
const environment = Object.fromEntries(
  Object.entries(process.env).filter(([name]) => !/^(GIT_|GITHUB_|PAWL_|FAKE_)/.test(name) && name !== "RUNNER_TEMP"),
);

function protectionStep() {
  const workflow = readFileSync(workflowPath, "utf8");
  const steps = workflow.split(/(?=^ {6}- name: )/m);
  const step = steps.find((part) => part.startsWith("      - name: Protect the Pawl policy\n"));
  assert.ok(step, "Missing the Pawl policy protection step");
  const script = step.split("        run: |\n")[1];
  assert.ok(script, "Missing shell script");
  return { workflow, step, script };
}

const pawl2Lockfile = "lockfileVersion: '9.0'\npackages:\n  '@santi020k/pawl@2.0.0':\n    resolution: {}\n";
const pawl1Lockfile = "lockfileVersion: '9.0'\npackages:\n  '@santi020k/pawl@1.2.0':\n    resolution: {}\n";
const pawlManifest = JSON.stringify({ devDependencies: { "@santi020k/pawl": "2.0.0" } });
const pawlFiles = {
  "package.json": pawlManifest,
  "pnpm-lock.yaml": pawl2Lockfile,
  "pawl.config.json": '{ "extends": ["@santi020k/pawl-policy"] }\n',
};

/** A repository with a base commit and a head commit. A null file is removed at the head. */
function fixture(t, { base = pawlFiles, head = { "pawl.config.json": "{}\n" } } = {}) {
  const directory = mkdtempSync(join(tmpdir(), "pawl-protection-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const root = join(directory, "repository");
  const bin = join(directory, "bin");
  mkdirSync(root);
  mkdirSync(bin);
  const git = (...args) => {
    const result = spawnSync("git", ["-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main", ...args], {
      cwd: root,
      env: {
        ...environment,
        HOME: directory,
        GIT_CONFIG_NOSYSTEM: "1",
        GIT_AUTHOR_NAME: "Fixture",
        GIT_AUTHOR_EMAIL: "fixture@example.com",
        GIT_COMMITTER_NAME: "Fixture",
        GIT_COMMITTER_EMAIL: "fixture@example.com",
      },
      encoding: "utf8",
    });
    assert.equal(result.status, 0, result.stderr);
    return result.stdout.trim();
  };
  const write = (files) => {
    for (const [name, contents] of Object.entries(files)) {
      const path = join(root, name);
      if (contents === null) {
        rmSync(path, { force: true });
      } else {
        mkdirSync(dirname(path), { recursive: true });
        writeFileSync(path, contents);
      }
    }
    git("add", "--all");
    git("commit", "--allow-empty", "--quiet", "--message", "fixture");
    return git("rev-parse", "HEAD");
  };
  git("init", "--quiet");
  const baseSha = write(base);
  const headSha = write(head);
  writeFileSync(
    join(bin, "pnpm"),
    [
      "#!/bin/sh",
      '[ "$1 $2 $3" = "--silent exec pawl" ] || exit 97',
      "shift 3",
      'printf "%s\\n" "$*" >> "$FAKE_PAWL_LOG"',
      'if [ "$1" = "--version" ]; then echo "$FAKE_PAWL_VERSION"; exit 0; fi',
      'case " $* " in',
      '  *" --protect-policy "*) printf "%s" "$FAKE_PAWL_REPORT"; exit "$FAKE_PROTECT_STATUS" ;;',
      "esac",
      'exit "$FAKE_FULL_STATUS"',
      "",
    ].join("\n"),
    { mode: 0o755 },
  );
  return { directory, root, bin, base: baseSha, head: headSha, git };
}

function report(repository, findings = []) {
  return {
    reportVersion: 1,
    findings,
    baselined: 0,
    setup: [],
    engines: ["biome"],
    commands: [],
    hasBaseline: false,
    canShrinkBaseline: false,
    nothingToCheck: false,
    policyComparedWith: repository.base,
  };
}

function reviewEvent(repository, overrides = {}) {
  const {
    reviewer = { login: "reviewer", id: 2, type: "User" },
    association = "MEMBER",
    state = "approved",
    commit = repository.head,
    action = "submitted",
  } = overrides;
  return {
    action,
    repository: { full_name: "example/app" },
    review: {
      id: 9,
      state,
      user: reviewer,
      author_association: association,
      commit_id: commit,
      submitted_at: "2026-12-31T00:00:00Z",
      html_url: "https://github.example/example/app/pull/1#pullrequestreview-9",
    },
    pull_request: {
      number: 1,
      user: { login: "author", id: 1, type: "User" },
      base: { sha: repository.base },
      head: { sha: repository.head },
    },
  };
}

function run(repository, options = {}) {
  const { script } = protectionStep();
  const runnerTemp = join(repository.directory, "runner-temp");
  const log = join(repository.directory, "pawl.log");
  const event = join(repository.directory, "event.json");
  mkdirSync(runnerTemp, { recursive: true });
  writeFileSync(log, "");
  writeFileSync(event, JSON.stringify(options.event ?? {}));
  const result = spawnSync("bash", ["--noprofile", "--norc", "-e", "-o", "pipefail", "-c", script], {
    cwd: options.cwd ?? repository.root,
    env: {
      ...environment,
      HOME: repository.directory,
      PATH: `${repository.bin}${delimiter}${process.env.PATH}`,
      GITHUB_EVENT_NAME: options.eventName ?? "pull_request",
      GITHUB_EVENT_PATH: event,
      RUNNER_TEMP: runnerTemp,
      PAWL_PROTECTION: options.protection ?? "auto",
      PAWL_BASE_SHA: options.base ?? repository.base,
      PAWL_HEAD_SHA: options.head ?? repository.head,
      PAWL_LOCKFILE: "pnpm-lock.yaml",
      FAKE_PAWL_LOG: log,
      FAKE_PAWL_VERSION: options.version ?? "pawl 2.0.0",
      FAKE_PAWL_REPORT: options.report ?? JSON.stringify(report(repository)),
      FAKE_PROTECT_STATUS: String(options.protectStatus ?? 0),
      FAKE_FULL_STATUS: String(options.fullStatus ?? 0),
    },
    encoding: "utf8",
  });
  return {
    status: result.status,
    stdout: result.stdout,
    stderr: result.stderr,
    calls: readFileSync(log, "utf8").split("\n").filter(Boolean),
  };
}

test("pull requests run the full Pawl check and the base comparison before the revision is validated", (t) => {
  const { workflow, step } = protectionStep();
  assert.match(step, /if: github\.event_name == 'pull_request' \|\| github\.event_name == 'pull_request_review'\n/);
  assert.ok(step.includes("github.event.pull_request.base.sha"));
  assert.ok(step.includes("github.event.pull_request.head.sha"));
  assert.ok(step.includes("inputs.pawl-policy-protection"));
  assert.match(workflow, /^ {6}pawl-policy-protection:\n {8}description: .+\n {8}default: auto\n {8}type: string$/m);
  const command = workflow.indexOf("- name: Run repository command");
  const protection = workflow.indexOf("- name: Protect the Pawl policy");
  const validated = workflow.indexOf("- name: Record the validated revision");
  assert.ok(command < protection && protection < validated);
  // The step is never skipped by a pull request input, and never trusts a commit trailer.
  assert.doesNotMatch(step, /continue-on-error|inputs\.command|git log|interpret-trailers/);

  const repository = fixture(t);
  const result = run(repository);
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.deepEqual(result.calls, [
    "--version",
    "check --ci",
    `check --ci --format json --since ${repository.base} --protect-policy`,
  ]);
});

test("missing base revisions and history fail before Pawl runs", (t) => {
  const repository = fixture(t);
  for (const [base, message] of [
    ["", /names no base revision/],
    ["main", /names no base revision/],
    ["0".repeat(40), /is not in the checkout/],
  ]) {
    const result = run(repository, { base });
    assert.equal(result.status, 1, base);
    assert.match(result.stdout, message);
    assert.deepEqual(result.calls, []);
  }

  const shallow = join(repository.directory, "shallow");
  repository.git("clone", "--quiet", "--depth", "1", `file://${repository.root}`, shallow);
  const result = run(repository, { cwd: shallow });
  assert.equal(result.status, 1);
  assert.match(result.stdout, /The checkout is shallow\. Set fetch-depth: 0/);
  assert.deepEqual(result.calls, []);

  const invalid = run(repository, { protection: "off" });
  assert.equal(invalid.status, 1);
  assert.match(invalid.stdout, /must be auto or required/);
});

function finding(engineRule) {
  return {
    file: "pawl.config.json",
    line: 1,
    column: 1,
    severity: "error",
    engine: "pawl",
    engineRule,
    rule: `pawl/${engineRule}`,
    message: "Review this change.",
    fixable: false,
  };
}

test("only an independent approval of the exact revision can allow policy or baseline changes", (t) => {
  const repository = fixture(t);
  const changes = [finding("no-weaker-policy"), finding("no-baseline-growth")];
  const comparison = { report: JSON.stringify(report(repository, changes)), protectStatus: 1 };
  const approved = { ...comparison, eventName: "pull_request_review", event: reviewEvent(repository) };
  const accepted = run(repository, approved);
  assert.equal(accepted.status, 0, accepted.stdout + accepted.stderr);
  assert.match(accepted.stdout, /reviewer approved the comparison in review 9/);
  for (const overrides of [
    { reviewer: { login: "author", id: 1, type: "User" } },
    { reviewer: { login: "bot", id: 3, type: "Bot" } },
    { association: "CONTRIBUTOR" },
    { state: "commented" },
    { action: "edited" },
    { commit: repository.base },
  ]) {
    const result = run(repository, { ...approved, event: reviewEvent(repository, overrides) });
    assert.equal(result.status, 1, JSON.stringify(overrides));
    assert.match(result.stdout, /independent owner/);
  }
  for (const patch of [
    { head: "f".repeat(40) },
    { eventName: "pull_request" },
    { fullStatus: 1 },
    { protectStatus: 2 },
    { protectStatus: 0 },
    { report: "invalid" },
    { report: JSON.stringify({ ...report(repository), policyComparedWith: repository.head }), protectStatus: 0 },
    { report: JSON.stringify({ ...report(repository), policyComparedWith: undefined }), protectStatus: 0 },
    { report: JSON.stringify({ ...report(repository, changes), setup: [{ message: "missing engine" }] }) },
    { report: JSON.stringify(report(repository, [...changes, finding("no-weaker-tests")])) },
    { report: JSON.stringify(report(repository, [...changes, finding("no-unjustified-exception")])) },
    {
      report: JSON.stringify({
        ...report(repository, [...changes, { ...finding("code"), severity: "warn" }]),
        maxWarnings: 0,
      }),
    },
  ]) {
    const result = run(repository, { ...approved, ...patch });
    assert.equal(result.status, 1, JSON.stringify(patch));
  }
});

test("Pawl 1 keeps passing with a warning, but a pull request cannot drop protection", (t) => {
  const pawl1 = fixture(t, { base: { ...pawlFiles, "pnpm-lock.yaml": pawl1Lockfile } });
  const warned = run(pawl1, { version: "1.2.0" });
  assert.equal(warned.status, 0, warned.stdout);
  assert.match(warned.stdout, /::warning title=Pawl policy protection::Pawl 1\.2\.0 cannot compare its policy/);
  assert.deepEqual(warned.calls, ["--version", "check --help"]);
  const required = run(pawl1, { version: "1.2.0", protection: "required" });
  assert.equal(required.status, 1);
  assert.match(required.stdout, /required, but Pawl 1\.2\.0 cannot protect its policy/);

  const downgraded = run(fixture(t), { version: "pawl 1.2.0" });
  assert.equal(downgraded.status, 1);
  assert.match(downgraded.stdout, /base revision installs Pawl 2 or later/);

  const removed = fixture(t, {
    head: { "package.json": "{}", "pawl.config.json": null, "pnpm-lock.yaml": "lockfileVersion: '9.0'\n" },
  });
  const dropped = run(removed);
  assert.equal(dropped.status, 1);
  assert.match(dropped.stdout, /stops using Pawl/);
  assert.deepEqual(dropped.calls, []);

  const unused = fixture(t, { base: { "package.json": "{}" }, head: { "README.md": "App\n" } });
  const skipped = run(unused);
  assert.equal(skipped.status, 0);
  assert.match(skipped.stdout, /does not use Pawl/);
  assert.equal(run(unused, { protection: "required" }).status, 1);

  const invalidVersion = run(fixture(t), { version: "command not found" });
  assert.equal(invalidVersion.status, 1);
  assert.match(invalidVersion.stdout, /pawl --version printed no release/);
});

test("the contract that Pawl 2 must meet is documented next to the workflow", () => {
  const contract = readFileSync(contractPath, "utf8");
  for (const term of [
    "--since <base> --protect-policy",
    "policyComparedWith",
    "reportVersion",
    "no-weaker-policy",
    "trailer",
  ]) {
    assert.ok(contract.includes(term), term);
  }
});
