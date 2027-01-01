import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { parse } from "yaml";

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
  // Quality 6.0.0 keeps the review exclusion fixes.
  const pin = "santi020k/quality/actions/review@f7607c02b5cb73387f4c689429cb3a1be291c6a5";
  assert.deepEqual(
    [...review.matchAll(/uses: (santi020k\/quality\/actions\/review@\S+)/gu)].map((match) => match[1]),
    [pin],
  );
});

test("the reusable title check defaults to the exact Quality release", () => {
  const { version } = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
  const title = workflow("pr-title");
  assert.ok(title.includes(`const released = "${version}";`));
  assert.ok(title.includes('"package=@santi020k/quality@" + (version ?? released)'));
  assert.ok(title.includes('"version=" + (version ?? released)'));
  assert.match(title, /if \(file !== "\.quality-version"\)/u);
});

test("planning, building and publishing use the reviewed Quality 6 actions", () => {
  // Quality 6.0.0 keeps BOM handling and strict SemVer in setup-quality.
  const release = "f7607c02b5cb73387f4c689429cb3a1be291c6a5";
  for (const [action, name, count] of [
    ["setup-quality", "deploy-plan", 1],
    ["setup-quality", "deploy", 2],
    ["setup-pnpm", "deploy-plan", 0],
    ["setup-pnpm", "deploy", 2],
  ]) {
    const pattern = new RegExp(`uses: (santi020k/quality/actions/${action}@\\S+)`, "gu");
    assert.deepEqual(
      [...workflow(name).matchAll(pattern)].map((match) => match[1]),
      Array(count).fill(`santi020k/quality/actions/${action}@${release}`),
      `${name} ${action}`,
    );
  }
  for (const name of ["deploy-plan", "deploy", "quality-review"]) {
    assert.doesNotMatch(workflow(name), new RegExp(`santi020k/quality/actions/[\\w-]+@(?!${release}\\s)`, "u"), name);
    assert.doesNotMatch(workflow(name), /Quality 5\.\d+\.\d+/u, name);
  }
});

test("the shared deployment checks the successful CI revision before building, even on force", () => {
  const ci = parse(workflow("pnpm-ci"));
  assert.equal(ci.on.workflow_call.outputs["validated-sha"].value, `\${{ jobs.ci.outputs.validated-sha }}`);
  const job = ci.jobs.ci;
  assert.equal(job.outputs["validated-sha"], `\${{ steps.validated.outputs.sha }}`);
  const command = job.steps.findIndex((step) => step.name === "Run repository command");
  assert.ok(command >= 0);
  assert.equal(job.steps[command + 1].name, "Protect the Pawl policy");
  const marker = job.steps[command + 2];
  assert.equal(marker.id, "validated");
  assert.equal(marker.if, undefined);
  assert.equal(marker.run, 'echo "sha=$GITHUB_SHA" >> "$GITHUB_OUTPUT"');
  const deploy = parse(workflow("deploy"));
  assert.equal(deploy.on.workflow_call.inputs["validated-sha"].required, true);
  const guard = deploy.jobs.build.steps[0];
  assert.equal(guard.env.VALIDATED_SHA, `\${{ inputs.validated-sha }}`);
  assert.equal(guard.if, undefined);
  assert.equal(deploy.jobs.deploy.needs, "build");
  const sha = "a".repeat(40);
  for (const validated of ["", "b".repeat(40), sha]) {
    const result = spawnSync("bash", ["-euo", "pipefail", "-c", guard.run], {
      env: { GITHUB_SHA: sha, VALIDATED_SHA: validated, FORCE: "true" },
    });
    assert.equal(result.status, validated === sha ? 0 : 1);
  }
});

