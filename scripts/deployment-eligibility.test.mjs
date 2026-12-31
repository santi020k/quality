import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { canReuseReleaseCli, deploymentEligibility, githubApi } from "./deployment-eligibility.mjs";

const sha = "a".repeat(40);
const tagSha = "b".repeat(40);
const repository = "fixture/quality";
const context = { repository, sha, version: "2.0.0" };
const mainRef = encodeURIComponent("refs/heads/main");
const versionRef = encodeURIComponent("refs/tags/v2.0.0");
const verifiedRun = {
  id: 12,
  head_sha: tagSha,
  head_branch: "main",
  head_repository: { full_name: repository },
  event: "push",
  conclusion: "success",
};

function fixture(overrides = {}) {
  const responses = {
    [`/repos/${repository}/commits/${mainRef}`]: { sha },
    [`/repos/${repository}/releases/tags/v2.0.0`]: { tag_name: "v2.0.0", draft: false, prerelease: false },
    [`/repos/${repository}/commits/${versionRef}`]: { sha: tagSha },
    [`/repos/${repository}/compare/${tagSha}...${sha}`]: { status: "ahead" },
    [`/repos/${repository}/actions/workflows/release.yml/runs?head_sha=${tagSha}&status=success&per_page=100`]: {
      workflow_runs: [verifiedRun],
    },
    [`/repos/${repository}/actions/runs/12/jobs?filter=latest&per_page=100`]: {
      jobs: [
        { name: "Verify published Action", conclusion: "success" },
        { name: "Promote verified stable release", conclusion: "success" },
      ],
    },
    ...overrides,
  };
  return (path) =>
    Promise.resolve().then(() => {
      assert.ok(Object.hasOwn(responses, path), `Unexpected API request: ${path}`);
      return responses[path];
    });
}

test("documentation after a verified release uses its exact main source SHA", async () => {
  const result = await deploymentEligibility(context, fixture());
  assert.equal(result.eligible, true);
  assert.equal(result.sha, sha);
  assert.equal(result.tagSha, tagSha);
  assert.equal(result.tag, "v2.0.0");
});

test("unpublished versions and stale source revisions wait without deploying", async () => {
  for (const override of [
    { [`/repos/${repository}/releases/tags/v2.0.0`]: null },
    { [`/repos/${repository}/commits/${mainRef}`]: { sha: "c".repeat(40) } },
  ]) {
    assert.equal((await deploymentEligibility(context, fixture(override))).eligible, false);
  }
});

test("a successful workflow with skipped smoke or promotion does not qualify a release", async () => {
  const key = `/repos/${repository}/actions/runs/12/jobs?filter=latest&per_page=100`;
  for (const conclusion of ["skipped", "failure", "cancelled"]) {
    assert.equal(
      (
        await deploymentEligibility(
          context,
          fixture({
            [key]: {
              jobs: [
                { name: "Verify published Action", conclusion },
                { name: "Promote verified stable release", conclusion: "success" },
              ],
            },
          }),
        )
      ).eligible,
      false,
    );
  }
});

test("draft and prerelease versions never replace production documentation", async () => {
  assert.equal((await deploymentEligibility({ ...context, version: "2.0.0-rc.1" }, fixture())).eligible, false);
  for (const release of [
    { tag_name: "v2.0.0", draft: true, prerelease: false },
    { tag_name: "v2.0.0", draft: false, prerelease: true },
    { tag_name: "v3.0.0", draft: false, prerelease: false },
  ]) {
    assert.equal(
      (await deploymentEligibility(context, fixture({ [`/repos/${repository}/releases/tags/v2.0.0`]: release })))
        .eligible,
      false,
    );
  }
});

test("a tag outside the source history fails closed", async () => {
  await assert.rejects(
    deploymentEligibility(
      context,
      fixture({
        [`/repos/${repository}/compare/${tagSha}...${sha}`]: { status: "diverged" },
      }),
    ),
    /not an ancestor/,
  );
});

