import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, globSync, readFileSync } from "node:fs";
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { delimiter, dirname, join, matchesGlob, relative, resolve, sep } from "node:path";
import test from "node:test";
import { parse } from "yaml";
import { gate, loadConfig, plan, pullRequestContext } from "../crates/quality-cli/templates/incremental-ci.mjs";
import { rustTasks } from "./check-rust.mjs";
import { fullPlan } from "./full-impact-plan.mjs";

const repository = resolve(import.meta.dirname, "..");
const read = (path) => readFileSync(resolve(repository, path), "utf8");
const { scripts } = JSON.parse(read("package.json"));
const impact = JSON.parse(read("quality-impact.json"));
const commands = Object.values(impact.nodes).map((node) => [node.command, ...node.args].join(" "));

test("release and pre-push gates stay full", () => {
  assert.equal(scripts["pre-push"], "pnpm run ci --full");
  assert.equal(scripts.ci, `${scripts.quality} impact run`);
  assert.equal(ciRaw.impact, "quality-impact.json");
  // Check the commands Quality will execute after resolving presets and compact YAML.
  const policy = spawnSync(
    process.execPath,
    [resolve(repository, "crates/quality-cli/quality.mjs"), "config", "show", "--format", "json"],
    { cwd: repository, encoding: "utf8" },
  );
  assert.equal(policy.status, 0, policy.stderr);
  const steps = JSON.parse(policy.stdout).config.hooks["pre-push"].steps;
  const hookCommands = steps.map(({ command, args }) => [command, ...(args ?? [])].join(" "));
  const browser = hookCommands.indexOf("pnpm --filter @quality/site exec playwright install chromium");
  assert.ok(browser >= 0 && browser < hookCommands.indexOf("env CI=true pnpm run pre-push"));
  assert.ok(hookCommands.includes(`${scripts.quality} stack check`));
  assert.ok(hookCommands.some((command) => command.includes(`${scripts.quality} release check`)));
  assert.doesNotMatch(scripts.validate, /impact/);
  // check:action-dist owns the fresh bundle and comparison, including on a warm Turbo cache.
  const workspaceBuild = `${scripts.build} --filter='!@quality/action'`;
  // Release validation is `pnpm validate` minus the release build of the CLI, which the Linux
  // native release build compiles instead. Every other step stays, in the same order.
  const local = scripts.validate.split(" && ");
  const release = scripts["validate:release"].split(" && ");
  const cliBuild = local.indexOf(workspaceBuild);
  assert.ok(cliBuild >= 0);
  assert.deepEqual(release, local.with(cliBuild, `${workspaceBuild} --filter='!@quality/cli'`));
  assert.equal(scripts.build, "turbo run build");
  const workflow = read(".github/workflows/release.yml");
  assert.match(workflow, /^ {8}run: pnpm run validate:release\n {8}env:\n {10}QUALITY_CHECK_FAIL_FAST: "true"\n/m);
  assert.doesNotMatch(workflow, /run: pnpm (?:run )?validate\n/);
});

test("Quality adopts its own in-development CLI and migration audit", () => {
  // `pnpm quality` is this checkout's CLI, never a global install or a published package.
  assert.equal(scripts.quality, "cargo run --locked --quiet --package quality --");
  assert.equal(scripts["migrate:check"], "cargo run --locked --quiet --package quality -- migrate --dry-run");
  assert.doesNotMatch(scripts["migrate:check"], /--write|\bfix\b/);
  // Local validation and the CI version contracts job share this audit.
  assert.match(scripts["check:versions"], / && pnpm run migrate:check$/);
  assert.ok(commands.includes("pnpm run check:versions"));
  const devDependencies = JSON.parse(read("package.json")).devDependencies ?? {};
  assert.equal(devDependencies["@santi020k/quality"], undefined);
  assert.equal(devDependencies["@quality/cli"], "workspace:*");
  const cli = JSON.parse(read("crates/quality-cli/package.json"));
  const version = spawnSync(
    process.execPath,
    [resolve(repository, "crates/quality-cli", cli.bin.quality), "--version"],
    {
      cwd: repository,
      encoding: "utf8",
    },
  );
  assert.equal(version.status, 0, version.stderr);
  assert.equal(version.stdout.trim(), `quality ${cli.version}`);
});

test("the daily check keeps all required analyzers and runs each workspace gate once", () => {
  const checkPlan = (script) => {
    const [node, ...args] = scripts[script].split(" ");
    assert.equal(node, "node");
    const result = spawnSync(process.execPath, [...args, "--full", "--dry-run", "--format", "json"], {
      cwd: repository,
      encoding: "utf8",
    });
    assert.equal(result.status, 0, result.stderr);
    return JSON.parse(result.stdout).checks;
  };
  const daily = checkPlan("check");
  const analyzers = checkPlan("check:analyzers");
  assert.deepEqual(analyzers.map(({ id }) => id).sort(), [
    "action-typecheck",
    "actionlint",
    "astro-check@apps/site",
    "astro-doctor",
    "auto-release",
    "auto-stack",
    "cargo-clippy",
    "cargo-fmt",
    "pawl",
    "santi-og@apps/site",
    "tilde",
  ]);
  assert.ok(daily.every((check) => check.required));
  assert.deepEqual(
    daily.filter((check) => analyzers.some(({ id }) => id === check.id)),
    analyzers,
  );
  assert.deepEqual(
    daily
      .filter((check) => !analyzers.some(({ id }) => id === check.id))
      .map(({ command, args }) => [command, ...args].join(" "))
      .sort(),
    [
      "pnpm run build",
      "pnpm run check:rust-security",
      "pnpm run check:security",
      "pnpm run check:versions",
      "pnpm run test",
      "pnpm run test:site",
    ],
  );
  assert.deepEqual(daily.find(({ id }) => id === "auto-browser").depends_on, ["auto-build"]);
  assert.deepEqual(impact.nodes.analyzers.args, ["run", "check:analyzers"]);
});

test("the complete impact graph covers every part of the validation gate", () => {
  const workspaces = ["apps/site", "crates/quality-cli", "packages/action"].map(
    (path) => JSON.parse(read(`${path}/package.json`)).name,
  );
  for (const name of workspaces) {
    if (name === "@quality/cli") {
      assert.ok(commands.includes("node scripts/check-rust.mjs"));
      assert.deepEqual(rustTasks({}), ["run", "check", "test", "build", "--filter=@quality/cli"]);
      continue;
    }
    const tasks = name === "@quality/action" ? "check test" : "check test build";
    assert.ok(commands.includes(`pnpm exec turbo run ${tasks} --filter=${name}`), name);
  }
  // Turbo's test and filtered build run in the workspace nodes above.
  const parts = scripts.validate.split(" && ").map((part) => part.replace(/^pnpm run /, ""));
  for (const part of parts.filter((name) => !["test", `${scripts.build} --filter='!@quality/action'`].includes(name))) {
    assert.ok(commands.includes(`pnpm run ${part}`), part);
  }
  assert.equal(scripts.test, "turbo run test && pnpm playground:verify");
  assert.ok(commands.includes("pnpm run playground:verify"));
  assert.ok(commands.includes("pnpm test:site"));
  assert.deepEqual(impact.nodes["site-browser"].depends_on, ["site-build"]);
  assert.ok(impact.nodes["site-build"].outputs.includes("apps/site/.astro-dist/index.html"));
});

test("only hosted PRs leave optimized compilation to the release and local gates", () => {
  const pr = { GITHUB_ACTIONS: "true", GITHUB_EVENT_NAME: "pull_request" };
  assert.deepEqual(rustTasks(pr), ["run", "check", "test", "--filter=@quality/cli"]);
  for (const event of ["workflow_dispatch", "push"]) {
    assert.deepEqual(rustTasks({ ...pr, GITHUB_EVENT_NAME: event }), rustTasks({}));
  }
  assert.deepEqual(rustTasks({ GITHUB_EVENT_NAME: "pull_request" }), rustTasks({}));
  assert.ok(impact.nodes.rust.inputs.includes("scripts/check-rust.mjs"));
});