test("deployment credentials are scoped to publication after artifact and revision checks", () => {
  const plan = workflow("deploy-plan");
  assert.match(plan, /github.ref == 'refs\/heads\/main'/);
  assert.match(plan, /deployments: read/);
  assert.match(plan, /fetch-depth: 0/);
  assert.ok(plan.includes(`filter: \${{ github.event.repository.visibility == 'public' && 'blob:none' || '' }}`));
  assert.match(plan, /persist-credentials: false/);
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
  assert.match(title, /BASE: \$\{\{ github\.event\.pull_request\.base\.sha \}\}/);
  assert.match(title, /ref: \$\{\{ steps\.policy\.outputs\.base \}\}/);
  assert.match(title, /persist-credentials: false/);
  assert.match(title, /commit check --message="\$PR_TITLE"/);
  // The base revision's pin is read by the resolver that setup-quality shares.
  assert.match(
    title,
    /VERSION=\$\(bash "\$GITHUB_ACTION_PATH\/\.\.\/quality-version\.sh" "\$VERSION" "\$\{VERSION_FILE:-\.quality-version\}"\)/,
  );
  assert.doesNotMatch(title, /cat \.quality-version|tr -d/);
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
  assert.match(restore, /workflow_dispatch && "\$GITHUB_REF" =~ \$version/);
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
  assert.equal(run(identity, { GITHUB_EVENT_NAME: "workflow_dispatch" }), 0);
  for (const event of ["pull_request", "pull_request_target", "workflow_run"]) {
    assert.equal(run(identity, { GITHUB_EVENT_NAME: event }), 1);
  }
  for (const ref of ["v4", "v4.5", "v04.5.0", "v4.5.0-rc.1", "verification-test", "v4.5.0/other"]) {
    assert.equal(run(identity, { ...tag, ALLOW_TAG: "true", GITHUB_REF: `refs/tags/${ref}` }), 1);
  }
  assert.equal(run(identity, tag), 1);
  assert.equal(run(identity, { ...tag, ALLOW_TAG: "true", GITHUB_EVENT_NAME: "push" }), 1);
  assert.equal(run(identity, { ...tag, ALLOW_TAG: "true" }), 0);
  assert.equal(run(restore, { ...tag, ALLOW_TAG: "true", CURRENT: "other" }), 1);
});

