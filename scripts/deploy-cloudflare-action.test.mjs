import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmod, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import test from "node:test";

import {
  branchHead,
  checkDeployment,
  findWrangler,
  isSuperseded,
  pathFilter,
  readOptions,
  requireProduction,
  runAction,
  wranglerArguments,
} from "../actions/deploy-cloudflare/deploy.mjs";

const actionDirectory = resolve("actions/deploy-cloudflare");
const sha = "a".repeat(40);
const newerSha = "b".repeat(40);
const success = (url, body = "") => ({ ok: true, status: 200, url, text: () => Promise.resolve(body) });
const failed = (url, status) => ({ ...success(url), ok: false, status });
const json = (value) => Promise.resolve({ ok: true, status: 200, json: () => Promise.resolve(value) });
const github = { env: { GITHUB_REPOSITORY: "example/site" }, token: "test-github-token" };
const log = () => undefined;

async function withCheckout(run) {
  const root = await realpath(await mkdtemp(join(tmpdir(), "quality-deploy-")));
  try {
    const bin = join(root, "node_modules", ".bin");
    await mkdir(bin, { recursive: true });
    await mkdir(join(root, "apps", "web"), { recursive: true });
    const wrangler = join(bin, "wrangler");
    await writeFile(
      wrangler,
      '#!/bin/sh\nprintf "%s\\n" "$PWD" "$@" > "$RECORD"\nenv | grep "^INPUT_" >> "$RECORD"\nexit "$WRANGLER_EXIT"\n',
    );
    await chmod(wrangler, 0o755);
    const output = join(root, "output");
    const record = join(root, "record");
    await writeFile(output, "");
    await run({
      root,
      wrangler,
      record,
      output,
      env: {
        PATH: process.env.PATH,
        CLOUDFLARE_ACCOUNT_ID: "test-account",
        CLOUDFLARE_API_TOKEN: "test-token",
        GITHUB_OUTPUT: output,
        GITHUB_REF: "refs/heads/main",
        GITHUB_REPOSITORY: "example/site",
        GITHUB_WORKSPACE: root,
        "INPUT_GITHUB-TOKEN": "test-github-token",
        RECORD: record,
        WRANGLER_EXIT: "0",
      },
    });
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}

test("the action reads every input it declares", async () => {
  const [action, source] = await Promise.all([
    readFile(join(actionDirectory, "action.yml"), "utf8"),
    readFile(join(actionDirectory, "deploy.mjs"), "utf8"),
  ]);
  const inputs = action.slice(action.indexOf("inputs:"), action.indexOf("outputs:"));
  const declared = [...inputs.matchAll(/^ {2}([a-z-]+):$/gmu)].map((match) => match[1]).sort();
  const read = [...new Set([...source.matchAll(/input\("([a-z-]+)"\)/gu)].map((match) => match[1]))].sort();
  assert.deepEqual(read, declared);
  assert.match(action, /using: node24\n {2}main: index\.mjs/u);
});

test("Pages and Worker deployments build their own Wrangler commands", () => {
  const worker = readOptions({ INPUT_ARGUMENTS: "--env\nproduction\n\n--message=two words" });
  assert.deepEqual(wranglerArguments(worker), ["deploy", "--env", "production", "--message=two words"]);
  const pages = readOptions({ "INPUT_PAGES-PROJECT": "docs", INPUT_DIRECTORY: "dist", INPUT_BRANCH: "trunk" });
  assert.deepEqual(wranglerArguments(pages), ["pages", "deploy", "dist", "--project-name=docs", "--branch=trunk"]);
});

test("invalid inputs stop before a deployment", () => {
  const cases = [
    [{ "INPUT_PAGES-PROJECT": "docs" }, /needs directory/u],
    [{ INPUT_DIRECTORY: "dist" }, /needs pages-project/u],
    [{ "INPUT_SKIP-SUPERSEDED": "yes" }, /true or false/u],
    [{ "INPUT_WORKING-DIRECTORY": "../other" }, /inside the checkout/u],
    [{ "INPUT_SMOKE-URLS": "http://example.com" }, /HTTPS/u],
    [{ "INPUT_SMOKE-URLS": "/health" }, /HTTPS/u],
    [{ "INPUT_REVISION-URL": "http://example.com/release.json" }, /HTTPS/u],
    [{ "INPUT_SUPERSEDED-PATHS": "site/**" }, /needs skip-superseded/u],
    [{ "INPUT_SKIP-SUPERSEDED": "true", "INPUT_SUPERSEDED-PATHS": "site/[ab].ts" }, /supports \*, \*\*/u],
  ];
  for (const [env, expected] of cases) assert.throws(() => readOptions(env), expected);
});

test("only the production branch deploys, and missing credentials are named", () => {
  const env = { CLOUDFLARE_ACCOUNT_ID: "test-account", CLOUDFLARE_API_TOKEN: "test-token" };
  for (const ref of ["refs/heads/feature", "refs/tags/main", "refs/pull/1/merge", undefined]) {
    assert.throws(() => requireProduction({ ...env, GITHUB_REF: ref }, "main"), /only from refs\/heads\/main/u);
  }
  assert.throws(
    () => requireProduction({ GITHUB_REF: "refs/heads/main", CLOUDFLARE_ACCOUNT_ID: "test-account" }, "main"),
    /Missing CLOUDFLARE_API_TOKEN\./u,
  );
  assert.doesNotThrow(() => requireProduction({ ...env, GITHUB_REF: "refs/heads/main" }, "main"));
});

test("Wrangler comes from the checkout, never from its parents or PATH", async () => {
  await withCheckout(async ({ root, wrangler }) => {
    const web = join(root, "apps", "web");
    await mkdir(join(web, "node_modules"));
    assert.equal(findWrangler({ workingDirectory: web, workspace: root }), wrangler);
    assert.throws(() => findWrangler({ workingDirectory: web, workspace: web }), /not installed/u);
  });
});

test("the action runs Wrangler in its directory without the GitHub token", async () => {
  await withCheckout(async ({ root, env, output, record }) => {
    const result = spawnSync(process.execPath, [join(actionDirectory, "index.mjs")], {
      encoding: "utf8",
      env: {
        ...env,
        "INPUT_PAGES-PROJECT": "docs",
        INPUT_DIRECTORY: "dist with space",
        "INPUT_WORKING-DIRECTORY": "apps/web",
      },
    });
    assert.equal(result.status, 0, result.stdout + result.stderr);
    assert.deepEqual((await readFile(record, "utf8")).trimEnd().split("\n"), [
      join(root, "apps", "web"),
      "pages",
      "deploy",
      "dist with space",
      "--project-name=docs",
      "--branch=main",
    ]);
    assert.equal(await readFile(output, "utf8"), "deployed=true\n");
  });
});

test("a Wrangler failure fails the step without reporting a deployment", async () => {
  await withCheckout(async ({ env, output }) => {
    const result = spawnSync(process.execPath, [join(actionDirectory, "index.mjs")], {
      encoding: "utf8",
      env: { ...env, WRANGLER_EXIT: "3" },
    });
    assert.equal(result.status, 1);
    assert.match(result.stdout, /^::error::Wrangler failed \(exit code 3\)\.$/mu);
    assert.equal(await readFile(output, "utf8"), "");
  });
});

test("a superseded commit is skipped only when the workflow asks for it", async () => {
  await withCheckout(async ({ env, output, wrangler }) => {
    const commands = [];
    const spawn = (command) => {
      commands.push(command);
      return { status: 0, stdout: `${sha}\n` };
    };
    const requestHead = (head) => async () => ({ ok: true, json: async () => ({ sha: head }) });
    const guarded = { ...env, "INPUT_SKIP-SUPERSEDED": "true" };

    await runAction({ env: guarded, spawn, request: requestHead(newerSha) });
    assert.deepEqual(commands, ["git"]);
    assert.equal(await readFile(output, "utf8"), "deployed=false\n");

    await runAction({ env: guarded, spawn, request: requestHead(sha) });
    assert.deepEqual(commands, ["git", "git", wrangler]);

    await runAction({
      env,
      spawn,
      request: async () => assert.fail("The default must not read the branch."),
    });
    assert.deepEqual(commands, ["git", "git", wrangler, wrangler]);
  });
});

test("an unreadable production branch is an error, not permission to deploy", async () => {
  await assert.rejects(
    branchHead("main", { ...github, request: () => Promise.resolve({ ok: false, status: 403 }) }),
    /Cannot read the production branch from GitHub \(HTTP 403\)/u,
  );
  await assert.rejects(branchHead("main", { ...github, request: () => json({}) }), /returned no commit/u);
  await assert.rejects(branchHead("main", { ...github, token: "" }), /needs GITHUB_REPOSITORY and github-token/u);
});

test("path patterns follow the rules of a workflow paths filter", () => {
  const matching = (patterns, names) => names.filter(pathFilter(patterns));
  const files = ["README.md", "site/index.ts", "site/docs/a.md", "site-old/a.ts", "package.json"];
  assert.deepEqual(matching(["site/**"], files), ["site/index.ts", "site/docs/a.md"]);
  assert.deepEqual(matching(["site/*"], files), ["site/index.ts"]);
  assert.deepEqual(matching(["**/*.md"], files), ["README.md", "site/docs/a.md"]);
  assert.deepEqual(matching(["**.md"], files), ["README.md", "site/docs/a.md"]);
  assert.deepEqual(matching(["package.json"], [...files, "package-json"]), ["package.json"]);
  assert.deepEqual(matching(["site/**", "!site/docs/**"], files), ["site/index.ts"]);
  assert.deepEqual(matching(["site/**", "!site/**", "site/index.ts"], files), ["site/index.ts"]);
  assert.deepEqual(matching(["!**.md", "!site/**"], files), ["site-old/a.ts", "package.json"]);
});

test("newer commits supersede a deployment only when they changed its files", async () => {
  const requested = [];
  const compare = (files, status = "ahead") => ({
    ...github,
    request: (url) => {
      requested.push(url);
      return json({ status, files });
    },
  });
  const revisions = { source: sha, head: newerSha, patterns: ["site/**"] };

  assert.equal(await isSuperseded({ ...revisions, head: sha }, compare([])), false);
  assert.equal(await isSuperseded({ ...revisions, patterns: [] }, compare([])), true);
  assert.deepEqual(requested, []);

  assert.equal(await isSuperseded(revisions, compare([{ filename: "README.md" }])), false);
  assert.deepEqual(requested, [`https://api.github.com/repos/example/site/compare/${sha}...${newerSha}`]);
  assert.equal(await isSuperseded(revisions, compare([{ filename: "site/index.ts" }])), true);
  const moved = [{ filename: "old/index.ts", previous_filename: "site/index.ts" }];
  assert.equal(await isSuperseded(revisions, compare(moved)), true);
});

test("a comparison that cannot be trusted stops the deployment", async () => {
  const revisions = { source: sha, head: newerSha, patterns: ["site/**"] };
  const compare = (value) => ({ ...github, request: () => json(value) });
  await assert.rejects(isSuperseded(revisions, compare({ status: "diverged", files: [] })), /no longer contains/u);
  await assert.rejects(isSuperseded(revisions, compare({ status: "ahead" })), /no longer contains/u);
  const files = Array.from({ length: 300 }, (_, index) => ({ filename: `docs/${index}.md` }));
  await assert.rejects(isSuperseded(revisions, compare({ status: "ahead", files })), /Too many files/u);
});

test("smoke checks retry, then list every failure and say that the deployment stayed live", async () => {
  const url = "https://example.com/health";
  const replies = [failed(url, 503), success(url)];
  const waits = [];
  const sleep = (ms) => Promise.resolve(waits.push(ms));
  await checkDeployment([{ url }], { request: () => Promise.resolve(replies.shift()), sleep, log });
  assert.equal(waits.length, 1);

  let requests = 0;
  const request = () => {
    requests += 1;
    return Promise.reject(new Error("connection refused"));
  };
  await assert.rejects(
    checkDeployment([{ url }, { url: "https://example.com/" }], { request, sleep, log }),
    /health \(connection refused\), https:\/\/example\.com\/ \(connection refused\)\. Nothing was rolled back\./u,
  );
  assert.equal(requests, 12);
});

test("a redirect to another host does not pass a smoke check", async () => {
  const request = () => Promise.resolve(success("https://login.example.net/"));
  await assert.rejects(
    checkDeployment([{ url: "https://example.com/" }], { request, sleep: () => Promise.resolve(), log }),
    /redirected to https:\/\/login\.example\.net/u,
  );
});

test("the revision check waits for the deployed commit and names what is live instead", async () => {
  const url = "https://example.com/release.json";
  const body = (revision) => JSON.stringify({ revision });
  const context = (...bodies) => ({
    request: () => Promise.resolve(success(url, bodies.length > 1 ? bodies.shift() : bodies[0])),
    sleep: () => Promise.resolve(),
    log,
  });
  const checks = [{ url, revision: newerSha }];
  await checkDeployment(checks, context(body(sha), body(newerSha)));
  await assert.rejects(checkDeployment(checks, context(body(sha))), new RegExp(`still serves ${sha}`, "u"));
  await assert.rejects(checkDeployment(checks, context("{}")), /no revision field/u);
  await assert.rejects(checkDeployment(checks, context("null")), /no revision field/u);
  await assert.rejects(checkDeployment(checks, context("<html>")), /is not JSON/u);
});

test("the action connects both checks to the checked-out commit", async () => {
  await withCheckout(async ({ env, output }) => {
    const requested = [];
    const request = (url) => {
      requested.push(url);
      if (url.includes("/compare/")) return json({ status: "ahead", files: [{ filename: "README.md" }] });
      if (url.includes("/commits/")) return json({ sha: newerSha });
      return Promise.resolve(success(url, JSON.stringify({ revision: sha })));
    };
    await runAction({
      env: {
        ...env,
        "INPUT_SKIP-SUPERSEDED": "true",
        "INPUT_SUPERSEDED-PATHS": "site/**",
        "INPUT_REVISION-URL": "https://example.com/release.json",
      },
      request,
      spawn: () => ({ status: 0, stdout: `${sha}\n` }),
    });
    assert.equal(requested.length, 3);
    assert.equal(await readFile(output, "utf8"), "deployed=true\n");
  });
});