test("duplicate title events need identical successful evidence", () => {
  const workflow = parse(read(".github/workflows/pr-title.yml"));
  const title = workflow.jobs.title;
  assert.equal(title.name, "Lint PR title");
  assert.ok(workflow.on.pull_request.types.includes("synchronize"));
  assert.ok(workflow.concurrency["cancel-in-progress"].includes("github.event.changes.title"));
  const [previous, ...validation] = title.steps;
  assert.equal(previous.env.PROOF, workflow["run-name"]);
  for (const key of ["number", "base.sha", "title", "labels"])
    assert.ok(previous.env.PROOF.includes(`pull_request.${key}`));
  for (const step of validation) assert.ok(step.if.includes("steps.previous.outputs.passed != 'true'"));
  const run = {
    event: "pull_request",
    conclusion: "success",
    head_sha: head,
    head_repository: { full_name: "owner/repo" },
    display_title: 'PR 1 at base · "fix: title"',
  };
  const script = `gh() { cat; }
GITHUB_OUTPUT=$(mktemp)
trap 'rm -f "$GITHUB_OUTPUT"' EXIT
${previous.run}
cat "$GITHUB_OUTPUT"`;
  const check = (overrides) => {
    const result = spawnSync("bash", ["-eo", "pipefail", "-c", script], {
      input: JSON.stringify({ workflow_runs: [{ ...run, ...overrides }] }),
      encoding: "utf8",
      env: {
        PATH: process.env.PATH,
        GITHUB_REPOSITORY: "owner/repo",
        HEAD_SHA: head,
        HEAD_REPO: "owner/repo",
        PROOF: run.display_title,
        GITHUB_STEP_SUMMARY: "/dev/null",
      },
    });
    assert.equal(result.status, 0, result.stderr);
    return result.stdout;
  };
  assert.equal(check({}), "passed=true\n");
  for (const change of [
    { event: "workflow_dispatch" },
    { conclusion: "failure" },
    { head_sha: "other" },
    { head_repository: null },
    { display_title: "PR Title" },
    { display_title: `${run.display_title}x` },
  ])
    assert.equal(check(change), "");
});

test("only action-dist builds the Action and verifies its committed output", () => {
  for (const validation of [scripts.validate, scripts["validate:release"]]) {
    const builds = validation.split(" && ").filter((step) => /\bbuild\b|action-dist/.test(step));
    assert.equal(builds.length, 2);
    assert.ok(builds[0].includes("--filter='!@quality/action'"));
    assert.equal(builds[1], "pnpm run check:action-dist");
  }
  assert.deepEqual(impact.nodes.action.args, ["exec", "turbo", "run", "check", "test", "--filter=@quality/action"]);
  assert.deepEqual(impact.nodes["action-dist"].depends_on, ["action"]);
  assert.deepEqual(impact.nodes["action-dist"].outputs, [
    "packages/action/dist/index.js",
    "packages/action/dist/review/index.js",
  ]);
  assert.deepEqual(impact.nodes["action-dist"].args, ["run", "check:action-dist"]);
  assert.deepEqual(scripts["check:action-dist"].split(" && "), [
    "pnpm --filter @quality/action run build",
    "git diff --exit-code -- packages/action/dist",
    'test -z "$(git ls-files --others --exclude-standard packages/action/dist)"',
  ]);
});

// Turbo hashes only the package folder by default, so a file that the Rust
// sources embed from elsewhere in the repository must be a declared input, or a
// cached test result survives a change to it.
test("the Rust tests declare every embedded file outside the crate as a Turbo input", () => {
  const turbo = JSON.parse(read("turbo.json"));
  const patterns = [
    ...turbo.globalDependencies,
    ...turbo.tasks["@quality/cli#test"].inputs
      .filter((input) => input.startsWith("$TURBO_ROOT$/"))
      .map((input) => input.slice("$TURBO_ROOT$/".length)),
  ];
  const crate = resolve(repository, "crates/quality-cli");
  const files = globSync(["src/**/*.rs", "tests/**/*.rs"], { cwd: crate });
  assert.ok(files.length > 0);
  for (const file of files) {
    const source = readFileSync(join(crate, file), "utf8");
    for (const [, path] of source.matchAll(/include_(?:str|bytes)!\(\s*"([^"]+)"/gu)) {
      const target = resolve(crate, dirname(file), path);
      if (!relative(crate, target).startsWith(`..${sep}`)) continue;
      const input = relative(repository, target);
      assert.ok(
        patterns.some((pattern) => matchesGlob(input, pattern)),
        `${input} must be a @quality/cli#test input`,
      );
    }
  }
});

// Every Cargo command deletes and links `target/debug/quality` again, even when
// nothing changed. The integration tests start that binary throughout their run,
// and other impact nodes run Cargo beside them, so the tests build their own.
test("the Rust tests start a binary that no other Cargo command replaces", () => {
  const cli = JSON.parse(read("crates/quality-cli/package.json")).scripts.test;
  assert.match(cli, /^cargo test .* --target-dir \.\.\/\.\.\/target\/tests$/);
  for (const command of [...Object.values(scripts), ...commands]) {
    assert.doesNotMatch(command, /cargo test/, command);
  }
});

test("every declared impact input still exists", () => {
  const inputs = [impact.global_inputs, ...Object.values(impact.nodes).map((node) => node.inputs)].flat();
  for (const path of inputs) assert.ok(existsSync(resolve(repository, path)), path);
});

test("non-JavaScript fixtures install their preset tools before running adapters", () => {
  const jobs = workflowJobs(read(".github/workflows/adapter-compatibility.yml"));
  for (const id of ["python", "swift"]) {
    const command = `target/debug/quality --root compatibility/${id}`;
    const apply = jobs[id].indexOf(`${command} preset apply recommended --only ${id}`);
    const setup = jobs[id].indexOf(`${command} preset setup --install`);
    const check = jobs[id].indexOf(`${command} check --require-checks`);
    assert.ok(apply >= 0 && apply < setup && setup < check, id);
    if (id === "swift") assert.ok(jobs[id].indexOf(`${command} format`) > setup);
  }
});

// --- Incremental PR workflows -------------------------------------------------------------------

const ciPath = ".github/workflows/ci.yml";
const platformPath = ".github/workflows/platform-compatibility.yml";
const ciWorkflow = read(ciPath);
const platformWorkflow = read(platformPath);
const ciRaw = JSON.parse(read(".github/incremental-ci.json"));
const platformRaw = JSON.parse(read(".github/platform-compatibility-ci.json"));
const ciConfig = loadConfig(ciRaw, impact);
const platformConfig = loadConfig(platformRaw);
const ciJobs = workflowJobs(ciWorkflow);
const platformJobs = workflowJobs(platformWorkflow);

// Only runner setup, orchestration and release metadata live outside the graph.
// Check the commands themselves so an extra line in an existing step also fails.
const runnerActions = new Set([
  "actions/checkout",
  "actions/cache",
  "actions/cache/restore",
  "actions/upload-artifact",
  "actions/download-artifact",
  "dtolnay/rust-toolchain",
  "./actions/setup-pnpm",
]);
const workflowScripts = {
  plan: [
    `echo "Comparing against [\${BASE_SHA:0:8}]($GITHUB_SERVER_URL/$GITHUB_REPOSITORY/commit/$BASE_SHA)." >> "$GITHUB_STEP_SUMMARY"`,
    'if [[ "$QUALITY_CI_FULL_GRAPH" == true || "$FORCE_FULL" == true ]]; then',
    'echo "full=true" >> "$GITHUB_OUTPUT"',
    'node scripts/full-impact-plan.mjs > "$RUNNER_TEMP/quality-impact-plan.json"',
    "else",
    'echo "full=false" >> "$GITHUB_OUTPUT"',
    'pnpm --silent run ci:plan --base "$QUALITY_CI_BASE" --format json > "$RUNNER_TEMP/quality-impact-plan.json"',
    "fi",
  ],
  site: ["pnpm --filter @quality/site exec playwright install --with-deps chromium"],
  analyzers: ['echo "$(go env GOPATH)/bin" >> "$GITHUB_PATH"'],
  release: [
    'pnpm --silent run ci:plan --full --format json > "$RUNNER_TEMP/quality-impact-plan.json"',
    'if [[ -z "$CLI_NODES" || "$CLI_JOBS" != "$PLANNED_JOBS" || "$CLI_NODES" != "$PLANNED_NODES" ]]; then',
    `echo "::error::The full CLI plan disagrees with the scheduled jobs or nodes."`,
    "exit 1",
    "fi",
    'if [[ "$HEAD_BRANCH" == release/* ]]; then',
    `${scripts.quality} release check`,
    "fi",
    'if [[ -n "$QUALITY_CI_BASE" ]]; then',
    `${scripts.quality} \\`,
    'release status --since "$QUALITY_CI_BASE" --format markdown >> "$GITHUB_STEP_SUMMARY"',
    "fi",
    `${scripts.quality} stack check`,
  ],
  review: ["echo 'AI review skipped. The PR base does not yet contain the reviewer.' >> \"$GITHUB_STEP_SUMMARY\""],
};