test("manual PR checks bind the title and policy to one verified base response", (t) => {
  const source = composite("check-pr-title");
  const script = source.split("      run: |\n")[1].split("\n    - ")[0].replaceAll(/^ {8}/gm, "");
  for (const name of ["pr-title", "reusable-pr-title"]) {
    const caller = readFileSync(new URL(`../.github/workflows/${name}.yml`, import.meta.url), "utf8");
    assert.ok(
      caller.replaceAll(/^ {2}/gm, "").includes(
        script
          .split("\n")
          .map((line) => (line ? `        ${line}` : ""))
          .join("\n"),
      ),
    );
    assert.match(caller, /ref: \$\{\{ steps\.policy\.outputs\.base \}\}/);
    assert.doesNotMatch(caller, /\|\| github\.sha/);
  }
  const directory = mkdtempSync(join(tmpdir(), "title-base-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const output = join(directory, "output");
  const base = "b".repeat(40);
  const title = "feat: preserve quotes '$()' and \\ without expansion";
  const run = (overrides = {}) =>
    spawnSync("bash", ["-eo", "pipefail", "-c", `gh() { echo "$ANSWER"; }\n${script}`], {
      env: {
        PATH: process.env.PATH,
        GITHUB_OUTPUT: output,
        GITHUB_EVENT_NAME: "workflow_dispatch",
        GITHUB_REF_TYPE: "branch",
        GITHUB_SHA: "c".repeat(40),
        ANSWER: JSON.stringify({ baseRefOid: base, title }),
        ...overrides,
      },
      encoding: "utf8",
    });
  assert.equal(run().status, 0);
  assert.equal(readFileSync(output, "utf8"), `title=${Buffer.from(title).toString("base64")}\nbase=${base}\n`);
  assert.equal(run({ GITHUB_REF_TYPE: "tag" }).status, 1);
  assert.equal(run({ ANSWER: JSON.stringify({ baseRefOid: "main", title }) }).status, 1);
  assert.equal(run({ GITHUB_EVENT_NAME: "pull_request_target" }).status, 1);
  assert.equal(run({ GITHUB_EVENT_NAME: "pull_request", BASE: base, ANSWER: "" }).status, 0);
});

test("metadata checks gate the build artifact and deployment timings survive failures", () => {
  const { build, deploy } = parse(workflow("deploy")).jobs;
  const index = build.steps.findIndex((step) => step.env?.METADATA_SCRIPT);
  assert.ok(index > build.steps.findIndex((step) => step.id === "timed"));
  assert.ok(index < build.steps.findIndex((step) => step.id === "evidence"));
  assert.equal(build.permissions.contents, "read");
  assert.equal(build.permissions.deployments, undefined);
  const check = build.steps[index];
  for (const script of ["audit:seo", "--help", "audit; exit 0", "two scripts"]) {
    const result = spawnSync("bash", ["-eo", "pipefail", "-c", `pnpm() { echo "$@"; }\n${check.run}`], {
      env: { METADATA_SCRIPT: script },
      encoding: "utf8",
    });
    assert.equal(result.status === 0, script === "audit:seo");
    assert.equal(result.stdout, script === "audit:seo" ? "run audit:seo\n" : "");
  }
  for (const job of [build, deploy]) {
    const timed = job.steps.find((step) => step.id === "timed");
    const save = job.steps.find((step) => step.with?.path === timed.env.QUALITY_DEPLOY_TIMINGS && step.with?.path);
    assert.match(save.if, /always\(\)/u);
    assert.match(save.with.name, /github.run_attempt/u);
    assert.match(save.with.path, /runner.temp/u);
  }
});

test("verification retries require the receipt and run without provider secrets", () => {
  const pilot = readFileSync(new URL("../.github/workflows/deploy-site.yml", import.meta.url), "utf8");
  for (const file of [workflow("deploy"), pilot]) {
    const { steps } = parse(file).jobs.deploy;
    const publish = steps.find((step) => step.env?.QUALITY_DEPLOY_RECEIPT_DIR && step.id !== "recheck");
    const save = steps.find((step) => step.name === "Upload publication receipt");
    const download = steps.find((step) => step.name === "Download publication receipt");
    const verify = steps.find((step) => step.id === "recheck");
    assert.match(publish.if, /github.run_attempt == '1'/u);
    assert.match(save.if, /always\(\)/u);
    assert.equal(save.with.name, download.with.name);
    assert.equal(download.if, verify.if);
    assert.match(verify.if, /github.run_attempt != '1'/u);
    assert.ok(steps.indexOf(download) < steps.indexOf(verify));
    assert.equal(verify.env.QUALITY_ARTIFACT_DIGEST, publish.env.QUALITY_ARTIFACT_DIGEST);
    assert.doesNotMatch(JSON.stringify(verify), /CLOUDFLARE|secrets\./u);
    assert.match(verify.run, /--verify-only/u);
  }
});

test("a same-run CI build needs both outputs and skips only the duplicate build and transfer", () => {
  const ci = parse(workflow("pnpm-ci"));
  const deploy = parse(workflow("deploy"));
  const build = deploy.jobs.build;
  for (const key of ["site-id", "site-digest"]) {
    assert.ok(ci.on.workflow_call.outputs[key]);
    assert.equal(deploy.on.workflow_call.inputs[key].default, "");
  }
  const producer = ci.jobs.ci.steps.find((step) => step.id === "site");
  assert.match(producer.if, /refs\/heads\/main/);
  assert.match(producer.run, /quality deploy artifact create/);
  const guard = build.steps.find((step) => step.name === "Require matching CI evidence");
  for (const [id, digest, ok] of [
    ["", "", true],
    ["4", "", false],
    ["", "a".repeat(64), false],
    ["4", "a".repeat(64), true],
    ["1,2", "a".repeat(64), false],
  ]) {
    const result = spawnSync("bash", ["-e", "-c", guard.run], {
      env: { SITE_DIR: "apps/docs/dist", ID: id, DIGEST: digest },
    });
    assert.equal(result.status === 0, ok);
  }
  const verify = build.steps.findIndex((step) => step.run?.includes("artifact verify"));
  assert.ok(verify > 0 && verify < build.steps.findIndex((step) => step.env?.METADATA_SCRIPT));
  for (const id of ["timed", "evidence", "upload"])
    assert.equal(build.steps.find((step) => step.id === id).if, "inputs.site-id == ''");
  assert.match(build.outputs.digest, /inputs.site-digest/);
  assert.match(build.outputs["artifact-id"], /inputs.site-id/);
});