test("unverified, failed, fork, branch and wrong-commit workflow results cannot qualify a release", async () => {
  const key = `/repos/${repository}/actions/workflows/release.yml/runs?head_sha=${tagSha}&status=success&per_page=100`;
  for (const runs of [
    [],
    [{ ...verifiedRun, conclusion: "failure" }],
    [{ ...verifiedRun, event: "pull_request" }],
    [{ ...verifiedRun, head_sha: sha }],
    [{ ...verifiedRun, head_branch: "release/v2.0.0" }],
    [{ ...verifiedRun, head_repository: { full_name: "fork/quality" } }],
  ]) {
    assert.equal((await deploymentEligibility(context, fixture({ [key]: { workflow_runs: runs } }))).eligible, false);
  }
});

test("API errors fail explicitly without echoing response bodies or credentials", async () => {
  const notFound = await githubApi("/missing", {
    token: "fixture-token",
    request: async () => new Response("", { status: 404 }),
  });
  assert.equal(notFound, null);
  await assert.rejects(
    githubApi("/forbidden", {
      token: "fixture-token",
      request: async () => new Response("private response", { status: 403 }),
    }),
    /^Error: GitHub deployment verification failed \(HTTP 403\)\.$/,
  );
});

function workflowJobs() {
  const workflow = readFileSync(".github/workflows/deploy-site.yml", "utf8");
  const jobs = Object.fromEntries(
    workflow
      .slice(workflow.indexOf("\njobs:\n") + 7)
      .split(/(?=^ {2}[a-z][a-z-]*:\n)/m)
      .map((section) => [section.slice(2, section.indexOf(":")), section]),
  );
  return { workflow, jobs };
}

test("deployment checks, artifacts, and secrets remain bound to an eligible main commit", () => {
  const { workflow, jobs } = workflowJobs();
  assert.match(workflow, /workflow_run:\n {4}workflows: \[Release\]\n {4}types: \[completed\]\n {4}branches: \[main\]/);
  assert.match(workflow, /github.event.workflow_run.conclusion == 'success'/);
  assert.match(workflow, /github.event.workflow_run.head_repository.full_name == github.repository/);
  assert.equal(workflow.match(/ref: \$\{\{ needs.plan.outputs.sha \}\}/g)?.length, 4);
  assert.equal(workflow.match(/if: steps.current.outputs.ready == 'true'/g)?.length, 2);
  assert.match(workflow, /group: deploy-site-production\n {2}cancel-in-progress: false/);
  assert.deepEqual(Object.keys(jobs), ["plan", "build", "prepare-deploy-toolchain", "deploy", "inspect"]);
  for (const name of ["build", "prepare-deploy-toolchain"]) {
    assert.match(jobs[name], /^ {4}if: github\.ref == 'refs\/heads\/main' && needs\.plan\.outputs\.deploy == 'true'$/m);
  }
});

test("site checks must pass on the planned commit before its artifact is signed off", () => {
  const { jobs } = workflowJobs();
  assert.match(jobs.build, /pnpm --filter @quality\/site check\n +pnpm --filter @quality\/site test/);
  assert.ok(jobs.build.indexOf("@quality/site test") < jobs.build.indexOf("deploy artifact create"));
  assert.match(jobs.deploy, /needs: \[plan, build, prepare-deploy-toolchain\]/);
});

test("only planning and verified build reuse read workflow runs, and only the deploy job holds secrets", () => {
  const { workflow, jobs } = workflowJobs();
  assert.match(workflow, /^permissions:\n {2}contents: read\n\n/m);
  assert.match(jobs.plan, /permissions:\n {6}contents: read\n {6}actions: read\n {6}deployments: read\n/);
  assert.match(jobs.deploy, /permissions:\n {6}contents: read\n {6}deployments: write\n {6}id-token: write\n/);
  for (const name of ["plan", "build", "prepare-deploy-toolchain", "inspect"]) {
    assert.doesNotMatch(jobs[name], /id-token|secrets\.|Infisical|deployments: write/, name);
  }
  // The build runs repository code, so it gets no token that could reach the secrets.
  assert.match(jobs.build, /permissions:\n {6}contents: read\n {6}actions: read\n {4}needs:/);
  const order = ["Check deployment is still current", "Infisical/secrets-action", "quality deploy run"];
  const positions = order.map((text) => jobs.deploy.indexOf(text));
  assert.ok(
    positions.every((position, index) => position > (positions[index - 1] ?? -1)),
    positions.join(),
  );
  assert.match(jobs.deploy, /test -n "\$CLOUDFLARE_ACCOUNT_ID"\n {10}test -n "\$CLOUDFLARE_API_TOKEN"\n/);
});

