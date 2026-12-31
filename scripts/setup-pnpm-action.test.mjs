import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { chmod, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import test from "node:test";

const actionPath = "actions/setup-pnpm/action.yml";
const documentationPath = "apps/site/src/content/docs/github-actions.md";
const reusableWorkflowPath = ".github/workflows/reusable-pnpm-ci.yml";
const deployWorkflowPath = ".github/workflows/reusable-deploy.yml";

test("the shared pnpm action forwards its registry URL through every Node setup path", async () => {
  const action = await readFile(actionPath, "utf8");
  const registryForwards = action.match(/^\s+registry-url: \$\{\{ inputs\.registry-url \}\}$/gm)?.length ?? 0;

  assert.match(action, /^ {2}registry-url:\n {4}description: .+$/m);
  assert.equal(registryForwards, 4);
});

test("shared pnpm automation offers an opt-in, revision-safe task cache", async () => {
  const [action, reusableWorkflow] = await Promise.all([
    readFile(actionPath, "utf8"),
    readFile(reusableWorkflowPath, "utf8"),
  ]);

  for (const contents of [action, reusableWorkflow]) {
    assert.match(contents, /task-cache-path:/);
    assert.match(contents, /task-cache-key:/);
    assert.match(contents, /task-cache-config-path:/);
    assert.match(contents, /uses: actions\/cache@55cc8345863c7cc4c66a329aec7e433d2d1c52a9/);
    assert.match(contents, /\$\{\{ github\.sha \}\}/);
    assert.match(contents, /\$\{\{ runner\.arch \}\}/);
    assert.match(contents, /hashFiles\(inputs\.node-version-file\)/);
    assert.match(contents, /node-\$\{\{ inputs\.node-version \}\}-\$\{\{ hashFiles\(inputs\.node-version-file\) \}\}-/);
  }

  assert.match(action, /task-cache-hit:/);
});

test("the registry documentation keeps credentials in the consuming workflow", async () => {
  const [documentation, deployWorkflow] = await Promise.all([
    readFile(documentationPath, "utf8"),
    readFile(deployWorkflowPath, "utf8"),
  ]);
  const pin = deployWorkflow.match(/santi020k\/quality\/actions\/setup-pnpm@[0-9a-f]{40} # .+$/m)?.[0];

  assert.ok(pin, `${deployWorkflowPath} must pin setup-pnpm to a full commit SHA`);
  const examples = documentation.match(/^- uses: santi020k\/quality\/actions\/setup-pnpm@[0-9a-f]{40}\b.*$/gm) ?? [];
  assert.deepEqual(examples, [`- uses: ${pin}`, `- uses: ${pin}`]);
  assert.match(documentation, /registry-url: https:\/\/registry\.npmjs\.org/);
  assert.match(documentation, /NODE_AUTH_TOKEN: \$\{\{ secrets\.NPM_TOKEN \}\}/);
  assert.match(documentation, /dependency installation also requires a\nprivate registry/);
  assert.match(documentation, /task-cache-path: \.turbo\/cache/);
  assert.match(documentation, /task-cache-key: quality/);
});

test("manual release and deployment runs require the main branch", async () => {
  const workflows = [
    { path: ".github/workflows/release.yml", entryJobs: ["prepare"] },
    { path: ".github/workflows/deploy-site.yml", entryJobs: ["build", "prepare-deploy-toolchain"] },
  ];

  for (const { path, entryJobs } of workflows) {
    const contents = await readFile(path, "utf8");
    assert.match(contents, /^ {2}workflow_dispatch:/m);
    const jobs = contents.slice(contents.indexOf("\njobs:\n")).split(/(?=^ {2}[a-z][a-z-]*:\n)/m);
    for (const name of entryJobs) {
      const job = jobs.find((section) => section.startsWith(`  ${name}:\n`));
      assert.ok(job, `${path} must declare the ${name} entry job`);
      assert.match(job, /^ {4}if: github\.ref == 'refs\/heads\/main'(?: && needs\.plan\.outputs\.deploy == 'true')?$/m);
    }
  }
});

test("Rust audits reject warnings without giving pull requests write credentials", async () => {
  const workflow = await readFile(".github/workflows/rust-audit.yml", "utf8");
  assert.match(workflow, /permissions:\n {2}contents: read\n/);
  assert.doesNotMatch(workflow, /: write|secrets\.|rustsec\/audit-check|--ignore/);
  assert.match(workflow, /cargo install cargo-audit --locked --version 0\.23\.0/);
  assert.match(workflow, /test "\$\(cargo-audit --version\)" = "cargo-audit 0\.23\.0"/);
  assert.doesNotMatch(workflow, /cargo audit --version/);
  assert.match(workflow, /cargo audit --file Cargo\.lock --deny warnings/);
});

test("the release pull request job gives its token only to the step that pushes", async () => {
  const workflow = await readFile(".github/workflows/release-pr.yml", "utf8");
  const steps = workflow.split(/(?=^ {6}- )/m).slice(1);
  const last = steps.at(-1);
  assert.match(steps[1], /for note in \.changeset\/\*\.md/);
  assert.match(
    steps[2],
    /if: &prepare-release github.event_name == 'workflow_dispatch' \|\| steps.notes.outputs.pending == 'true'/,
  );
  for (const step of steps.slice(3)) assert.match(step, /if: \*prepare-release/);
  assert.match(steps[0], /uses: actions\/checkout@[0-9a-f]{40} .*\n(?: {8}.*\n)*? {10}persist-credentials: false\n/);
  for (const step of steps.slice(0, -1)) {
    assert.doesNotMatch(step, /github\.token|secrets\.|GH_TOKEN|GITHUB_TOKEN/);
  }
  assert.match(workflow, /run: pnpm install --frozen-lockfile --ignore-scripts\n/);
  assert.match(steps.at(-2), /run: cargo build --locked --quiet --package quality\n/);
  assert.match(last, /GH_TOKEN: \$\{\{ github\.token \}\}\n/);
  assert.match(last, /npm_config_ignore_scripts: "true"\n/);
  assert.match(last, /gh auth setup-git\n\s+target\/debug\/quality release pr\n/);
  assert.doesNotMatch(last, /cargo (?:run|build)/);
});

test("ordinary PRs use their actual base while release and manual CI stay full", async () => {
  const workflow = await readFile(".github/workflows/ci.yml", "utf8");
  assert.match(workflow, /branches: \[main, "release\/v\*"\]/);
  assert.match(workflow, /QUALITY_CI_BASE: \$\{\{ github\.event\.pull_request\.base\.sha \}\}/);
  assert.match(workflow, /QUALITY_CI_FULL: \$\{\{ github\.event_name == 'workflow_dispatch' \}\}\n/);
  assert.match(
    workflow,
    /QUALITY_CI_FULL_GRAPH:.*github\.event_name == 'workflow_dispatch'.*startsWith\(github\.head_ref, 'release\/'\)/,
  );
  assert.match(workflow, /"\$HEAD_BRANCH" == release\/\* \]\]; then\n\s+cargo run .* -- release check\n/);
  assert.match(workflow, /release status --since "\$QUALITY_CI_BASE" --format markdown >> "\$GITHUB_STEP_SUMMARY"/);
  // A release PR plans the full graph, yet its follow-up commits still reuse passed jobs: only
  // manual runs, full labels and unreadable history force every job, and release checks stay fresh.
  assert.match(workflow, /uses: \.\/actions\/incremental-ci\n/);
  assert.doesNotMatch(workflow, /INCREMENTAL_CI_FULL|incremental-ci\.mjs plan --full/);
  const config = JSON.parse(await readFile(".github/incremental-ci.json", "utf8"));
  assert.equal(config.jobs.release.fresh, true);
  assert.equal(config.impact, "quality-impact.json");
});