function checkWorkflowCoverage({ jobs }) {
  const guidance = "Add checks to quality-impact.json so pre-push runs them too";
  assert.deepEqual(Object.keys(jobs).sort(), ["plan", ...Object.keys(ciRaw.jobs), "ci", "review"].sort(), guidance);
  for (const [id, job] of Object.entries(jobs)) {
    const graphJob = Object.hasOwn(ciRaw.jobs, id) && id !== "release";
    if (graphJob) assert.ok(ciRaw.jobs[id].node, `${id}: ${guidance}`);
    const lines = [];
    const runners = [];
    for (const step of job.steps) {
      const action = step.uses?.split("@")[0];
      if (step.run !== undefined) {
        lines.push(...step.run.split("\n").map((line) => line.trim()));
      } else if (action === "./actions/impact-jobs" && graphJob) {
        runners.push(step.with);
      } else {
        const allowed =
          runnerActions.has(action) ||
          (action === "./actions/incremental-ci" && ["plan", "ci"].includes(id)) ||
          (action === "./actions/impact-jobs" && ["plan", "release"].includes(id) && step.with.command === "select") ||
          (action === "./actions/review" && id === "review");
        assert.ok(allowed, `${id}: ${action}. ${guidance}`);
      }
    }
    const shellLines = lines.filter((line) => line && !line.startsWith("#"));
    if (id === "analyzers")
      assert.match(shellLines.shift(), /^go install github\.com\/rhysd\/actionlint\/cmd\/actionlint@v[\d.]+$/);
    assert.deepEqual(shellLines, workflowScripts[id] ?? [], `${id}: ${guidance}`);
    if (graphJob) {
      assert.deepEqual(
        runners,
        [{ command: "run", nodes: `\${{ toJSON(fromJSON(needs.plan.outputs.nodes).${id}) }}` }],
        id,
      );
    }
  }
}

test("PR checks run through the same graph as pre-push", () => {
  checkWorkflowCoverage(parse(ciWorkflow));
});

test("the analyzer job restores Quality passes and only the default branch can save them", () => {
  const setup = parse(ciWorkflow).jobs.analyzers.steps.find((step) => step.uses === "./actions/setup-pnpm");
  assert.equal(setup.with["quality-cache"], "true");
  assert.equal(setup.with["quality-cache-save"], "default-branch");
  const { tasks } = parse(read("quality.yml"));
  assert.deepEqual(tasks["astro-doctor"].inputs, ["apps/site/"]);
  assert.deepEqual(tasks["action-typecheck"].inputs, ["packages/action/"]);
});

test("a new job, shell check or action outside the shared graph fails validation", () => {
  const workflow = parse(ciWorkflow);
  workflow.jobs.site.steps.find((step) => step.run).run += "\npnpm lint";
  assert.throws(() => checkWorkflowCoverage(workflow), /quality-impact\.json/);
  const extra = parse(ciWorkflow);
  extra.jobs.extra_check = { steps: [] };
  assert.throws(() => checkWorkflowCoverage(extra), /quality-impact\.json/);
  for (const step of [{ run: "pnpm lint" }, { uses: "vendor/check@v1" }]) {
    const changed = parse(ciWorkflow);
    changed.jobs.rust.steps.push(step);
    assert.throws(() => checkWorkflowCoverage(changed), /quality-impact\.json/);
  }
});

function workflowJobs(workflow) {
  const body = workflow.slice(workflow.indexOf("\njobs:\n") + "\njobs:\n".length);
  return Object.fromEntries(
    body
      .split(/(?=^ {2}[a-z][a-z-]*:\n)/m)
      .filter((section) => /^ {2}[a-z]/.test(section))
      .map((section) => [section.slice(2, section.indexOf(":")), section]),
  );
}

function needsOf(job) {
  const list = job.match(/^ {4}needs: \[(.+)\]$/m)?.[1];
  return list ? list.split(", ") : [job.match(/^ {4}needs: (\S+)$/m)?.[1]].filter(Boolean);
}

function stepScript(job, name) {
  const step = job.split(/(?=^ {6}- )/m).find((part) => part.includes(`name: ${name}\n`));
  assert.ok(step, `Missing step ${name}`);
  const lines = step.split("        run: |\n")[1]?.split("\n") ?? [];
  const script = [];
  for (const line of lines) {
    if (line !== "" && !line.startsWith("          ")) break;
    script.push(line.slice(10));
  }
  assert.ok(script.join("").trim(), `Step ${name} has no script`);
  return `${script.join("\n").trimEnd()}\n`;
}

// Graph nodes a job owns: its node and every node that needs it.
function closure(id) {
  return [id, ...(impact.nodes[id].depends_on ?? []).flatMap(closure)];
}

function ownersOf(node) {
  return Object.entries(ciRaw.jobs)
    .filter(([, job]) => job.node && closure(node).includes(job.node))
    .map(([id]) => id);
}

function batches(ids) {
  const done = new Set();
  const layers = [];
  let rest = [...ids];
  while (rest.length > 0) {
    const layer = rest.filter((id) => (impact.nodes[id]?.depends_on ?? []).every((dep) => done.has(dep)));
    assert.ok(layer.length > 0, "the impact graph has a cycle");
    layers.push(layer);
    for (const id of layer) done.add(id);
    rest = rest.filter((id) => !done.has(id));
  }
  return layers;
}

test("every graph node belongs to exactly one CI job", () => {
  for (const node of Object.keys(impact.nodes)) assert.deepEqual(ownersOf(node).length, 1, node);
  assert.deepEqual(Object.keys(ciConfig.jobs), [
    "site",
    "action",
    "rust",
    "security",
    "versions",
    "analyzers",
    "release",
  ]);
  assert.deepEqual(ownersOf("site-browser"), ["site"]);
  assert.deepEqual(ownersOf("action-dist"), ["action"]);
  assert.deepEqual(ownersOf("playground"), ["rust"]);
  for (const id of ["security", "release"]) assert.equal(ciConfig.jobs[id].fresh, true, id);
  for (const id of ["site", "action", "rust", "versions", "analyzers"])
    assert.equal(ciConfig.jobs[id].fresh, false, id);
});

test("CI declares each selectable job with the configured name and plan condition", () => {
  for (const [id, job] of Object.entries(ciConfig.jobs)) {
    const section = ciJobs[id];
    assert.ok(section, `${ciPath} must declare ${id}`);
    assert.equal(job.names.length, 1, id);
    assert.match(section, new RegExp(`^ {4}name: ${job.names[0]}\\n`, "m"), id);
    assert.deepEqual(needsOf(section), ["plan"], id);
    assert.match(section, new RegExp(`^ {4}if: fromJSON\\(needs\\.plan\\.outputs\\.jobs\\)\\.${id}\\n`, "m"), id);
  }
  assert.deepEqual(Object.keys(ciJobs), ["plan", ...Object.keys(ciConfig.jobs), "ci", "review"]);
});

test("the Affected checks gate always runs and needs every selectable job", () => {
  const gateJob = ciJobs.ci;
  assert.match(gateJob, /^ {4}name: Affected checks\n/m);
  assert.match(gateJob, /^ {4}if: always\(\)\n/m);
  assert.deepEqual(needsOf(gateJob), ["plan", ...Object.keys(ciConfig.jobs)]);
  assert.match(
    gateJob,
    /uses: \.\/actions\/incremental-ci\n +with:\n +command: gate\n +needs: \$\{\{ toJSON\(needs\) \}\}\n/,
  );
  assert.doesNotMatch(gateJob, /continue-on-error/);
  // The optional AI review stays outside the required gate and still loads its code from the base.
  assert.deepEqual(needsOf(ciJobs.review), ["analyzers"]);
  assert.match(ciJobs.review, /continue-on-error: true/);
  assert.match(ciJobs.review, /ref: \$\{\{ github\.event\.pull_request\.base\.sha \}\}/);
  assert.match(ciJobs.review, /artifact-ids: \$\{\{ needs\.analyzers\.outputs\.review-artifact \}\}/);
  assert.match(ciJobs.analyzers, /review-artifact: \$\{\{ steps\.findings\.outputs\.artifact-id \}\}/);
  assert.match(ciJobs.analyzers, /QUALITY_CHECK_REPORT: .*quality\.sarif/);
});

test("the gate fails on a missing, failed or unplanned job of the real workflow", () => {
  const ids = needsOf(ciJobs.ci).filter((id) => id !== "plan");
  const selection = Object.fromEntries(ids.map((id) => [id, id !== "action"]));
  const needs = (results) => ({
    plan: { result: "success", outputs: { jobs: JSON.stringify(selection) } },
    ...Object.fromEntries(ids.map((id) => [id, { result: selection[id] ? "success" : "skipped" }])),
    ...results,
  });
  assert.deepEqual(gate(needs({})), []);
  assert.match(gate(needs({ site: { result: "failure" } })).join("\n"), /site was selected and ended failure/);
  assert.match(gate(needs({ rust: { result: "skipped" } })).join("\n"), /rust was selected and ended skipped/);
  const missing = needs({});
  delete missing.analyzers;
  assert.match(gate(missing).join("\n"), /analyzers is not listed/);
  assert.match(gate(needs({ plan: { result: "failure" } })).join("\n"), /plan job ended failure/);
  assert.match(gate(needs({ action: { result: "cancelled" } })).join("\n"), /action ended cancelled/);
});

