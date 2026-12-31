import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { parse } from "yaml";

test("only one live artifact from the exact trusted release attempt is eligible", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "quality-reuse-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const sha = execFileSync("git", ["rev-parse", "HEAD"], { encoding: "utf8" }).trim();
  const repo = "fixture/lumen";
  const path = ".github/workflows/release.yml";
  const source = {
    head_repository: { full_name: repo },
    head_branch: "main",
    head_sha: sha,
    path,
    event: "push",
    conclusion: "success",
    id: 34,
    run_attempt: 2,
  };
  const digest = "a".repeat(64);
  const artifact = { name: `quality-docs-2-${digest}`, id: 23, expired: false };
  const output = join(dir, "output");
  const event = join(dir, "event");
  writeFileSync(
    join(dir, "gh"),
    `#!/bin/sh
test "$*" = "api repos/fixture/lumen/actions/runs/34/artifacts?per_page=100" || exit 1
echo "$LIST"
`,
    { mode: 0o755 },
  );
  function find(overrides, artifacts = [artifact], total = artifacts.length) {
    writeFileSync(event, JSON.stringify({ workflow_run: { ...source, ...overrides } }));
    writeFileSync(output, "");
    execFileSync("bash", ["actions/reuse-site/find.sh"], {
      env: {
        ...process.env,
        PATH: `${dir}:${process.env.PATH}`,
        GITHUB_EVENT_NAME: "workflow_run",
        GITHUB_REF: "refs/heads/main",
        GITHUB_EVENT_PATH: event,
        GITHUB_REPOSITORY: repo,
        GITHUB_SHA: sha,
        GITHUB_OUTPUT: output,
        PRODUCER: path,
        TARGET: "docs",
        DIRECTORY: "unused-output",
        LIST: JSON.stringify({ artifacts, total_count: total }),
      },
    });
    return readFileSync(output, "utf8");
  }
  assert.equal(find({}), `id=23\ndigest=${digest}\n`);
  for (const change of [
    { head_repository: { full_name: "fork/lumen" } },
    { head_sha: "old" },
    { head_branch: "feature" },
    { path: "other" },
    { event: "pull_request" },
    { conclusion: "failure" },
    { run_attempt: 1 },
  ])
    assert.equal(find(change), "");
  for (const entries of [
    [],
    [artifact, artifact],
    [{ ...artifact, expired: true }],
    [{ ...artifact, name: "quality-docs-2-bad" }],
  ])
    assert.equal(find({}, entries), "");
  assert.equal(find({}, [artifact], 105), "");
});

test("only verified reuse skips duplicate checks and production still verifies the new digest", () => {
  const yaml = (file) => readFileSync(file, "utf8");
  const release = parse(yaml(".github/workflows/release.yml")).jobs.validate.steps;
  const action = parse(yaml("actions/reuse-site/action.yml")).runs.steps;
  const build = parse(yaml(".github/workflows/deploy-site.yml")).jobs.build.steps;
  assert.ok(
    release.findIndex((step) => step.id === "site") >
      release.findIndex((step) => step.run === "pnpm run validate:release"),
  );
  assert.match(
    release.find((step) => step.with?.path === "apps/site/.astro-dist").with.name,
    /github.run_attempt.*steps.site.outputs.digest/,
  );
  assert.match(action.at(-1).run, /GITHUB_RUN_ID="\$SOURCE_RUN" "\$CLI" deploy artifact verify.*\n.*reused=true/);
  assert.deepEqual(
    build.filter((step) => step.if).map((step) => step.if),
    Array(2).fill("steps.prior.outputs.reused != 'true'"),
  );
  assert.equal(build.find((step) => step.id === "evidence").if, undefined);
});