test("the workflows that Quality starts on its release pull request accept it", async () => {
  const config = await readFile("quality.yml", "utf8");
  const checks = config.match(/^ {2}checks: \[(.+)\]$/m)?.[1].split(", ") ?? [];
  assert.deepEqual(checks, ["ci.yml", "codeql.yml", "pr-title.yml"]);
  const workflows = await Promise.all(checks.map((name) => readFile(`.github/workflows/${name}`, "utf8")));
  for (const workflow of workflows) {
    assert.match(workflow, /^ {2}workflow_dispatch:/m);
  }
  assert.match(await readFile(".github/workflows/release-pr.yml", "utf8"), /^ {6}actions: write$/m);
});

test("the PR title check builds Quality from the trusted base revision only", async () => {
  const workflow = await readFile(".github/workflows/pr-title.yml", "utf8");
  // Quality checks its own titles with its in-development CLI, built from already merged code.
  const checkouts = workflow.match(/uses: actions\/checkout@[^\n]+\n(?: {8}.+\n)+/g) ?? [];
  assert.equal(checkouts.length, 1);
  assert.match(checkouts[0], /ref: \$\{\{ steps\.policy\.outputs\.base \}\}\n/);
  assert.match(checkouts[0], /persist-credentials: false\n/);
  // The head identifies a prior verdict only. Never use it to select code or policy.
  const [lookup, validation] = workflow.split("      - name: Resolve the pull request base revision");
  assert.ok(validation);
  assert.deepEqual(
    lookup.split("\n").filter((line) => line.includes("pull_request.head")),
    [
      `          HEAD_SHA: \${{ github.event.pull_request.head.sha }}`,
      `          HEAD_REPO: \${{ github.event.pull_request.head.repo.full_name }}`,
    ],
  );
  assert.doesNotMatch(lookup, /uses:|git checkout|git fetch/);
  assert.doesNotMatch(validation, /pull_request\.head|HEAD_SHA|HEAD_REPO/);
  assert.doesNotMatch(workflow, /pull_request_target|github\.sha|github\.head_ref/);
  assert.doesNotMatch(workflow, /uses: \.\//, "A local Action would load the pull request's files.");
  assert.doesNotMatch(workflow, /actions\/cache|npm exec|@santi020k\/quality@/);
  assert.match(workflow, /\[\[ "\$\(git rev-parse HEAD\)" == "\$BASE" \]\] \|\| exit 1\n/);
  assert.match(workflow, /cargo build --locked --quiet --package quality\n/);
  assert.match(workflow, /target\/debug\/quality commit check --message="\$PR_TITLE"/);
});

test("the reusable PR title check reads the base branch rules and can check out private repositories", async () => {
  const workflow = await readFile(".github/workflows/reusable-pr-title.yml", "utf8");
  assert.match(
    workflow,
    /sparse-checkout: \|\n {12}\/package\.json\n {12}\/\.commitlintrc\*\n {12}\/\$\{\{ inputs\.version-file \}\}\n/,
  );
  assert.match(workflow, /permissions:\n {6}contents: read\n {6}pull-requests: read\n/);
  assert.match(workflow, /quality commit check --message="\$PR_TITLE"/);
  // One exact release, or the base revision's pin; ranges are gone.
  assert.match(workflow, /^ {6}version:\n/m);
  assert.match(workflow, /^ {6}version-file:\n {8}description: .+\n {8}default: \.quality-version\n/m);
  assert.doesNotMatch(workflow, /quality-range|QUALITY_RANGE|quality-version:/);
});

test("CodeQL refreshes the default branch baseline after merges", async () => {
  const workflow = await readFile(".github/workflows/codeql.yml", "utf8");
  assert.match(workflow, /on:\n {2}push:\n {4}branches: \[main\]\n {2}pull_request:/);
});

test("shared pnpm automation restores caches without letting other refs save them", async () => {
  const [action, reusableWorkflow] = await Promise.all([
    readFile(actionPath, "utf8"),
    readFile(reusableWorkflowPath, "utf8"),
  ]);
  const defaultBranch = "github.ref == format('refs/heads/{0}', github.event.repository.default_branch)";

  for (const contents of [action, reusableWorkflow]) {
    for (const input of [
      "cache-save",
      "task-cache-save",
      "quality-cache",
      "quality-cache-path",
      "quality-cache-key",
      "quality-cache-save",
      "playwright-browsers",
    ]) {
      assert.match(contents, new RegExp(`^\\s+${input}:$`, "m"));
    }
    assert.equal(contents.match(/uses: actions\/cache\/restore@55cc8345863c7cc4c66a329aec7e433d2d1c52a9/g)?.length, 3);
    assert.ok(contents.includes(`inputs.task-cache-save == 'default-branch' && !(${defaultBranch})`));
    assert.ok(contents.includes(`inputs.quality-cache-save != 'always' && !(${defaultBranch})`));
    assert.match(contents, /pnpm exec playwright --version/);
    assert.match(
      contents,
      /key: playwright-\$\{\{ runner\.os \}\}-\$\{\{ runner\.arch \}\}-\$\{\{ steps\.playwright\.outputs\.version \}\}-\$\{\{ inputs\.playwright-browsers \}\}/,
    );
  }

  assert.match(action, /^ {2}task-cache-save:\n {4}description: .+\n {4}default: always$/m);
  assert.match(action, /^ {2}quality-cache:\n {4}description: .+\n {4}default: "false"$/m);
  assert.match(reusableWorkflow, /^ {6}task-cache-save:\n {8}description: .+\n {8}default: default-branch$/m);
  assert.match(reusableWorkflow, /^ {6}quality-cache:\n {8}description: .+\n {8}default: true$/m);
  for (const output of ["quality-cache-hit", "playwright-version", "playwright-cache-hit"]) {
    assert.match(action, new RegExp(`^  ${output}:$`, "m"));
  }
});

test("the reusable workflow can check only pull-request changes with a pinned Quality", async () => {
  const [reusableWorkflow, documentation] = await Promise.all([
    readFile(reusableWorkflowPath, "utf8"),
    readFile(documentationPath, "utf8"),
  ]);

  assert.match(reusableWorkflow, /^ {6}pull-request-command:$/m);
  assert.match(reusableWorkflow, /^ {6}version:$/m);
  assert.match(reusableWorkflow, /^ {6}version-file:$/m);
  assert.doesNotMatch(reusableWorkflow, /quality-version:|inputs\.quality-version/);
  assert.match(
    reusableWorkflow,
    /QUALITY_CI_COMMAND: \$\{\{ github\.event_name == 'pull_request' && inputs\.pull-request-command != '' && inputs\.pull-request-command \|\| inputs\.command \}\}/,
  );
  assert.match(
    reusableWorkflow,
    /QUALITY_BASE_REF: \$\{\{ github\.base_ref && format\('origin\/\{0\}', github\.base_ref\) \|\| '' \}\}/,
  );
  assert.match(
    reusableWorkflow,
    /QUALITY_PR_BASE_SHA: \$\{\{ github\.event_name == 'pull_request' && inputs\.pull-request-command != '' && github\.event\.pull_request\.base\.sha \|\| '' \}\}/,
  );
  assert.ok(reusableWorkflow.includes('export TURBO_SCM_BASE="$QUALITY_PR_BASE_SHA" TURBO_SCM_HEAD="$GITHUB_SHA"'));
  // setup-quality-action.test.mjs runs the resolver against the shared one.
  assert.ok(
    reusableWorkflow.includes(
      "if: inputs.version != '' || inputs.version-file != '' || inputs.command == '' || inputs.command == 'quality check --full --require-checks'",
    ),
  );
  assert.match(reusableWorkflow, /^ {6}command:\n {8}description: .+\n {8}default: ""$/m);
  assert.match(reusableWorkflow, /^ {6}fetch-depth:\n {8}description: .+\n {8}default: 0$/m);
  assert.ok(reusableWorkflow.includes("export QUALITY_VERSION_FILE=.quality-version"));
  assert.ok(reusableWorkflow.includes('export QUALITY_VERSION="$QUALITY_DEFAULT_VERSION"'));
  assert.match(reusableWorkflow, /if: steps\.quality-release\.outputs\.version != '' && runner\.os != 'Windows'/);
  assert.match(reusableWorkflow, /installed="\$\("\$HOME\/\.local\/bin\/quality" --version\)"/);
  const windowsInstall = reusableWorkflow.split("- name: Install quality on Windows\n")[1]?.split("- name:")[0];
  assert.ok(windowsInstall);
  assert.match(windowsInstall, /if: steps\.quality-release\.outputs\.version != '' && runner\.os == 'Windows'/);
  assert.match(windowsInstall, /\$installed -ne "quality \$env:QUALITY_VERSION"/);
  assert.match(windowsInstall, /shell: pwsh/);
  assert.match(windowsInstall, /quality-x86_64-pc-windows-msvc\.zip/);
  const checksum = windowsInstall.indexOf("Get-FileHash -LiteralPath $archive -Algorithm SHA256");
  assert.ok(checksum > 0 && windowsInstall.indexOf("Expand-Archive") > checksum);
  assert.match(windowsInstall, /Add-Content -LiteralPath \$env:GITHUB_PATH -Value \$install/);

  assert.match(documentation, /### Recommended consumer workflow/);
  assert.match(documentation, /cancel-in-progress: \$\{\{ github\.event_name == 'pull_request' \}\}/);
  assert.match(documentation, /pull-request-command: quality check --changed "\$QUALITY_BASE_REF" --require-checks/);
  assert.match(documentation, /task-cache-save: default-branch/);
  assert.match(documentation, /quality-cache: true/);
});

function assertQualityCacheStep(step) {
  const prefix = `quality-cache-v2-\${{ runner.os }}-\${{ runner.arch }}-node-\${{ steps.quality-cache-path.outputs.node-version }}-\${{ steps.quality-cache-path.outputs.namespace }}-`;
  assert.ok(step.includes(`path: \${{ steps.quality-cache-path.outputs.path }}`));
  assert.equal(step.match(/^\s+key: (.+)$/m)?.[1], `${prefix}\${{ github.sha }}`);
  // No fallback may restore a pass from another Node release or namespace.
  assert.equal(step.split("restore-keys: |\n")[1]?.trim(), prefix);
}

function qualityCacheOutputs(path, key) {
  const namespace = createHash("sha256").update(key).digest("hex");
  return `path=${path}\nnode-version=${process.version}\nnamespace=${namespace}\n`;
}

test("the composite action restores the Quality cache for the installed Node.js and working directory", async (t) => {
  const action = await readFile(actionPath, "utf8");
  const steps = action.split(/(?=^ {4}- name: )/m);
  const step = (name) => {
    const contents = steps.find((part) => part.startsWith(`    - name: ${name}\n`));
    assert.ok(contents, `Missing ${name} step`);
    return contents;
  };
  const cachePath = step("Resolve Quality result cache path");
  assert.match(action, /^ {2}quality-cache-path:\n {4}description: .+\n {4}default: ""$/m);
  assert.match(cachePath, /if: inputs\.quality-cache == 'true'\n/);
  assert.ok(cachePath.includes(`QUALITY_CACHE_KEY: \${{ inputs.quality-cache-key }}`));
  for (const name of ["Restore and save Quality result cache", "Restore Quality result cache"]) {
    assertQualityCacheStep(step(name));
  }

  const directory = await mkdtemp(join(tmpdir(), "setup-pnpm-cache-path-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const workspace = join(directory, "checkout");
  const output = join(directory, "output");
  const environment = join(directory, "environment");
  const script = cachePath.split("      run: |\n")[1];
  assert.ok(script, "Missing shell script");
  for (const [workingDirectory, override, key, expected] of [
    [".", "", "quality", join(workspace, ".quality", "cache")],
    [".", "", "quality-web", join(workspace, ".quality", "cache")],
    ["apps/web", "", "quality", join(workspace, "apps", "web", ".quality", "cache")],
    ["apps/web", "shared/cache", "web\nother=output", join(workspace, "shared", "cache")],
  ]) {
    await Promise.all([writeFile(output, ""), writeFile(environment, "")]);
    const result = spawnSync("bash", ["--noprofile", "--norc", "-e", "-o", "pipefail", "-c", script], {
      env: {
        ...process.env,
        GITHUB_ENV: environment,
        GITHUB_OUTPUT: output,
        GITHUB_WORKSPACE: workspace,
        QUALITY_CACHE_KEY: key,
        QUALITY_CACHE_PATH: override,
        QUALITY_WORKING_DIRECTORY: workingDirectory,
      },
      encoding: "utf8",
    });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(await readFile(output, "utf8"), qualityCacheOutputs(expected, key));
    assert.equal(await readFile(environment, "utf8"), `QUALITY_CACHE_DIR=${expected}\n`);
  }
});

test("the composite action caches Playwright browsers in the directory used by the installer", async (t) => {
  const action = await readFile(actionPath, "utf8");
  const steps = action.split(/(?=^ {4}- name: )/m);
  const step = (name) => {
    const contents = steps.find((part) => part.startsWith(`    - name: ${name}\n`));
    assert.ok(contents, `Missing ${name} step`);
    return contents;
  };
  const resolveStep = step("Resolve Playwright version");
  for (const name of ["Resolve Playwright version", "Install Playwright browsers"]) {
    assert.ok(step(name).includes(`working-directory: \${{ inputs.working-directory }}`));
  }
  assert.match(
    step("Restore Playwright browsers"),
    /if: inputs\.playwright-browsers != '' && steps\.playwright\.outputs\.path != ''\n/,
  );
  assert.ok(step("Restore Playwright browsers").includes(`path: \${{ steps.playwright.outputs.path }}`));
  const script = resolveStep.split("      run: |\n")[1];
  assert.ok(script, "Missing shell script");

  const directory = await realpath(await mkdtemp(join(tmpdir(), "setup-pnpm-playwright-")));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const bin = join(directory, "bin");
  const project = join(directory, "apps", "site");
  const output = join(directory, "output");
  const environment = join(directory, "environment");
  await mkdir(bin);
  await writeFile(join(bin, "pnpm"), '#!/bin/sh\necho "Version 1.2.3"\n');
  await chmod(join(bin, "pnpm"), 0o755);
  // pnpm keeps playwright-core out of the project's own node_modules; reach it through its dependents.
  const playwrightTest = join(project, "node_modules", "@playwright", "test");
  const playwright = join(playwrightTest, "node_modules", "playwright");
  const core = join(playwright, "node_modules", "playwright-core");
  for (const [packageDirectory, name, version] of [
    [project, "consumer", "0.0.0"],
    [playwrightTest, "@playwright/test", "1.2.3"],
    [playwright, "playwright", "1.2.3"],
    [core, "playwright-core", "1.2.3"],
  ]) {
    await mkdir(packageDirectory, { recursive: true });
    await writeFile(join(packageDirectory, "package.json"), JSON.stringify({ name, version }));
  }

  const run = async (browsersPath, cwd = project) => {
    await Promise.all([writeFile(output, ""), writeFile(environment, "")]);
    const result = spawnSync("bash", ["--noprofile", "--norc", "-e", "-o", "pipefail", "-c", script], {
      cwd,
      env: {
        ...process.env,
        DEFAULT_BROWSERS_PATH: join(directory, "default-browsers"),
        GITHUB_ENV: environment,
        GITHUB_OUTPUT: output,
        PATH: `${bin}${delimiter}${process.env.PATH}`,
        // An empty value behaves like an unset one, as it does for `${PLAYWRIGHT_BROWSERS_PATH:-...}`.
        PLAYWRIGHT_BROWSERS_PATH: browsersPath,
      },
      encoding: "utf8",
    });
    assert.equal(result.status, 0, result.stderr);
    return {
      stdout: result.stdout,
      output: await readFile(output, "utf8"),
      environment: await readFile(environment, "utf8"),
    };
  };

  const defaultRun = await run("");
  assert.equal(defaultRun.output, `version=1.2.3\npath=${join(directory, "default-browsers")}\n`);
  assert.equal(defaultRun.environment, `PLAYWRIGHT_BROWSERS_PATH=${join(directory, "default-browsers")}\n`);

  const customRun = await run(join(directory, "custom"));
  assert.equal(customRun.output, `version=1.2.3\npath=${join(directory, "custom")}\n`);
  assert.equal(customRun.environment, `PLAYWRIGHT_BROWSERS_PATH=${join(directory, "custom")}\n`);

  for (const relative of [".local-browsers", "../shared browsers"]) {
    const nested = await run(relative);
    const expected = join(project, relative);
    assert.equal(nested.output, `version=1.2.3\npath=${expected}\n`);
    assert.equal(nested.environment, `PLAYWRIGHT_BROWSERS_PATH=${expected}\n`);
  }

  const packageLocal = await run("0");
  assert.equal(packageLocal.output, `version=1.2.3\npath=${join(core, ".local-browsers")}\n`);
  assert.equal(packageLocal.environment, "PLAYWRIGHT_BROWSERS_PATH=0\n");

  await writeFile(join(core, "package.json"), JSON.stringify({ name: "playwright-core", version: "9.9.9" }));
  for (const cwd of [project, directory]) {
    const unresolved = await run("0", cwd);
    assert.equal(unresolved.output, "version=1.2.3\npath=\n");
    assert.equal(unresolved.environment, "PLAYWRIGHT_BROWSERS_PATH=0\n");
    assert.match(unresolved.stdout, /::warning::Could not resolve playwright-core 1\.2\.3/);
  }
});

test("the reusable workflow bounds the Quality cache before it is saved", async () => {
  const reusableWorkflow = await readFile(reusableWorkflowPath, "utf8");
  const prune = reusableWorkflow.indexOf("- name: Prune Quality result cache");
  const command = reusableWorkflow.indexOf("- name: Run repository command");

  assert.ok(command > 0 && prune > command, "pruning must follow the repository command");
  assert.match(
    reusableWorkflow,
    /if: always\(\) && inputs\.quality-cache && steps\.quality-cache-path\.outputs\.path != ''\n/,
  );
  assert.match(reusableWorkflow, /quality cache prune \|\| true/);
});

test("only omitted commands default to changed checks on pull requests", async (t) => {
  const workflow = await readFile(reusableWorkflowPath, "utf8");
  const script = workflow.split("- name: Run repository command\n")[1]?.split("- name:")[0].split("run: |\n")[1];
  assert.ok(script);
  const bin = await mkdtemp(join(tmpdir(), "quality-ci-command-"));
  t.after(() => rm(bin, { recursive: true, force: true }));
  await writeFile(join(bin, "quality"), '#!/bin/sh\necho "$*"\n', { mode: 0o755 });
  const full = "check --full --require-checks";
  for (const [base, command, expected] of [
    ["origin/main", `quality ${full}`, full],
    ["origin/main", "", "check --changed origin/main --require-checks"],
    ["", "", full],
  ]) {
    const result = spawnSync("bash", ["-euo", "pipefail", "-c", script], {
      encoding: "utf8",
      env: {
        PATH: `${bin}${delimiter}${process.env.PATH}`,
        QUALITY_CI_COMMAND: command,
        QUALITY_BASE_REF: base,
        QUALITY_PR_BASE_SHA: "",
        RESOLVED_QUALITY_CACHE_DIR: "",
      },
    });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout.trim(), expected);
  }
});

test("the reusable workflow scopes the Quality cache by installed Node.js and shares its path with pruning", async (t) => {
  const workflow = await readFile(reusableWorkflowPath, "utf8");
  const steps = workflow.split(/(?=^ {6}- name: )/m);
  const step = (name) => {
    const contents = steps.find((part) => part.startsWith(`      - name: ${name}\n`));
    assert.ok(contents, `Missing ${name} step`);
    return contents;
  };
  const cachePath = step("Resolve Quality result cache path");
  const directoryOutput = `\${{ steps.quality-cache-path.outputs.path }}`;
  const command = step("Run repository command");
  assert.match(workflow, /^ {6}quality-cache-path:\n {8}description: .+\n {8}default: ""$/m);
  assert.match(cachePath, /if: inputs\.quality-cache\n/);
  assert.ok(cachePath.includes(`QUALITY_CACHE_KEY: \${{ inputs.quality-cache-key }}`));
  for (const name of ["Restore and save Quality result cache", "Restore Quality result cache"]) {
    assertQualityCacheStep(step(name));
  }
  assert.ok(command.includes(`RESOLVED_QUALITY_CACHE_DIR: ${directoryOutput}`));
  assert.ok(step("Prune Quality result cache").includes(`QUALITY_CACHE_DIR: ${directoryOutput}`));

  const directory = await mkdtemp(join(tmpdir(), "quality-cache-path-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const workspace = join(directory, "checkout");
  const output = join(directory, "output");
  const run = (contents, env) => {
    const script = contents.split("        run: |\n")[1];
    assert.ok(script, "Missing shell script");
    return spawnSync("bash", ["--noprofile", "--norc", "-e", "-o", "pipefail", "-c", script], {
      env: { ...process.env, ...env },
      encoding: "utf8",
    });
  };
  for (const [workingDirectory, override, key, expected] of [
    [".", "", "quality", join(workspace, ".quality", "cache")],
    [".", "", "quality-web", join(workspace, ".quality", "cache")],
    ["apps/site", "", "quality", join(workspace, "apps", "site", ".quality", "cache")],
    ["apps/site", "shared/cache", "web\nother=output", join(workspace, "shared", "cache")],
    ["apps/site", join(directory, "external cache"), "", join(directory, "external cache")],
  ]) {
    await writeFile(output, "");
    const result = run(cachePath, {
      GITHUB_WORKSPACE: workspace,
      GITHUB_OUTPUT: output,
      QUALITY_CACHE_KEY: key,
      QUALITY_WORKING_DIRECTORY: workingDirectory,
      QUALITY_CACHE_PATH: override,
    });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(await readFile(output, "utf8"), qualityCacheOutputs(expected, key));
  }

  await writeFile(output, "");
  const failure = run(cachePath, {
    GITHUB_WORKSPACE: workspace,
    GITHUB_OUTPUT: output,
    QUALITY_WORKING_DIRECTORY: "apps/site",
    QUALITY_CACHE_PATH: "cache\r\nforged=output",
  });
  assert.equal(failure.status, 1);
  assert.match(failure.stderr, /Quality cache path must be a single line/);
  assert.equal(await readFile(output, "utf8"), "");

  const originalCache = join(directory, "existing-cache");
  const nestedCache = join(workspace, "apps", "site", ".quality", "cache");
  for (const [resolved, expected] of [
    ["", originalCache],
    [nestedCache, nestedCache],
  ]) {
    const result = run(command, {
      QUALITY_CI_COMMAND: 'printf "%s\\n" "$QUALITY_CACHE_DIR"',
      QUALITY_PR_BASE_SHA: "",
      QUALITY_CACHE_DIR: originalCache,
      RESOLVED_QUALITY_CACHE_DIR: resolved,
    });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout, `${expected}\n`);
  }
});

test("shared pnpm automation can save the pnpm store only on the default branch", async (t) => {
  const [action, reusableWorkflow] = await Promise.all([
    readFile(actionPath, "utf8"),
    readFile(reusableWorkflowPath, "utf8"),
  ]);
  const defaultBranch = "github.ref == format('refs/heads/{0}', github.event.repository.default_branch)";
  const prefix = `pnpm-store-\${{ runner.os }}-\${{ runner.arch }}-`;
  const key = `${prefix}\${{ hashFiles(inputs.cache-dependency-path) }}`;

  // The standalone action saves on every ref. Shared CI only saves on the default branch.
  assert.match(action, /^ {2}cache-save:\n {4}description: .+\n {4}default: always$/m);
  assert.match(
    reusableWorkflow,
    /^ {6}cache-save:\n {8}description: .+\n {8}default: default-branch\n {8}type: string$/m,
  );

  // With default-branch, actions/setup-node must not cache: it would save the store from every ref.
  const actionNodeSteps = action
    .split(/(?=^ {4}- name: )/m)
    .filter((step) => step.includes("uses: actions/setup-node@"));
  assert.equal(actionNodeSteps.length, 4);
  for (const step of actionNodeSteps) {
    if (step.includes("cache: pnpm")) {
      assert.ok(step.includes("inputs.cache == 'true' && inputs.cache-save != 'default-branch'\n"), step);
    } else {
      assert.ok(step.includes("(inputs.cache != 'true' || inputs.cache-save == 'default-branch')\n"), step);
    }
  }
  assert.doesNotMatch(reusableWorkflow, /^\s+cache: pnpm$/m);
  assert.equal(
    reusableWorkflow.match(/^ {10}cache: \$\{\{ inputs\.cache-save != 'default-branch' && 'pnpm' \|\| '' \}\}$/gm)
      ?.length,
    2,
  );

  for (const [contents, indent, enabled] of [
    [action, "    ", "inputs.cache == 'true' && "],
    [reusableWorkflow, "      ", ""],
  ]) {
    const steps = contents.split(new RegExp(`(?=^${indent}- name: )`, "m"));
    const step = (name) => {
      const found = steps.find((part) => part.startsWith(`${indent}- name: ${name}\n`));
      assert.ok(found, `Missing ${name} step`);
      return found;
    };
    const names = steps.map((part) => part.slice(indent.length + 8, part.indexOf("\n")));
    assert.ok(
      names.indexOf("Restore pnpm store") < names.indexOf("Install frozen workspace dependencies"),
      "the store must be restored before the install",
    );

    const resolve = step("Resolve pnpm store path");
    assert.ok(resolve.includes(`if: ${enabled}inputs.cache-save == 'default-branch'\n`));
    assert.ok(resolve.includes(`LOCKFILE_HASH: \${{ hashFiles(inputs.cache-dependency-path) }}`));
    assert.ok(resolve.includes(`working-directory: \${{ inputs.working-directory }}`));

    // The default branch saves an exact lockfile key and never restores an older store into it.
    const save = step("Restore and save pnpm store");
    assert.ok(save.includes(`if: ${enabled}inputs.cache-save == 'default-branch' && ${defaultBranch}\n`));
    assert.match(save, /uses: actions\/cache@55cc8345863c7cc4c66a329aec7e433d2d1c52a9/);
    assert.equal(save.match(/^\s+key: (.+)$/m)?.[1], key);
    assert.doesNotMatch(save, /restore-keys/);

    // Other refs restore, falling back to the newest default-branch store, and never save.
    const restore = step("Restore pnpm store");
    assert.ok(restore.includes(`if: ${enabled}inputs.cache-save == 'default-branch' && !(${defaultBranch})\n`));
    assert.match(restore, /uses: actions\/cache\/restore@55cc8345863c7cc4c66a329aec7e433d2d1c52a9/);
    assert.equal(restore.match(/^\s+key: (.+)$/m)?.[1], key);
    assert.equal(restore.split("restore-keys: |\n")[1]?.trim(), prefix);
    for (const cacheStep of [save, restore]) {
      assert.ok(cacheStep.includes(`path: \${{ steps.pnpm-store.outputs.path }}`));
    }
  }

  const resolve = action
    .split(/(?=^ {4}- name: )/m)
    .find((step) => step.startsWith("    - name: Resolve pnpm store path\n"));
  const script = resolve?.split("      run: |\n")[1];
  assert.ok(script, "Missing shell script");
  const directory = await mkdtemp(join(tmpdir(), "setup-pnpm-store-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const bin = join(directory, "bin");
  const output = join(directory, "output");
  await mkdir(bin);
  await writeFile(join(bin, "pnpm"), '#!/bin/sh\nprintf "%b" "$FAKE_PNPM_STORE"\n');
  await chmod(join(bin, "pnpm"), 0o755);
  const run = async (store, lockfileHash = "4f2a") => {
    await writeFile(output, "");
    const result = spawnSync("bash", ["--noprofile", "--norc", "-e", "-o", "pipefail", "-c", script], {
      env: {
        ...process.env,
        FAKE_PNPM_STORE: store,
        GITHUB_OUTPUT: output,
        LOCKFILE_HASH: lockfileHash,
        PATH: `${bin}${delimiter}${process.env.PATH}`,
      },
      encoding: "utf8",
    });
    return { ...result, output: await readFile(output, "utf8") };
  };

  const resolved = await run("/home/runner/.local/share/pnpm/store/v10\\n");
  assert.equal(resolved.status, 0, resolved.stderr);
  assert.equal(resolved.output, "path=/home/runner/.local/share/pnpm/store/v10\n");

  // An empty or multi-line answer must not forge extra GITHUB_OUTPUT entries.
  for (const store of ["", "/store\\nforged=output\\n", "/store\\rforged=output"]) {
    const refused = await run(store);
    assert.equal(refused.status, 1);
    assert.match(refused.stdout, /::error::Could not resolve a single-line pnpm store path\./);
    assert.equal(refused.output, "");
  }

  // A cache-dependency-path that matches no file would give every run the same store key.
  const missingLockfile = await run("/store", "");
  assert.equal(missingLockfile.status, 1);
  assert.match(missingLockfile.stdout, /::error::cache-dependency-path matches no file/);
  assert.equal(missingLockfile.output, "");
});
