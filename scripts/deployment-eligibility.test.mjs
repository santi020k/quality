import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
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

test("only the verified-release plan job reads workflow runs, and only the deploy job holds secrets", () => {
  const { workflow, jobs } = workflowJobs();
  assert.match(workflow, /^permissions:\n {2}contents: read\n\n/m);
  assert.match(jobs.plan, /permissions:\n {6}contents: read\n {6}actions: read\n {6}deployments: read\n/);
  assert.match(jobs.deploy, /permissions:\n {6}contents: read\n {6}deployments: write\n {6}id-token: write\n/);
  for (const name of ["plan", "build", "prepare-deploy-toolchain", "inspect"]) {
    assert.doesNotMatch(jobs[name], /id-token|secrets\.|Infisical|deployments: write/, name);
  }
  // The build runs repository code, so it gets no token that could reach the secrets.
  assert.doesNotMatch(jobs.build, /^ {4}permissions:/m);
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
  assert.match(plan, /deploy: \$\{\{ steps\.plan\.outputs\.site \}\}/);
  assert.equal(plan.match(/if: steps\.release\.outputs\.eligible == 'true'/g)?.length, 5);
  assert.match(plan, /if \[ "\$FORCE" = true \]; then\n {12}args\+=\(--force\)/);
  // The deploy job has no history, so it deploys what the plan job selected.
  assert.doesNotMatch(jobs.deploy, /fetch-depth/);
  assert.match(jobs.deploy, /sparse-checkout-cone-mode: false/);
  assert.doesNotMatch(jobs.deploy, /pnpm (?:install|--frozen-lockfile)|cargo |setup-pnpm/);
  assert.match(jobs.deploy, /quality deploy run --target site --skip-build --force\n/);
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
  assert.equal(jobs.plan.match(/outputs\.reuse_cli != 'true'/g)?.length, 3);
  assert.match(
    jobs.plan,
    /outputs\.reuse_cli == 'true'[\s\S]*TAG_SHA: \$\{\{ steps\.release\.outputs\.tag_sha \}\}[\s\S]*sha256sum[\s\S]*gh attestation verify[\s\S]*--source-digest "\$TAG_SHA"[\s\S]*--signer-workflow[\s\S]*tar -xzf/,
  );
  assert.match(jobs.plan, /deploy cache-key --dependency wrangler/);
  assert.equal(workflow.match(/needs\.plan\.outputs\.toolchain/g)?.length, 2);
});