test("CI runs graph commands instead of copies of them", () => {
  for (const [id, job] of Object.entries(ciRaw.jobs)) {
    if (!job.node) continue;
    assert.match(ciJobs[id], /uses: \.\/actions\/impact-jobs\n +with:\n +command: run\n/, id);
    assert.match(
      ciJobs[id],
      new RegExp(`nodes: \\$\\{\\{ toJSON\\(fromJSON\\(needs\\.plan\\.outputs\\.nodes\\)\\.${id}\\) \\}\\}`),
    );
    assert.match(ciJobs[id], /QUALITY_CHECK_FAIL_FAST: "true"/);
  }
  for (const node of Object.values(impact.nodes)) {
    assert.ok(!ciWorkflow.includes([node.command, ...node.args].join(" ")), node.args.join(" "));
  }
  assert.match(ciJobs.site, /if: contains\(fromJSON\(needs\.plan\.outputs\.nodes\)\.site, 'site-browser'\)\n/);
  assert.match(ciJobs.site, /playwright install --with-deps chromium/);
  assert.match(ciJobs.analyzers, /go install github\.com\/rhysd\/actionlint\/cmd\/actionlint@v1\.7\.12/);
  // The graph decides the scope once; release and manual runs keep planning the full graph. A full
  // run plans from the graph at once and `release` confirms it with the CLI beside the checks.
  const scope = /if \[\[ "\$QUALITY_CI_FULL_GRAPH" == true \|\| "\$FORCE_FULL" == true \]\]; then\n/g;
  assert.equal(ciJobs.plan.match(scope)?.length, 1);
  assert.match(ciJobs.plan, /pnpm --silent run ci:plan --base "\$QUALITY_CI_BASE" --format json/);
  assert.doesNotMatch(ciJobs.plan, /ci:plan --full/);
  assert.match(ciJobs.release, /pnpm --silent run ci:plan --full --format json/);
  assert.match(ciJobs.plan, /uses: \.\/actions\/incremental-ci\n/);
  assert.match(ciJobs.release, /-- stack check\n/);
  assert.equal(scripts.ci, "cargo run --locked --quiet --package quality -- impact run");
  assert.equal(scripts["ci:plan"], "cargo run --locked --quiet --package quality -- impact plan");
});

test("action steps have readable names in workflows and composite actions", () => {
  for (const path of globSync([".github/workflows/*.yml", "actions/*/action.yml", "action.yml"], { cwd: repository })) {
    const workflow = parse(read(path));
    for (const job of workflow.jobs ? Object.values(workflow.jobs) : [workflow.runs]) {
      for (const step of job.steps ?? []) {
        if (step.uses) assert.ok(step.name?.trim(), `${path} needs a name for ${step.uses}`);
      }
    }
  }
});

test("PR workflows keep least privilege, pinned actions and caches", () => {
  const pins = new Set([
    "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
    "actions/cache@55cc8345863c7cc4c66a329aec7e433d2d1c52a9",
    "actions/cache/restore@55cc8345863c7cc4c66a329aec7e433d2d1c52a9",
    "actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9",
    "actions/download-artifact@9000827ccba6bdab643e8b6fd33ac0654aef8333",
    "dtolnay/rust-toolchain@e3de266d830a87de7ef0d2a8fd0427848d6e58f1",
    "dtolnay/rust-toolchain@4c1076c8ca0c844a9e464ff36e47574445b0b40a",
    "pnpm/action-setup@73e46992e05b19abd31f2f3c20e0e7370d762115",
    "actions/setup-node@8fccf151e3ba8038c300f83b40c8fd1e94f9c5ce",
  ]);
  for (const [path, workflow, jobs] of [
    [ciPath, ciWorkflow, ciJobs],
    [platformPath, platformWorkflow, platformJobs],
  ]) {
    assert.match(workflow, /\npermissions:\n {2}contents: read\n\n/, path);
    for (const reference of workflow.matchAll(/uses: ([^\s.][^\s]*)/g)) assert.ok(pins.has(reference[1]), reference[1]);
    for (const [id, job] of Object.entries(jobs)) {
      assert.equal(/actions: read/.test(job), id === "plan", `${path} ${id}`);
      assert.doesNotMatch(job, /github\.token/, `${path} ${id}`);
      if (path === ciPath && ["site", "action", "rust", "analyzers"].includes(id)) {
        // PRs retain the local fallback. Only a manual run of main receives cache credentials.
        const secretLines = job
          .split("\n")
          .filter((line) => line.includes("secrets."))
          .map((line) => line.trim());
        assert.deepEqual(
          secretLines,
          ["TEAM", "TOKEN"].map(
            (key) =>
              `TURBO_${key}: \${{ github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main' && secrets.TURBO_${key} || '' }}`,
          ),
        );
      } else {
        assert.equal(/secrets\./.test(job), id === "review", `${path} ${id}`);
      }
      assert.equal(/: write/.test(job), id === "review", `${path} ${id}`);
      for (const checkout of job.matchAll(/uses: actions\/checkout@.*\n(?: {8}.*\n)*/g)) {
        assert.match(checkout[0], /persist-credentials: false/, `${path} ${id}`);
      }
    }
  }
  assert.match(ciJobs.rust, /uses: actions\/cache@\S+ # v6\n {8}with:\n {10}path: \|\n {12}~\/\.cargo\/registry/);
  for (const id of ["plan", "versions", "analyzers", "release"]) {
    assert.match(
      ciJobs[id],
      /uses: actions\/cache\/restore@\S+ # v6\n {8}with:\n {10}path: \|\n {12}~\/\.cargo\/registry/,
      id,
    );
  }
  for (const id of ["site", "action", "rust", "analyzers"]) {
    assert.match(
      ciJobs[id],
      new RegExp(`key: turbo-\\$\\{\\{ runner\\.os \\}\\}-${id}-\\$\\{\\{ github\\.sha \\}\\}`),
      id,
    );
  }
});

// rust-toolchain.toml pins the compiler. A job that installs another toolchain leaves rustup to
// install the pin on the first Cargo command, and the graph runs several at once, so concurrent
// installs collide on rustup's `.partial` downloads. Each job provisions the exact pin first.
test("CI provisions the pinned Rust toolchain before any graph node runs Cargo", () => {
  const toolchain = read("rust-toolchain.toml");
  const channel = toolchain.match(/^channel = "([^"]+)"$/m)?.[1];
  const components = JSON.parse(toolchain.match(/^components = (\[.*\])$/m)?.[1] ?? "null");
  assert.ok(channel && components, "rust-toolchain.toml must name a channel and components");
  const { jobs } = parse(ciWorkflow);
  for (const id of ["plan", "rust", "versions", "analyzers", "release"]) {
    const job = jobs[id];
    const index = job.steps.findIndex((step) => step.uses?.startsWith("dtolnay/rust-toolchain@"));
    assert.ok(index >= 0, id);
    const { uses, with: inputs } = job.steps[index];
    assert.ok(platformWorkflow.includes(`uses: ${uses} # ${channel}\n`), `${id} must install Rust ${channel}`);
    assert.deepEqual(inputs?.components?.split(/,\s*/u).sort(), [...components].sort(), id);
    const firstCargo = job.steps.findIndex(
      (step) => step.uses === "./actions/impact-jobs" || /\bcargo\b|\bci:plan\b/u.test(step.run ?? ""),
    );
    assert.ok(firstCargo < 0 || index < firstCargo, `${id} must install the toolchain before Cargo runs`);
  }
});

function readOutputs(text) {
  const outputs = {};
  for (const line of text.trim().split("\n")) {
    const separator = line.indexOf("=");
    assert.ok(separator > 0, line);
    outputs[line.slice(0, separator)] = JSON.parse(line.slice(separator + 1));
  }
  return outputs;
}