test("the live metadata check runs after a deployment, without secrets", () => {
  const { jobs } = workflowJobs();
  assert.match(jobs.deploy, /outputs:\n {6}deployed: \$\{\{ steps\.current\.outputs\.ready \}\}\n/);
  assert.match(jobs.inspect, /^ {4}needs: \[plan, deploy\]$/m);
  // A deploy job that a newer commit superseded deploys nothing, so there is nothing to inspect.
  assert.match(jobs.inspect, /^ {4}if: needs\.deploy\.outputs\.deployed == 'true'$/m);
  assert.match(jobs.inspect, /permissions:\n {6}contents: read\n {4}steps:/);
  assert.match(jobs.inspect, /sparse-checkout: \/actions\/inspect-metadata\//);
  assert.match(
    jobs.inspect,
    /uses: \.\/actions\/inspect-metadata\n {8}with:\n {10}urls: https:\/\/quality\.santi020k\.com\/\n {10}sitemap: true\n/,
  );
});

test("the plan selects the site from its inputs, and the deploy job only carries it out", () => {
  const { jobs } = workflowJobs();
  const plan = jobs.plan;
  const steps = [
    "node scripts/deployment-eligibility.mjs",
    "cargo build --locked --package quality",
    "deploy plan --target site --github-output",
  ];
  const positions = steps.map((text) => plan.indexOf(text));
  assert.ok(
    positions.every((position, index) => position > (positions[index - 1] ?? -1)),
    positions.join(),
  );
  assert.match(plan, /fetch-depth: 0/);
  assert.ok(plan.includes(`filter: \${{ github.event.repository.visibility == 'public' && 'blob:none' || '' }}`));
  assert.match(plan, /persist-credentials: false/);
  assert.match(plan, /deploy: \$\{\{ steps\.plan\.outputs\.site \}\}/);
  assert.equal(plan.match(/if: steps\.release\.outputs\.eligible == 'true'/g)?.length, 7);
  assert.match(plan, /if \[ "\$FORCE" = true \]; then\n {12}args\+=\(--force\)/);
  // The deploy job has no history, so it deploys what the plan job selected.
  assert.doesNotMatch(jobs.deploy, /fetch-depth/);
  assert.match(jobs.deploy, /sparse-checkout-cone-mode: false/);
  assert.doesNotMatch(jobs.deploy, /pnpm (?:install|--frozen-lockfile)|cargo |setup-pnpm/);
  assert.match(jobs.deploy, /quality deploy run --target site --skip-build --force --require-revision-check\n/);
});

test("every deployment step is named", () => {
  for (const name of ["plan", "build", "prepare-deploy-toolchain", "deploy", "inspect"]) {
    for (const part of jobSteps(name)) {
      assert.match(part, /^ {6}- name: \S/, `${name}: ${part.split("\n")[0]}`);
    }
  }
});

test("the build binds the website to its commit and run with the CLI that the plan verified", () => {
  const { jobs } = workflowJobs();
  const build = jobs.build;
  assert.match(
    build,
    /outputs:\n {6}digest: \$\{\{ steps\.evidence\.outputs\.digest \}\}\n {6}artifact-id: \$\{\{ steps\.upload\.outputs\.artifact-id \}\}\n/,
  );
  // No second CLI: the build neither compiles nor installs one.
  assert.doesNotMatch(build, /cargo |setup-quality|target\/debug\/quality/);
  assert.match(
    step("build", "name: Download the Quality CLI\n"),
    /name: quality-cli\n {10}path: \$\{\{ runner\.temp \}\}\/quality-cli\n/,
  );
  const evidence = step("build", "name: Bind the website build to this commit and run\n");
  assert.match(evidence, /id: evidence\n/);
  assert.match(
    evidence,
    /"\$RUNNER_TEMP\/quality-cli\/quality" deploy artifact create apps\/site\/\.astro-dist --require quality\.schema\.json\n/,
  );
  const upload = step("build", "name: Upload the website build\n");
  assert.match(upload, /id: upload\n/);
  assert.match(
    upload,
    /path: apps\/site\/\.astro-dist\n {10}include-hidden-files: true\n {10}if-no-files-found: error\n/,
  );
  // Compute the digest between the build and upload.
  assertInOrder(build, [
    "name: Download the Quality CLI",
    "uses: ./actions/reuse-site",
    "run: pnpm --filter @quality/site build",
    "deploy artifact create apps/site/.astro-dist",
    "uses: actions/upload-artifact@",
  ]);
});

test("the deploy job restores the website by ID and verifies it for this run before any secret", () => {
  const { jobs } = workflowJobs();
  const deploy = jobs.deploy;
  // A missing output fails the job instead of skipping the deployment.
  assert.doesNotMatch(deploy, /^ {4}if:/m);
  const download = step("deploy", "name: Download the website build\n");
  assert.match(download, /artifact-ids: \$\{\{ needs\.build\.outputs\.artifact-id \}\}\n/);
  assert.match(download, /path: apps\/site\/\.astro-dist\n/);
  assert.doesNotMatch(download, /^ {10}name:/m, "a name is mutable within the run, an ID is not");
  const verify = step("deploy", "name: Verify the website build for this commit and run\n");
  assert.match(verify, /QUALITY_ARTIFACT_DIGEST: \$\{\{ needs\.build\.outputs\.digest \}\}\n/);
  assert.match(
    verify,
    /run: quality deploy artifact verify apps\/site\/\.astro-dist --require quality\.schema\.json\n/,
  );
  assert.equal(stepIf("deploy", "Verify the website build for this commit and run"), undefined);
  const publish = step("deploy", "name: Deploy to Cloudflare Workers\n");
  assert.match(publish, /QUALITY_ARTIFACT_DIGEST: \$\{\{ needs\.build\.outputs\.digest \}\}\n/);
  assert.match(publish, /--require-revision-check\n/);
  assertInOrder(deploy, [
    "name: Require the trusted website handoff",
    "name: Download the website build",
    "name: Verify prepared deploy toolchain digest",
    "name: Restore deploy tools",
    "name: Verify the website build for this commit and run",
    "name: Check deployment is still current",
    "Infisical/secrets-action",
    "quality deploy run",
  ]);
  // Current main, the sparse checkout and the toolchain boundary are unchanged.
  assert.match(
    step("deploy", "uses: actions/checkout@"),
    /sparse-checkout: \|\n {12}\/quality\.yml\n {12}\/pnpm-lock\.yaml\n {12}\/pnpm-workspace\.yaml\n {12}\/wrangler\.jsonc\n {12}package\.json\n {12}turbo\.json\n/,
  );
  assert.match(runStep("deploy", "Check deployment is still current"), /\[ "\$current_sha" = "\$SOURCE_SHA" \]/);
});

test("the deploy job stops before downloading when the build reports no artifact ID or digest", (t) => {
  const script = `${runStep("deploy", "Require the trusted website handoff")}\ntouch accepted\n`;
  const s = scratch(t);
  const digest = "a".repeat(64);
  assert.equal(s.run(script, { SITE_ARTIFACT_ID: "4242", SITE_DIGEST: digest }).status, 0);
  for (const [id, value, message] of [
    ["", digest, /no website artifact ID/],
    ["0", digest, /no website artifact ID/],
    ["12 34", digest, /no website artifact ID/],
    ["quality-site", digest, /no website artifact ID/],
    ["4242", "", /no website digest/],
    ["4242", digest.toUpperCase(), /no website digest/],
    ["4242", "a".repeat(63), /no website digest/],
  ]) {
    rmSync(join(s.directory, "accepted"), { force: true });
    const result = s.run(script, { SITE_ARTIFACT_ID: id, SITE_DIGEST: value });
    assert.notEqual(result.status, 0, `${id} ${value}`);
    assert.match(result.stdout, message, `${id} ${value}`);
    assert.ok(!existsSync(join(s.directory, "accepted")), `${id} ${value}`);
  }
});

test("every main push plans a replacement when a newer source commit supersedes pending docs", () => {
  const { workflow } = workflowJobs();
  const push = workflow.match(/^ {2}push:\n(?<settings>(?:^ {4}.*\n)+)/m)?.groups?.settings;
  assert.ok(push, "deployment must listen for main pushes");
  assert.match(push, /^ {4}branches: \[main\]$/m);
  assert.doesNotMatch(
    push,
    /^ {4}(?:paths|paths-ignore):/m,
    "README or Rust updates must still plan the current main SHA after superseding a documentation build",
  );
});

test("release CLI reuse requires a complete documentation-only diff from the verified tag", (t) => {
  const cwd = mkdtempSync(join(tmpdir(), "quality-deploy-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const git = (...args) => execFileSync("git", args, { cwd, encoding: "utf8" }).trim();
  git("init", "--quiet");
  mkdirSync(join(cwd, "apps/site/src/content/docs"), { recursive: true });
  mkdirSync(join(cwd, "crates"));
  writeFileSync(join(cwd, "crates/main.rs"), "fn main() {}");
  git("add", ".");
  const base = git("write-tree");
  assert.equal(canReuseReleaseCli(base, base, cwd), true);
  writeFileSync(join(cwd, "apps/site/src/content/docs/guide.md"), "Guide");
  writeFileSync(join(cwd, "README.md"), "Read me");
  git("add", ".");
  const docs = git("write-tree");
  assert.equal(canReuseReleaseCli(base, docs, cwd), true);
  assert.equal(canReuseReleaseCli(tagSha, docs, cwd), false, "missing tag tree");
  for (const path of ["Cargo.lock", "crates/main.rs", "quality.yml", "unknown"]) {
    writeFileSync(join(cwd, path), "changed");
    git("add", path);
    const changed = git("write-tree");
    assert.equal(canReuseReleaseCli(base, changed, cwd), false, path);
    git("read-tree", docs);
  }
});

test("the CLI attestation is bound to the release commit, independent of the site revision", async () => {
  const current = await deploymentEligibility(
    context,
    fixture({
      [`/repos/${repository}/commits/${versionRef}`]: { sha },
      [`/repos/${repository}/compare/${sha}...${sha}`]: { status: "identical" },
      [`/repos/${repository}/actions/workflows/release.yml/runs?head_sha=${sha}&status=success&per_page=100`]: {
        workflow_runs: [{ ...verifiedRun, head_sha: sha }],
      },
    }),
  );
  assert.equal(current.tagSha, sha);
  const { jobs, workflow } = workflowJobs();
  // The toolchain, the cache restore, the build, the cache cleanup and the cache save.
  assert.equal(jobs.plan.match(/outputs\.reuse_cli != 'true'/g)?.length, 5);
  assert.match(
    jobs.plan,
    /outputs\.reuse_cli == 'true'[\s\S]*TAG_SHA: \$\{\{ steps\.release\.outputs\.tag_sha \}\}[\s\S]*sha256sum[\s\S]*gh attestation verify[\s\S]*--source-digest "\$TAG_SHA"[\s\S]*--signer-workflow[\s\S]*tar -xzf/,
  );
  assert.match(jobs.plan, /deploy cache-key --dependency wrangler/);
  // Only the preparation job looks the toolchain up in the cache.
  assert.equal(workflow.match(/needs\.plan\.outputs\.toolchain/g)?.length, 1);
  assert.ok(jobs["prepare-deploy-toolchain"].includes("needs.plan.outputs.toolchain"));
});

/** The steps of a job, each with the text of its YAML entry. */
function jobSteps(jobName) {
  const { jobs } = workflowJobs();
  assert.ok(jobs[jobName], `Missing ${jobName} job`);
  return jobs[jobName].split(/(?=^ {6}- )/m).slice(1);
}

function step(jobName, text) {
  const found = jobSteps(jobName).find((part) => part.includes(text));
  assert.ok(found, `Missing step with ${text} in ${jobName}`);
  return found;
}

/** The shell script of a named step. */
function runStep(jobName, stepName) {
  const run = step(jobName, `name: ${stepName}\n`).split("        run: |\n")[1];
  assert.ok(run, `Missing shell script for ${stepName}`);
  return run
    .split("\n")
    .filter((line) => line.startsWith("          "))
    .map((line) => line.slice(10))
    .join("\n");
}

function stepIf(jobName, stepName) {
  return step(jobName, `name: ${stepName}\n`).match(/^ {8}if: (.+)$/m)?.[1];
}

function assertInOrder(section, texts) {
  const positions = texts.map((text) => section.indexOf(text));
  assert.ok(
    positions.every((position, index) => position >= 0 && position > (positions[index - 1] ?? -1)),
    texts.map((text, index) => `${text}: ${positions[index]}`).join(", "),
  );
}

/** A scratch directory with `bin` first on PATH, and `sha256sum` even where only `shasum` exists. */
function scratch(t) {
  const directory = mkdtempSync(join(tmpdir(), "quality-deploy-steps-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const bin = join(directory, "bin");
  mkdirSync(bin);
  if (spawnSync("sh", ["-c", "command -v sha256sum"]).status !== 0) {
    writeFileSync(join(bin, "sha256sum"), '#!/bin/sh\nexec shasum -a 256 "$@"\n', { mode: 0o755 });
  }
  const outputs = join(directory, "outputs");
  writeFileSync(outputs, "");
  return {
    directory,
    bin,
    run(script, env = {}) {
      return spawnSync("bash", ["--noprofile", "--norc", "-e", "-c", script], {
        cwd: directory,
        env: { ...process.env, PATH: `${bin}:${process.env.PATH}`, GITHUB_OUTPUT: outputs, ...env },
        encoding: "utf8",
      });
    },
    outputs() {
      return Object.fromEntries(
        readFileSync(outputs, "utf8")
          .split("\n")
          .filter(Boolean)
          .map((line) => [line.slice(0, line.indexOf("=")), line.slice(line.indexOf("=") + 1)]),
      );
    },
  };
}

/** Writes `.deploy/wrangler-toolchain.tar` with a fake wrangler that prints `version`. */
function toolchainArchive(s, version) {
  const source = join(s.directory, "source");
  mkdirSync(join(source, "node_modules/.bin"), { recursive: true });
  writeFileSync(join(source, "node_modules/.bin/wrangler"), `#!/bin/sh\necho ${version}\n`, { mode: 0o755 });
  mkdirSync(join(s.directory, ".deploy"), { recursive: true });
  const archive = join(s.directory, ".deploy/wrangler-toolchain.tar");
  execFileSync("tar", ["-cf", archive, "node_modules"], { cwd: source });
  rmSync(source, { recursive: true, force: true });
  return archive;
}

const sha256 = (file) => createHash("sha256").update(readFileSync(file)).digest("hex");

test("the plan job caches Rust dependencies like the release workflow", () => {
  const { jobs } = workflowJobs();
  const plan = jobs.plan;
  const release = readFileSync(".github/workflows/release.yml", "utf8");
  assert.doesNotMatch(plan, /actions\/cache@/, "restore and save are separate steps");
  const restore = step("plan", "name: Restore Rust dependency cache\n");
  assert.match(restore, /uses: actions\/cache\/restore@[0-9a-f]{40} # v6\n/);
  assert.match(restore, /id: rust-cache\n/);
  assert.match(step("plan", "uses: dtolnay/rust-toolchain@"), /id: toolchain\n/);
  const key = restore.match(/^ {10}key: (.+)$/m)?.[1];
  assert.ok(key);
  assert.match(key, /^deploy-site-v2-/);
  for (const part of [
    "github.job",
    "runner.os",
    "runner.arch",
    "steps.toolchain.outputs.cachekey",
    "hashFiles('Cargo.lock')",
  ]) {
    assert.ok(key.includes(part), part);
    assert.ok(release.includes(part), `release.yml no longer keys on ${part}`);
  }
  // A new lockfile starts from the newest cache of the same toolchain.
  const fallback = restore.match(/restore-keys: \|\n {12}(.+)\n/)?.[1];
  assert.equal(fallback, key.slice(0, key.lastIndexOf("$")));
  assert.match(
    restore,
    /~\/\.cargo\/registry\/index\/\n {12}~\/\.cargo\/registry\/cache\/\n {12}~\/\.cargo\/git\/db\/\n {12}target\/CACHEDIR\.TAG\n {12}target\/debug\/\n/,
  );

  // The workspace crates are removed only after the CLI is uploaded, and only then saved.
  assertInOrder(plan, [
    "name: Restore Rust dependency cache",
    "cargo build --locked --package quality",
    "deploy plan --target site --github-output",
    "name: quality-cli\n          path: target/debug/quality",
    "name: Remove workspace output from the Rust cache",
    "name: Save Rust dependency cache",
  ]);
  assert.match(
    runStep("plan", "Remove workspace output from the Rust cache"),
    /cargo clean --locked --package quality --package quality-cli/,
  );
  const save = step("plan", "name: Save Rust dependency cache\n");
  assert.match(save, /uses: actions\/cache\/save@[0-9a-f]{40} # v6\n/);
  assert.match(save, /key: \$\{\{ steps\.rust-cache\.outputs\.cache-primary-key \}\}\n/);
  assert.match(release, /name: Save Rust dependency cache\n/, "both workflows name the save step alike");
  // Skipped only on an exact hit or when the release CLI is reused, with no Rust build.
  const condition =
    "steps.release.outputs.eligible == 'true' && steps.release.outputs.reuse_cli != 'true' && steps.rust-cache.outputs.cache-hit != 'true'";
  assert.equal(stepIf("plan", "Save Rust dependency cache"), condition);
  assert.equal(stepIf("plan", "Remove workspace output from the Rust cache"), condition);
  for (const name of ["Restore Rust dependency cache", "Build Quality"]) {
    assert.equal(
      stepIf("plan", name),
      "steps.release.outputs.eligible == 'true' && steps.release.outputs.reuse_cli != 'true'",
    );
  }
});

test("the Rust cache cleanup removes the workspace crates only when there is output", (t) => {
  const s = scratch(t);
  const log = join(s.directory, "cargo.log");
  writeFileSync(log, "");
  writeFileSync(join(s.bin, "cargo"), '#!/bin/sh\nprintf "%s\\n" "$*" >> "$CARGO_LOG"\n', { mode: 0o755 });
  const script = runStep("plan", "Remove workspace output from the Rust cache");
  assert.equal(s.run(script, { CARGO_LOG: log }).status, 0);
  assert.equal(readFileSync(log, "utf8"), "");
  mkdirSync(join(s.directory, "target/debug"), { recursive: true });
  assert.equal(s.run(script, { CARGO_LOG: log }).status, 0);
  assert.equal(readFileSync(log, "utf8"), "clean --locked --package quality --package quality-cli\n");
});

test("only the preparation job uses the deploy toolchain cache, and the deploy job installs nothing", () => {
  const { jobs, workflow } = workflowJobs();
  const prepare = jobs["prepare-deploy-toolchain"];
  assert.doesNotMatch(prepare, /actions\/cache@/);
  assert.match(
    step("prepare-deploy-toolchain", "name: Restore lockfile-pinned deploy toolchain\n"),
    /uses: actions\/cache\/restore@/,
  );
  assert.equal(
    stepIf("prepare-deploy-toolchain", "Install lockfile-pinned deploy toolchain"),
    "steps.deploy-toolchain-cache.outputs.cache-hit != 'true'",
  );
  // A cache hit is verified like a fresh install before it is saved, digested or uploaded.
  assert.equal(stepIf("prepare-deploy-toolchain", "Verify prepared deploy toolchain"), undefined);
  assertInOrder(prepare, [
    "name: Restore lockfile-pinned deploy toolchain",
    "name: Install lockfile-pinned deploy toolchain",
    "name: Verify prepared deploy toolchain",
    "name: Save lockfile-pinned deploy toolchain",
    "uses: actions/upload-artifact@",
  ]);
  const save = step("prepare-deploy-toolchain", "name: Save lockfile-pinned deploy toolchain\n");
  assert.match(save, /if: steps\.deploy-toolchain-cache\.outputs\.cache-hit != 'true'\n/);
  assert.match(save, /uses: actions\/cache\/save@/);
  assert.match(
    step("prepare-deploy-toolchain", "uses: actions/upload-artifact@"),
    /name: deploy-toolchain\n {10}path: \.deploy\/wrangler-toolchain\.tar\n/,
  );
  assert.match(prepare, /outputs:\n {6}digest: \$\{\{ steps\.verify\.outputs\.digest \}\}\n/);

  const deploy = jobs.deploy;
  assert.doesNotMatch(deploy, /actions\/cache/);
  assert.doesNotMatch(deploy, /\b(?:npm|pnpm|yarn|npx) |setup-pnpm|cargo /);
  assert.match(
    step("deploy", "name: Retrieve prepared deploy toolchain\n"),
    /name: deploy-toolchain\n {10}path: \.deploy\n/,
  );
  assert.match(
    step("deploy", "name: Verify prepared deploy toolchain digest\n"),
    /TOOLCHAIN_DIGEST: \$\{\{ needs\.prepare-deploy-toolchain\.outputs\.digest \}\}\n/,
  );
  // The archive is checked before it is extracted, and both happen before any secret loads.
  assertInOrder(deploy, [
    "name: Retrieve prepared deploy toolchain",
    "name: Verify prepared deploy toolchain digest",
    "tar -C .deploy -xf .deploy/wrangler-toolchain.tar",
    "Infisical/secrets-action",
    "quality deploy run",
  ]);
  for (const [, reference] of workflow.matchAll(/^ +(?:- )?uses: ([^\s]+)/gm)) {
    if (!reference.startsWith("./")) assert.match(reference, /@[0-9a-f]{40}$/, reference);
  }
});

test("preparation verifies the pinned wrangler of a cached or fresh archive and reports its digest", (t) => {
  const script = runStep("prepare-deploy-toolchain", "Verify prepared deploy toolchain");
  const good = scratch(t);
  writeFileSync(join(good.directory, "package.json"), JSON.stringify({ devDependencies: { wrangler: "4.20.0" } }));
  const archive = toolchainArchive(good, "4.20.0");
  const result = good.run(script);
  assert.equal(result.status, 0, result.stderr + result.stdout);
  assert.deepEqual(good.outputs(), { digest: sha256(archive) });

  const stale = scratch(t);
  writeFileSync(join(stale.directory, "package.json"), JSON.stringify({ devDependencies: { wrangler: "4.21.0" } }));
  toolchainArchive(stale, "4.20.0");
  const failed = stale.run(script);
  assert.notEqual(failed.status, 0);
  assert.match(
    failed.stdout,
    /::error::The deploy toolchain runs wrangler 4\.20\.0, but package\.json pins 4\.21\.0\./,
  );
  assert.deepEqual(stale.outputs(), {}, "an unverified archive gets no digest");
});

test("the deploy job extracts only the archive whose digest the preparation job reported", (t) => {
  const script = `${runStep("deploy", "Verify prepared deploy toolchain digest")}\ntouch verified\n`;
  const s = scratch(t);
  const archive = toolchainArchive(s, "4.20.0");
  const digest = sha256(archive);
  assert.equal(s.run(script, { TOOLCHAIN_DIGEST: digest }).status, 0);

  for (const [value, message] of [
    ["", /reported no deploy toolchain digest/],
    ["not-a-digest", /reported no deploy toolchain digest/],
    [digest.toUpperCase(), /reported no deploy toolchain digest/],
    ["0".repeat(64), /is not the archive that the preparation job verified/],
  ]) {
    rmSync(join(s.directory, "verified"), { force: true });
    const result = s.run(script, { TOOLCHAIN_DIGEST: value });
    assert.notEqual(result.status, 0, value);
    assert.match(result.stdout, message, value);
    assert.ok(!existsSync(join(s.directory, "verified")), value);
  }

  writeFileSync(archive, "tampered", { flag: "a" });
  rmSync(join(s.directory, "verified"), { force: true });
  const tampered = s.run(script, { TOOLCHAIN_DIGEST: digest });
  assert.notEqual(tampered.status, 0);
  assert.ok(!existsSync(join(s.directory, "verified")));
});
