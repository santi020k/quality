import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import test from "node:test";

const workflow = (name) => readFileSync(new URL(`../.github/workflows/reusable-${name}.yml`, import.meta.url), "utf8");

test("review is opt-in, read-only, and never runs a pull request checkout", () => {
  const review = workflow("quality-review");
  assert.match(review, /github.event_name == 'pull_request'/);
  assert.match(review, /pull_request.head.repo.full_name == github.repository/);
  for (const guard of [
    "!github.event.pull_request.draft",
    "dependabot[bot]",
    "vars.QUALITY_REVIEW_PROVIDER != ''",
    "vars.QUALITY_REVIEW_MODEL != ''",
    "vars.QUALITY_REVIEW_EXCLUDE",
    "secrets.QUALITY_REVIEW_API_KEY",
  ]) {
    assert.ok(review.includes(guard), guard);
  }
  assert.doesNotMatch(review, /checkout|: write|pull_request_target|run:|secrets: inherit/);
  assert.match(review, /publish-review: "false"/);
});

test("deployment credentials are scoped to publication after artifact and revision checks", () => {
  const plan = workflow("deploy-plan");
  assert.match(plan, /github.ref == 'refs\/heads\/main'/);
  assert.match(plan, /deployments: read/);
  assert.doesNotMatch(plan, /: write|secrets\./);
  const deploy = workflow("deploy");
  const [before, publish] = deploy.split("      - name: Publish,");
  assert.doesNotMatch(before, /secrets\./);
  assert.match(before, /artifact-ids: .*needs.build.outputs.artifact-id/);
  assert.match(before, /QUALITY_ARTIFACT_DIGEST: .*needs.build.outputs.digest/);
  assert.match(before, /quality deploy artifact verify/);
  assert.match(before, /commits\/main/);
  assert.match(before, /environment: .*inputs.environment/);
  assert.match(publish, /--skip-build --require-revision-check/);
  for (const file of [deploy, plan, workflow("quality-review")]) {
    for (const [, action] of file.matchAll(/uses: (\S+)/g)) {
      if (!action.startsWith("./")) assert.match(action, /@[a-f0-9]{40}$/);
    }
  }
});

test("the lean install passes one selector and opts out of lifecycle scripts only on request", () => {
  const action = readFileSync(new URL("../actions/setup-pnpm/action.yml", import.meta.url), "utf8");
  assert.match(action, /install-ignore-scripts:\n {4}description: .+\n {4}default: "false"/);
  assert.match(action, /args=\(install --frozen-lockfile\)/);
  assert.match(action, /pnpm --filter="\$INSTALL_FILTER" --fail-if-no-match "\$\{args\[@\]\}"/);
  assert.match(action, /if \[\[ "\$IGNORE_SCRIPTS" == true \]\]; then\n +args\+=\(--ignore-scripts\)/);
});

const composite = (name) => readFileSync(new URL(`../actions/${name}/action.yml`, import.meta.url), "utf8");

test("shared checks preserve base policy, development scope and dependency severity", () => {
  const title = composite("check-pr-title");
  assert.match(title, /pull_request\.base\.sha \|\| github\.sha/);
  assert.match(title, /persist-credentials: false/);
  assert.match(title, /commit check --message="\$PR_TITLE"/);
  assert.doesNotMatch(title, /pull_request_target|pull_request\.head/);
  const oidc = composite("check-infisical");
  assert.match(oidc, /method: oidc[\s\S]*env-slug: dev[\s\S]*secret-path: \/\n[\s\S]*recursive: true/);
  assert.match(oidc, /export-type: file[\s\S]*if: always\(\)[\s\S]*rm -f/);
  assert.match(composite("check-dependencies"), /fail-on-severity: moderate/);
});

test("website handoff uses the verified job outputs before credentials", () => {
  const qualify = composite("verify-website");
  const restore = composite("restore-website");
  assert.match(
    qualify,
    /check:seo[\s\S]*test:e2e:built[\s\S]*wrangler deploy --dry-run[\s\S]*artifact create apps\/website\/dist[\s\S]*include-hidden-files: true/,
  );
  assert.match(restore, /artifact-ids: \$\{\{ inputs.artifact-id \}\}/);
  assert.match(
    restore,
    /QUALITY_ARTIFACT_DIGEST: \$\{\{ inputs.digest \}\}[\s\S]*artifact verify apps\/website\/dist[\s\S]*gh api[\s\S]*"\$current" != "\$GITHUB_SHA"/,
  );
  assert.match(restore, /workflow_dispatch && "\$GITHUB_REF" == refs\/tags\/v/);
  assert.doesNotMatch(qualify + restore, /secrets\.|CLOUDFLARE_API_TOKEN/);
});

test("website restore fails closed on missing outputs, changed refs and unauthorized rollback", () => {
  const scripts = composite("restore-website")
    .split("      run: |\n")
    .slice(1)
    .map((part) => part.split("\n    - ")[0]);
  assert.equal(scripts.length, 2);
  const [identity, restore] = scripts;
  const sha = "a".repeat(40);
  const tag = { GITHUB_REF: "refs/tags/v1.2.3", GITHUB_EVENT_NAME: "workflow_dispatch" };
  // Check each guard even when the shell keeps running after a failed command.
  const run = (script, overrides = {}) => {
    const commands = [
      'git() { echo "$CHECKOUT"; }',
      'quality() { [[ "$VALID" == true ]]; }',
      "jq() { echo fixture; }",
      'gh() { echo "$CURRENT"; }',
      script,
    ];
    const result = spawnSync("bash", ["--noprofile", "--norc", "-c", commands.join("\n")], {
      env: {
        PATH: process.env.PATH,
        GITHUB_REF: "refs/heads/main",
        GITHUB_EVENT_NAME: "push",
        GITHUB_SHA: sha,
        CHECKOUT: sha,
        CURRENT: sha,
        ID: "123",
        DIGEST: "c".repeat(64),
        VALID: "true",
        ALLOW_TAG: "false",
        ...overrides,
      },
      encoding: "utf8",
    });
    assert.equal(result.error, undefined);
    return result.status;
  };
  assert.equal(run(identity), 0);
  for (const invalid of [{ ID: "" }, { ID: "0" }, { ID: "12,13" }, { DIGEST: "bad" }, { CHECKOUT: "other" }]) {
    assert.equal(run(identity, invalid), 1);
  }
  assert.equal(run(restore), 0);
  assert.equal(run(restore, { VALID: "false" }), 1);
  assert.equal(run(restore, { CURRENT: "other" }), 1);
  assert.equal(run(restore, tag), 1);
  assert.equal(run(restore, { ...tag, ALLOW_TAG: "true", GITHUB_EVENT_NAME: "push" }), 1);
  assert.equal(run(restore, { ...tag, ALLOW_TAG: "true" }), 0);
  assert.equal(run(restore, { ...tag, ALLOW_TAG: "true", CURRENT: "other" }), 1);
});