test("the plan step combines job reuse with the selected graph nodes", async (t) => {
  const directory = await mkdtemp(join(tmpdir(), "quality-ci-plan-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const bin = join(directory, "bin");
  await mkdir(bin);
  await writeFile(join(bin, "pnpm"), '#!/bin/sh\nprintf "%s\\n" "$@" > "$FAKE_ARGS"\ncat "$FAKE_PLAN"\n');
  await chmod(join(bin, "pnpm"), 0o755);
  const action = read("actions/impact-jobs/action.yml");
  assert.match(ciJobs.plan, /uses: \.\/actions\/impact-jobs\n +with:\n +command: select/);
  assert.match(ciJobs.plan, /jobs: \$\{\{ steps\.reuse\.outputs\.jobs \}\}/);
  const select = action.match(/run: (node .*select\.mjs.*)/)?.[1];
  assert.ok(select);
  const script = stepScript(ciJobs.plan, "Plan affected checks") + select;
  const everyJob = Object.fromEntries(Object.keys(ciConfig.jobs).map((id) => [id, true]));
  const runPlan = async ({ selected, reuse = everyJob, full: fullScope = "false", force = "false" }) => {
    const paths = Object.fromEntries(
      ["args", "plan.json", "output", "summary"].map((name) => [name, join(directory, name)]),
    );
    await writeFile(
      paths["plan.json"],
      JSON.stringify({ selected: selected.map((id) => ({ id })), batches: batches(selected) }),
    );
    await Promise.all([writeFile(paths.output, ""), writeFile(paths.summary, ""), rm(paths.args, { force: true })]);
    const result = spawnSync("bash", ["--noprofile", "--norc", "-e", "-o", "pipefail", "-c", script], {
      cwd: repository,
      env: {
        ...process.env,
        PATH: `${bin}${delimiter}${process.env.PATH}`,
        FAKE_ARGS: paths.args,
        FAKE_PLAN: paths["plan.json"],
        GITHUB_OUTPUT: paths.output,
        GITHUB_STEP_SUMMARY: paths.summary,
        QUALITY_CI_BASE: "b".repeat(40),
        QUALITY_CI_FULL_GRAPH: fullScope,
        FORCE_FULL: force,
        JOBS: JSON.stringify(reuse),
        GITHUB_ACTION_PATH: resolve(repository, "actions/impact-jobs"),
        PLAN: join(directory, "quality-impact-plan.json"),
        CONFIG: ".github/incremental-ci.json",
        RUNNER_TEMP: directory,
      },
      encoding: "utf8",
    });
    return {
      ...result,
      args: existsSync(paths.args) ? (await readFile(paths.args, "utf8")).trim().split("\n") : [],
      outputs: result.status === 0 ? readOutputs(await readFile(paths.output, "utf8")) : {},
      summary: await readFile(paths.summary, "utf8"),
    };
  };

  // A full run plans from the graph without the CLI, which the fake pnpm would have recorded.
  const full = await runPlan({ selected: [], full: "true" });
  assert.equal(full.status, 0, full.stderr);
  assert.deepEqual(full.args, []);
  assert.equal(full.outputs.full, true);
  assert.deepEqual(full.outputs.jobs, everyJob);
  assert.deepEqual(full.outputs.nodes, {
    site: ["site-build", "site-browser"],
    action: ["action", "action-dist"],
    rust: ["rust", "playground"],
    security: ["security"],
    versions: ["release-contracts"],
    analyzers: ["analyzers"],
  });
  assert.match(full.summary, /\| site \| true \| site-build, site-browser \|/);

  // The CLI's full plan, as `release` assigns it, matches what the jobs received.
  const cli = await runPlan({ selected: Object.keys(impact.nodes) });
  assert.deepEqual(cli.outputs.jobs, full.outputs.jobs);
  assert.deepEqual(cli.outputs.nodes, full.outputs.nodes);

  const forced = await runPlan({ selected: [], force: "true" });
  assert.deepEqual(forced.args, []);
  assert.deepEqual(forced.outputs, full.outputs);

  // A release PR follow-up: the full graph without the CLI, minus jobs that already passed with it.
  // Each rerun job still receives every node it owns.
  const releaseFollowUp = await runPlan({
    selected: [],
    full: "true",
    reuse: { ...everyJob, site: false, rust: false },
  });
  assert.equal(releaseFollowUp.status, 0, releaseFollowUp.stderr);
  assert.deepEqual(releaseFollowUp.args, []);
  assert.equal(releaseFollowUp.outputs.full, true);
  assert.deepEqual(releaseFollowUp.outputs.jobs, { ...everyJob, site: false, rust: false });
  assert.deepEqual(releaseFollowUp.outputs.nodes, full.outputs.nodes);
  const cliFollowUp = await runPlan({
    selected: Object.keys(impact.nodes),
    reuse: { ...everyJob, site: false, rust: false },
  });
  assert.deepEqual(cliFollowUp.outputs.jobs, releaseFollowUp.outputs.jobs);
  assert.deepEqual(cliFollowUp.outputs.nodes, releaseFollowUp.outputs.nodes);

  const always = ["security", "release-contracts", "analyzers"];
  const site = await runPlan({ selected: ["site-build", "site-browser", ...always] });
  assert.equal(site.status, 0, site.stderr);
  assert.equal(site.outputs.full, false);
  assert.deepEqual(site.args, ["--silent", "run", "ci:plan", "--base", "b".repeat(40), "--format", "json"]);
  assert.deepEqual(site.outputs.jobs, { ...everyJob, action: false, rust: false });
  assert.deepEqual(site.outputs.nodes.action, []);

  // A follow-up commit: the site already passed and nothing it reads changed.
  const followUp = await runPlan({
    selected: ["site-build", "site-browser", ...always],
    reuse: { ...everyJob, site: false },
  });
  assert.equal(followUp.status, 0, followUp.stderr);
  assert.deepEqual(followUp.outputs.jobs, { ...everyJob, site: false, action: false, rust: false });

  const prerequisite = await runPlan({ selected: ["rust", ...always] });
  assert.deepEqual(prerequisite.outputs.nodes.rust, ["rust"]);

  const missing = await runPlan({ selected: ["rust"] });
  assert.notEqual(missing.status, 0);
  assert.match(missing.stderr, /Missing mandatory node/);
  const drift = await runPlan({ selected: ["ghost", ...always] });
  assert.notEqual(drift.status, 0);
  assert.match(drift.stderr, /Each selected graph node needs exactly one CI job: ghost/);
});

test("a full run plans from the graph and the CLI confirms it beside the checks", () => {
  // The same layers as `quality impact plan --full`: every node, sorted by id within a layer.
  const sorted = Object.keys(impact.nodes).sort();
  const graphPlan = fullPlan(impact);
  assert.deepEqual(
    graphPlan.selected.map(({ id }) => id),
    sorted,
  );
  const cli = spawnSync(
    "cargo",
    ["run", "--locked", "--quiet", "--package", "quality", "--", "impact", "plan", "--full", "--format", "json"],
    { cwd: repository, encoding: "utf8" },
  );
  assert.equal(cli.status, 0, cli.stderr);
  assert.deepEqual(graphPlan.batches, JSON.parse(cli.stdout).batches);
  assert.throws(() => fullPlan({ nodes: { a: { depends_on: ["b"] }, b: { depends_on: ["a"] } } }), /cycle/);
  assert.throws(() => fullPlan({ nodes: { a: { depends_on: ["ghost"] } } }), /Unknown prerequisite ghost/);
  assert.throws(() => fullPlan({ nodes: {} }), /no nodes/);

  // Only the incremental path compiles the CLI in `plan`.
  const incrementalOnly = "env.QUALITY_CI_FULL_GRAPH != 'true' && steps.reuse.outputs.full != 'true'";
  const { steps: planning } = parse(ciWorkflow).jobs.plan;
  assert.equal(planning.find((step) => step.uses?.startsWith("dtolnay/rust-toolchain@"))?.if, incrementalOnly);
  assert.equal(planning.find((step) => step.name === "Restore Rust build cache")?.if, incrementalOnly);
  assert.match(ciJobs.plan, /full: \$\{\{ steps\.scope\.outputs\.full \}\}\n/);
  assert.match(ciJobs.plan, /name: Save the plan\n {8}if: always\(\) && steps\.scope\.outputs\.full != 'true'\n/);

  // The release job is required even if other jobs can reuse previous results.
  assert.equal(ciRaw.jobs.release.fresh, true);
  const verify = ciJobs.release;
  const steps = verify
    .slice(verify.indexOf("      - name: Plan the full"), verify.indexOf("      - name: Check release notes"))
    .split(/(?=^ {6}- )/m);
  assert.equal(steps.length, 4);
  for (const step of steps)
    assert.match(step, /^ {8}if: (?:always\(\) && )?needs\.plan\.outputs\.full == 'true'\n/m, step);
  assert.match(verify, /jobs: \$\{\{ needs\.plan\.outputs\.jobs \}\}\n/);
  assert.match(verify, /name: quality-impact\n/);

  const script = stepScript(verify, "Require the planned jobs and graph nodes");
  const jobs = JSON.stringify({ site: true });
  const nodes = JSON.stringify({ site: ["site-build", "site-browser"] });
  const compare = (env) =>
    spawnSync("bash", ["--noprofile", "--norc", "-e", "-c", script], {
      env: {
        PATH: process.env.PATH,
        PLANNED_JOBS: jobs,
        PLANNED_NODES: nodes,
        CLI_JOBS: jobs,
        CLI_NODES: nodes,
        ...env,
      },
      encoding: "utf8",
    });
  assert.equal(compare({}).status, 0);
  assert.notEqual(compare({ CLI_NODES: JSON.stringify({ site: ["site-build"] }) }).status, 0);
  assert.notEqual(compare({ CLI_JOBS: JSON.stringify({ site: false }) }).status, 0);
  assert.notEqual(compare({ CLI_NODES: "", PLANNED_NODES: "" }).status, 0);
});

test("the graph runner executes a job's nodes in order and stops on the first failure", async (t) => {
  const directory = await mkdtemp(join(tmpdir(), "quality-ci-nodes-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  await mkdir(join(directory, "nested"));
  await mkdir(join(directory, ".github"));
  await writeFile(join(directory, ".github/incremental-ci.json"), JSON.stringify({ impact: "quality-impact.json" }));
  const log = join(directory, "log");
  const step = (text) => ({ command: "sh", args: ["-c", `${text} >> "$LOG"`] });
  await writeFile(
    join(directory, "quality-impact.json"),
    JSON.stringify({
      schema_version: 1,
      nodes: {
        first: step("echo first"),
        second: step("echo 'second arg'"),
        nested: { ...step('basename "$PWD"'), working_directory: "nested" },
        build: {
          command: "sh",
          args: ["-c", "echo built > index.html"],
          working_directory: "nested",
          outputs: ["nested/index.html"],
        },
        missing: { ...step("echo missing"), outputs: ["missing.html"] },
        directory: { ...step("echo directory"), outputs: ["nested"] },
        broken: { command: "sh", args: ["-c", "exit 3"] },
      },
    }),
  );
  const script = resolve(repository, "actions/impact-jobs/run.mjs");
  const runNodes = async (nodes) => {
    await writeFile(log, "");
    const result = spawnSync(process.execPath, [script, JSON.stringify(nodes)], {
      cwd: directory,
      env: { ...process.env, LOG: log },
      encoding: "utf8",
    });
    return { ...result, log: await readFile(log, "utf8") };
  };

  const passed = await runNodes(["first", "nested", "second"]);
  assert.equal(passed.status, 0, passed.stderr);
  assert.equal(passed.log, "first\nnested\nsecond arg\n");
  assert.match(passed.stdout, /::group::first/);

  const built = await runNodes(["build", "second"]);
  assert.equal(built.status, 0, built.stderr);
  assert.equal(built.log, "second arg\n");
  const missing = await runNodes(["missing", "second"]);
  const directoryOutput = await runNodes(["directory", "second"]);
  for (const [id, result] of Object.entries({ missing, directory: directoryOutput })) {
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /did not produce declared output/);
    assert.equal(result.log, `${id}\n`);
  }

  const failed = await runNodes(["first", "broken", "second"]);
  assert.equal(failed.status, 3);
  assert.equal(failed.log, "first\n");

  const duplicate = await runNodes(["first", "first"]);
  assert.notEqual(duplicate.status, 0);
  assert.equal(duplicate.log, "");
  const unknown = await runNodes(["ghost"]);
  assert.notEqual(unknown.status, 0);
  assert.match(unknown.stderr, /Unknown graph node ghost/);

  const empty = await runNodes([]);
  assert.equal(empty.status, 1);
  assert.match(empty.stderr, /The plan selected this job without a graph node\./);
});

// Mocked Actions API answers for the real configurations.
const head = "a".repeat(40);
const base = "b".repeat(40);
const previous = "c".repeat(40);
const skippedHead = "e".repeat(40);
const owner = "santi020k/quality";
const prefix = `/repos/${owner}`;

function prContext(overrides = {}) {
  return {
    eventName: "pull_request",
    repository: owner,
    runId: 900,
    number: 7,
    headSha: head,
    headRef: "feature",
    headRepo: owner,
    baseSha: base,
    labels: [],
    force: false,
    ...overrides,
  };
}

// The live Actions API reports each run's own head_sha, but run.pull_requests always carries the
// pull request's current head and base, whichever commit the run tested.
function priorRun(workflow, id, sha, branch, displayTitle) {
  return {
    id,
    head_sha: sha,
    display_title: displayTitle,
    event: "pull_request",
    path: `.github/workflows/${workflow}`,
    head_branch: branch,
    head_repository: { full_name: owner },
    created_at: new Date().toISOString(),
    pull_requests: [{ number: 7, head: { sha: head }, base: { sha: base } }],
  };
}

function mockApi(config, runs, branch) {
  const query = `event=pull_request&branch=${encodeURIComponent(branch)}&per_page=30`;
  const workflowText = config.workflow === ciConfig.workflow ? ciWorkflow : platformWorkflow;
  const workflow = parse(workflowText);
  const title = workflow["run-name"];
  assert.ok(title.includes("format('PR {0}'") && !title.includes("sha"));
  const planner = workflow.jobs.plan;
  const proof = planner.steps.find((step) => step.name?.startsWith("Record PR base "));
  const baseExpression = `\${{ github.event.pull_request.base.sha }}`;
  assert.equal(proof.name, `Record PR base ${baseExpression}`);
  const responses = {
    [`${prefix}/actions/workflows/${config.workflow}/runs?${query}`]: {
      workflow_runs: runs.map(({ id, sha }) => priorRun(config.workflow, id, sha, branch, title)),
    },
  };
  for (const { id, sha, conclusions, changed, runBase = base } of runs) {
    responses[`${prefix}/actions/runs/${id}/jobs?filter=latest&per_page=100`] = {
      total_count: Object.keys(conclusions).length + 1,
      jobs: [
        {
          name: planner.name,
          head_sha: sha,
          conclusion: "success",
          steps: [{ name: proof.name.replace(baseExpression, runBase), conclusion: "success" }],
        },
        ...Object.entries(conclusions).map(([name, conclusion]) => ({
          name,
          conclusion,
          head_sha: sha,
          steps: Object.values(config.jobs.test?.steps ?? {}).map((step) => ({ name: step.name, conclusion })),
        })),
      ],
    };
    if (changed) {
      responses[`${prefix}/compare/${sha}...${head}`] = {
        status: "ahead",
        files: changed.map((filename) => ({ filename })),
      };
    }
  }
  return (path) =>
    Promise.resolve().then(() => {
      assert.ok(Object.hasOwn(responses, path), `Unexpected API request: ${path}`);
      return responses[path];
    });
}

function conclusionsFor(config, overrides = {}) {
  const names = Object.values(config.jobs).flatMap((job) => job.names);
  return { ...Object.fromEntries(names.map((name) => [name, "success"])), ...overrides };
}

function planFor(config, { changed, conclusions = conclusionsFor(config), runs, context = prContext() }) {
  const inputs = [
    config === ciConfig ? ".github/incremental-ci.json" : ".github/platform-compatibility-ci.json",
    `.github/workflows/${config.workflow}`,
    "crates/quality-cli/templates/incremental-ci.mjs",
  ];
  const api = mockApi(config, runs ?? [{ id: 800, sha: previous, conclusions, changed }], context.headRef);
  return plan({ config, context, api, inputs });
}

const heavyReused = {
  site: false,
  action: false,
  rust: false,
  security: true,
  versions: false,
  analyzers: true,
  release: true,
};

test("CI follow-up commits rerun only the jobs whose inputs changed", async () => {
  await Promise.all(
    [
      ["apps/site/src/pages/index.astro", "site", false],
      ["packages/action/src/main.ts", "action"],
      ["actions/review/action.yml", "action"],
      ["crates/quality-cli/src/check.rs", "rust"],
      ["crates/quality-cli/templates/parallel-hooks.mjs", "rust"],
      ["playground/verify.sh", "rust", false],
    ].map(async ([file, rerun, versions = true]) => {
      const result = await planFor(ciConfig, { changed: [file] });
      assert.equal(result.full, false, file);
      assert.deepEqual(result.jobs, { ...heavyReused, versions, [rerun]: true }, file);
      assert.match(result.reasons[rerun], new RegExp(`${file} changed since ccccccc`), file);
    }),
  );
  await Promise.all(
    [".github/ISSUE_TEMPLATE/bug.yml", "scripts/release-performance.mjs", "actions/reuse-site/find.sh"].map(
      async (file) => {
        const result = await planFor(ciConfig, { changed: [file] });
        assert.deepEqual(result.jobs, { ...heavyReused, versions: true }, file);
      },
    ),
  );
  const same = await planFor(ciConfig, { changed: [] });
  assert.deepEqual(same.jobs, { ...heavyReused, analyzers: false });
  const docs = await planFor(ciConfig, { changed: ["docs/quality-ci.md", "CHANGELOG.md", ".changeset/next.md"] });
  assert.deepEqual(docs.jobs, heavyReused);
  assert.match(docs.reasons.rust, /Reusing the success of ccccccc in run 800/);
  assert.equal(docs.reasons.security, "Fresh jobs always run.");
});

test("CI reruns every job after a shared or unclassified change", async () => {
  await Promise.all(
    [
      "pnpm-lock.yaml",
      "quality-impact.json",
      ".github/incremental-ci.json",
      ".github/workflows/ci.yml",
      "crates/quality-cli/templates/incremental-ci.mjs",
      "action.yml",
    ].map(async (file) => {
      const result = await planFor(ciConfig, { changed: [file] });
      assert.ok(Object.values(result.jobs).every(Boolean), file);
    }),
  );
});

test("CI reruns a failed job and reaches past a skipped one to its last success", async () => {
  const failed = await planFor(ciConfig, {
    changed: ["docs/quality-ci.md"],
    conclusions: conclusionsFor(ciConfig, { "Site and browser": "failure" }),
  });
  assert.deepEqual(failed.jobs, { ...heavyReused, site: true });
  assert.match(failed.reasons.site, /Run 800 did not pass every required lane/);

  // Run 850 reused the site; run 800 last ran it. The site compares with 800, the rest with 850.
  const skipped = await planFor(ciConfig, {
    runs: [
      {
        id: 850,
        sha: skippedHead,
        conclusions: conclusionsFor(ciConfig, { "Site and browser": "skipped" }),
        changed: ["docs/quality-ci.md"],
      },
      { id: 800, sha: previous, conclusions: conclusionsFor(ciConfig), changed: ["apps/site/astro.config.mjs"] },
    ],
  });
  assert.deepEqual(skipped.jobs, { ...heavyReused, site: true });
  assert.match(skipped.reasons.site, /apps\/site\/astro\.config\.mjs changed since ccccccc/);
  assert.match(skipped.reasons.action, /Reusing the success of eeeeeee in run 850/);
});

test("CI runs every job on manual runs, full labels, first runs and unreadable history", async () => {
  const everything = (result) => Object.values(result.jobs).every(Boolean);
  const manual = await planFor(ciConfig, { context: prContext({ eventName: "workflow_dispatch" }), runs: [] });
  assert.ok(manual.full && everything(manual));
  const labelled = await planFor(ciConfig, { context: prContext({ labels: ["ci:full"] }), runs: [] });
  assert.ok(labelled.full && everything(labelled));
  const first = await planFor(ciConfig, { runs: [] });
  assert.ok(!first.full && everything(first));
  assert.equal(first.reasons.site, "No earlier run of this pull request passed this job.");
  const unreadable = await plan({
    config: ciConfig,
    context: prContext(),
    api: () => Promise.reject(new Error("HTTP 502")),
  });
  assert.ok(unreadable.full && everything(unreadable));
});

test("manual runs force every job while release pull requests reuse jobs that passed the full graph", async (t) => {
  // QUALITY_CI_FULL disables reuse and is set only for manual runs, which include the final release
  // validation that `quality release pr` dispatches. QUALITY_CI_FULL_GRAPH also covers release
  // pull requests: they always plan every graph node, so a reused job passed with all of its nodes.
  assert.match(ciWorkflow, /^ {2}QUALITY_CI_FULL: \$\{\{ github\.event_name == 'workflow_dispatch' \}\}\n/m);
  assert.match(
    ciWorkflow,
    /^ {2}QUALITY_CI_FULL_GRAPH: \$\{\{ github\.event_name == 'workflow_dispatch' \|\| startsWith\(github\.head_ref, 'release\/'\) \}\}\n/m,
  );
  assert.doesNotMatch(ciWorkflow, /QUALITY_CI_FULL:.*head_ref/);
  assert.match(ciWorkflow, /^ {2}workflow_dispatch: \{\}\n/m);
  assert.match(
    ciJobs.plan,
    / {6}- name: Find reusable jobs\n {8}id: reuse\n {8}uses: \.\/actions\/incremental-ci\n {8}with:\n {10}full: \$\{\{ env\.QUALITY_CI_FULL \}\}\n/,
  );

  // The action turns full=true into --full, which the plan reads as a forced full run.
  const directory = await mkdtemp(join(tmpdir(), "quality-ci-reuse-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  await writeFile(join(directory, "node"), '#!/bin/sh\nprintf "%s\\n" "$@" > "$FAKE_ARGS"\n');
  await chmod(join(directory, "node"), 0o755);
  const action = read("actions/incremental-ci/action.yml");
  const step = action.split(/(?=^ {4}- )/m).find((part) => part.includes("id: plan\n"));
  const script = step
    .split("      run: |\n")[1]
    .split("\n")
    .filter((line) => line.startsWith("        "))
    .map((line) => line.slice(8))
    .join("\n");
  const argsFor = async (full) => {
    const args = join(directory, "args");
    const result = spawnSync("bash", ["--noprofile", "--norc", "-e", "-c", script], {
      env: {
        ...process.env,
        PATH: `${directory}${delimiter}${process.env.PATH}`,
        FAKE_ARGS: args,
        CONFIG: ".github/incremental-ci.json",
        FULL: full,
        GITHUB_ACTION_PATH: resolve(repository, "actions/incremental-ci"),
      },
      encoding: "utf8",
    });
    assert.equal(result.status, 0, result.stderr);
    return (await readFile(args, "utf8")).trim().split("\n").slice(1);
  };
  assert.deepEqual(await argsFor("true"), ["plan", "--config", ".github/incremental-ci.json", "--full"]);
  assert.deepEqual(await argsFor("false"), ["plan", "--config", ".github/incremental-ci.json"]);
  assert.equal(pullRequestContext({}, {}, { full: true }).force, true);

  // The release/v5.0.0 pull request into main: the first run has no history and runs every job.
  const release = prContext({ headRef: "release/v5.0.0" });
  const releasePlan = (options) => planFor(ciConfig, { context: release, ...options });
  const first = await releasePlan({ runs: [] });
  assert.ok(Object.values(first.jobs).every(Boolean));

  const changed = ["docs/quality-ci.md", "CHANGELOG.md"];
  assert.deepEqual((await releasePlan({ changed })).jobs, heavyReused);
  const conclusions = conclusionsFor(ciConfig, { "Rust and playground": "failure" });
  assert.deepEqual((await releasePlan({ changed, conclusions })).jobs, { ...heavyReused, rust: true });
  const site = await releasePlan({ changed: ["apps/site/astro.config.mjs"] });
  assert.deepEqual(site.jobs, { ...heavyReused, site: true });
  const bump = await releasePlan({ changed: ["Cargo.toml"] });
  assert.ok(Object.values(bump.jobs).every(Boolean));

  // Without the forwarded input an earlier commit that passed every job is reused; with it (a
  // manual run), every job runs again.
  const reused = await planFor(ciConfig, { changed: ["docs/quality-ci.md"] });
  assert.deepEqual(reused.jobs, heavyReused);
  const forced = await planFor(ciConfig, {
    context: prContext({ force: true }),
    changed: ["docs/quality-ci.md"],
  });
  assert.equal(forced.full, true);
  assert.deepEqual(forced.jobs, Object.fromEntries(Object.keys(ciConfig.jobs).map((id) => [id, true])));
  assert.equal(forced.reasons.site, "A full run was requested.");
});

test("Platform Compatibility reuses its matrix with a gate of its own", () => {
  const lanes = Object.values(platformConfig.jobs.test.lanes).map((lane) => lane.matrix.os);
  assert.deepEqual(lanes, ["ubuntu-22.04", "xcode-27", "windows-2022"]);
  assert.deepEqual(platformConfig.jobs.test.names, lanes);
  assert.match(platformJobs.test, /matrix: \$\{\{ fromJSON\(needs\.plan\.outputs\.matrix\)\.test \}\}/);
  for (const [key, step] of Object.entries(platformConfig.jobs.test.steps)) {
    assert.ok(
      platformJobs.test.includes(
        `name: ${step.name}\n        if: fromJSON(needs.plan.outputs.checks).test[matrix.lane].${key}\n`,
      ),
    );
  }
  assert.match(platformJobs.test, /^ {4}name: \$\{\{ matrix\.os \}\}\n/m);
  assert.deepEqual(needsOf(platformJobs.test), ["plan"]);
  assert.match(platformJobs.test, /^ {4}if: fromJSON\(needs\.plan\.outputs\.jobs\)\.test\n/m);
  assert.match(
    platformJobs.plan,
    /uses: \.\/actions\/incremental-ci\n +with:\n +config: \.github\/platform-compatibility-ci\.json\n/,
  );
  assert.match(platformJobs.gate, /^ {4}name: Platform compatibility\n/m);
  assert.match(platformJobs.gate, /^ {4}if: always\(\)\n/m);
  assert.deepEqual(needsOf(platformJobs.gate), ["plan", "test"]);
  assert.match(
    platformJobs.gate,
    /uses: \.\/actions\/incremental-ci\n +with:\n +command: gate\n +needs: \$\{\{ toJSON\(needs\) \}\}\n/,
  );

  // Every input that reruns the matrix also starts the workflow.
  const triggers = platformWorkflow
    .split("    paths:\n")[1]
    .split("  workflow_dispatch")[0]
    .split("\n")
    .filter((line) => line.startsWith("      - "))
    .map((line) => line.slice(8).replace(/^"|"$/g, ""));
  const paths = [
    ...platformConfig.jobs.test.paths,
    ...Object.values(platformConfig.jobs.test.steps).flatMap((step) => step.paths),
  ];
  for (const path of [...paths, ...platformConfig.shared, ".github/platform-compatibility-ci.json", platformPath]) {
    assert.ok(triggers.includes(path), path);
  }
  for (const path of paths.filter((item) => !item.includes("*"))) {
    assert.ok(existsSync(resolve(repository, path)), path);
  }
  for (const command of [
    "cargo test --locked --package quality",
    "pnpm --filter @quality/action test",
    "node --test scripts/npm-launcher.test.mjs scripts/install-ps1.test.mjs",
  ]) {
    assert.ok(platformJobs.test.includes(command), command);
  }
});

test("Platform Compatibility follow-ups rerun the matrix only when it reads a change", async () => {
  const reused = await planFor(platformConfig, {
    changed: ["apps/site/src/pages/index.astro", "docs/a.md", "scripts/stack-update.mjs"],
  });
  assert.deepEqual(reused.jobs, { test: false });
  await Promise.all(
    [
      "npm/quality.js",
      "install.ps1",
      "Cargo.lock",
      "rust-toolchain.toml",
      "crates/quality-cli/src/main.rs",
      "scripts/install-ps1.test.mjs",
      "scripts/validation-helper.test.mjs",
      ".github/platform-compatibility-ci.json",
      "quality.yml",
    ].map(async (file) => {
      const result = await planFor(platformConfig, { changed: [file] });
      assert.deepEqual(result.jobs, { test: true }, file);
    }),
  );
  const failedLane = await planFor(platformConfig, {
    changed: ["docs/a.md"],
    conclusions: conclusionsFor(platformConfig, { "windows-2022": "failure" }),
  });
  assert.deepEqual(failedLane.jobs, { test: true });
  assert.deepEqual(failedLane.matrix.test.include, [{ lane: "windows", os: "windows-2022" }]);
  const deployment = ["actions/reuse-site/action.yml", "actions/reuse-site/find.sh"];
  assert.deepEqual((await planFor(platformConfig, { changed: deployment })).jobs, { test: false });
  const launcher = await planFor(platformConfig, { changed: ["install.ps1", ...deployment] });
  assert.deepEqual(launcher.steps.test.linux, { cli: false, action: false, launcher: true, types: false });
  // GitHub reports a matrix skipped by its condition once, under the job id.
  const skipped = await planFor(platformConfig, {
    runs: [
      {
        id: 850,
        sha: skippedHead,
        conclusions: { plan: "success", test: "skipped", "Platform compatibility": "success" },
      },
      { id: 800, sha: previous, conclusions: conclusionsFor(platformConfig), changed: ["docs/a.md"] },
    ],
  });
  assert.deepEqual(skipped.jobs, { test: false });

  // The test job's name is ${{ matrix.os }}, so a matrix skipped as a whole is reported once as
  // "matrix.os". Consecutive skips reach back to the last trusted lane results, and never pass alone.
  assert.equal(platformConfig.jobs.test.skippedName, "matrix.os");
  const matrixSkipped = (id, sha) => ({
    id,
    sha,
    conclusions: { plan: "success", "matrix.os": "skipped", "Platform compatibility": "success" },
  });
  const afterSkips = (oldest) =>
    planFor(platformConfig, {
      runs: [
        matrixSkipped(870, "f".repeat(40)),
        matrixSkipped(850, skippedHead),
        { id: 800, sha: previous, ...oldest },
      ],
    });
  const twice = await afterSkips({ conclusions: conclusionsFor(platformConfig), changed: ["docs/a.md"] });
  assert.deepEqual(twice.jobs, { test: false });
  assert.match(twice.units.test[0].reason, /Reusing the success of ccccccc in run 800/);
  const earlierFailure = await afterSkips({
    conclusions: conclusionsFor(platformConfig, { "xcode-27": "failure" }),
    changed: ["docs/a.md"],
  });
  assert.deepEqual(earlierFailure.matrix.test.include, [{ lane: "mac", os: "xcode-27" }]);
  const changedSince = await afterSkips({ conclusions: conclusionsFor(platformConfig), changed: ["install.ps1"] });
  assert.deepEqual(changedSince.jobs, { test: true });
  assert.equal(changedSince.matrix.test.include.length, 3);
  const onlySkips = await planFor(platformConfig, { runs: [matrixSkipped(850, skippedHead)] });
  assert.deepEqual(onlySkips.jobs, { test: true });
  assert.equal(onlySkips.matrix.test.include.length, 3);

  const manual = await planFor(platformConfig, { context: prContext({ eventName: "workflow_dispatch" }), runs: [] });
  assert.equal(manual.full, true);
  assert.deepEqual(manual.jobs, { test: true });
  assert.equal(manual.matrix.test.include.length, 3);
  assert.ok(Object.values(manual.steps.test).every((steps) => Object.values(steps).every(Boolean)));
});

for (const config of [ciConfig, platformConfig]) {
  test(`${config.workflow} rejects older successes across a base change`, async () => {
    assert.equal(config.baseFromPlanStep, true);
    const passed = { conclusions: conclusionsFor(config), changed: ["docs/quality-ci.md"] };
    const moved = await planFor(config, {
      runs: [
        { ...passed, id: 850, sha: skippedHead, runBase: "f".repeat(40) },
        { ...passed, id: 800, sha: previous },
      ],
    });
    assert.ok(Object.values(moved.jobs).every(Boolean));
    assert.match(Object.values(moved.reasons).join("\n"), /against the same base/);
  });
}

test("the planner skips the unused store and browser cache hits still install Chromium", () => {
  const { plan: planner, site } = parse(ciWorkflow).jobs;
  const setup = planner.steps.find((entry) => entry.uses === "./actions/setup-pnpm");
  assert.equal(setup.with.install, "false");
  assert.equal(setup.with.cache, "false");
  const index = site.steps.findIndex((entry) => entry.name === "Cache Chromium");
  assert.ok(index >= 0);
  const cache = site.steps[index];
  assert.match(cache.with.key, /runner.os.*runner.arch.*pnpm-lock\.yaml/u);
  assert.equal(cache.with.path, "~/.cache/ms-playwright");
  const install = site.steps[index + 1];
  assert.equal(cache.if, install.if);
  assert.equal(install.if, "contains(fromJSON(needs.plan.outputs.nodes).site, 'site-browser')");
  assert.match(install.run, /playwright install --with-deps chromium/u);
});

test("CodeQL prepares Rust concurrently and still scans both languages on every PR to main", () => {
  const workflow = parse(read(".github/workflows/codeql.yml"));
  assert.deepEqual(workflow.on.pull_request, { branches: ["main"] });
  assert.deepEqual(workflow.on.push, { branches: ["main"] });
  assert.ok(workflow.on.schedule.length > 0);
  assert.ok(Object.hasOwn(workflow.on, "workflow_dispatch"));
  const job = workflow.jobs.analyze;
  assert.equal(job.name, `Analyze \${{ matrix.language }}`);
  assert.deepEqual(job.strategy.matrix, { language: ["javascript-typescript", "rust"] });
  assert.equal(job.strategy["fail-fast"], false);
  assert.equal(job.if, undefined);
  assert.equal(job["continue-on-error"], undefined);
  const [checkout, prepare, init, wait, analyze] = job.steps;
  assert.match(checkout.uses, /^actions\/checkout@/);
  assert.deepEqual(checkout.with, { "persist-credentials": false });
  for (const step of [checkout, init, analyze]) assert.equal(step.if, undefined);
  for (const step of job.steps) assert.equal(step["continue-on-error"], undefined);
  assert.equal(prepare.if, "matrix.language == 'rust'");
  assert.equal(wait.if, prepare.if);
  assert.match(prepare.run, /cargo fetch --locked --target/);
  assert.match(wait.run, /show_rust_prep_log\(\) \{\s+cat "\$RUNNER_TEMP\/rust-prep\.log"\s+\}/);
  assert.match(wait.run, /trap show_rust_prep_log EXIT\s+timeout 180/);
  assert.doesNotMatch(wait.run, /trap '/);
  assert.match(wait.run, /rust-prep\.status.* = 0/);
  assert.match(init.uses, /^github\/codeql-action\/init@/);
  assert.deepEqual(init.with, { languages: `\${{ matrix.language }}`, "build-mode": "none" });
  assert.match(analyze.uses, /^github\/codeql-action\/analyze@/);
  assert.equal(analyze.with, undefined);
});
