import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

const workflow = readFileSync(".github/workflows/release.yml", "utf8");

function job(name) {
  const section = workflow.split(/(?=^ {2}[a-z][a-z-]*:\n)/m).find((part) => part.startsWith(`  ${name}:\n`));
  assert.ok(section, `Missing ${name} job`);
  return section;
}

function runStep(jobName, stepName) {
  const section = job(jobName)
    .split(/(?=^ {6}- )/m)
    .find((part) => part.includes(`name: ${stepName}\n`));
  assert.ok(section, `Missing ${stepName} step`);
  const run = section.split("        run: |\n")[1];
  assert.ok(run, `Missing shell script for ${stepName}`);
  return run
    .split("\n")
    .filter((line) => line.startsWith("          "))
    .map((line) => line.slice(10))
    .join("\n");
}

/** Runs one workflow step in a repository with a fake `quality` and `gh`. */
function fixture(t, plan) {
  const directory = mkdtempSync(join(tmpdir(), "quality-release-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const bin = join(directory, "bin");
  mkdirSync(bin);
  mkdirSync(join(directory, "target/debug"), { recursive: true });
  const git = (...args) => execFileSync("git", args, { cwd: directory, encoding: "utf8" }).trim();
  git("init", "--quiet");
  git(
    "-c",
    "user.name=Release test",
    "-c",
    "user.email=release@example.invalid",
    "commit",
    "--quiet",
    "--allow-empty",
    "-m",
    "Fixture",
  );
  const sha = git("rev-parse", "HEAD");
  const outputs = join(directory, "outputs");
  writeFileSync(outputs, "");
  writeFileSync(
    join(directory, "target/debug/quality"),
    plan ? `#!/bin/sh\ncat <<'JSON'\n${JSON.stringify(plan)}\nJSON\n` : "#!/bin/sh\nexit 1\n",
    { mode: 0o755 },
  );
  writeFileSync(join(bin, "gh"), '#!/bin/sh\nprintf "%s\\n" "$FAKE_TAG_SHA"\n', { mode: 0o755 });
  return {
    sha,
    run(jobName, stepName, overrides = {}) {
      return spawnSync("bash", ["--noprofile", "--norc", "-e", "-c", runStep(jobName, stepName)], {
        cwd: directory,
        env: {
          ...process.env,
          PATH: `${bin}:${process.env.PATH}`,
          GITHUB_OUTPUT: outputs,
          GITHUB_REPOSITORY: "fixture/quality",
          GITHUB_SHA: sha,
          RUNNER_TEMP: directory,
          TAG: "v2.0.0",
          FAKE_TAG_SHA: sha,
          ...overrides,
        },
        encoding: "utf8",
      });
    },
    outputs() {
      return Object.fromEntries(
        readFileSync(outputs, "utf8")
          .trim()
          .split("\n")
          .filter(Boolean)
          .map((line) => line.split("=")),
      );
    },
  };
}

for (const [version, prerelease, state, publish] of [
  ["2.0.0", false, "absent", true],
  ["2.0.0-rc.1", true, "draft", true],
  ["2.0.0", false, "released", false],
  ["2.0.0", false, "earlier", false],
]) {
  test(`preparation forwards the plan for ${version} in state ${state}`, (t) => {
    const f = fixture(t, { packages: [{ version, tag: `v${version}`, prerelease, state, publish }] });
    const result = f.run("prepare", "Resolve version");
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(f.outputs(), {
      release: String(publish),
      state,
      tag: `v${version}`,
      version,
      prerelease: String(prerelease),
    });
  });
}

test("a failed release plan stops before anything else runs", (t) => {
  const f = fixture(t);
  assert.notEqual(f.run("prepare", "Resolve version").status, 0);
  assert.deepEqual(f.outputs(), {});
});

test("direct prepublish invocation supplies every boolean Action input", () => {
  const source = readFileSync("packages/action/src/main.ts", "utf8");
  const inputs = [...source.matchAll(/core\.getBooleanInput\("([a-z-]+)"\)/gu)];
  assert.ok(inputs.length > 0);
  const step = job("prepublish-smoke").split("Run bundled Action against staged binary")[1].split("        run: |")[0];
  for (const [, name] of inputs) {
    assert.match(step, new RegExp(`^ +INPUT_${name.toUpperCase()}: "(true|false)"$`, "m"));
  }
});

test("published smoke verifies both the remote tag and the Action checkout", (t) => {
  const f = fixture(t);
  assert.equal(f.run("action-smoke", "Verify published release commit").status, 0);
  const other = "b".repeat(40);
  for (const overrides of [{ FAKE_TAG_SHA: other }, { GITHUB_SHA: other, FAKE_TAG_SHA: other }]) {
    const failure = f.run("action-smoke", "Verify published release commit", overrides);
    assert.equal(failure.status, 1);
    assert.match(failure.stdout, /Published tag and Action checkout must match/);
  }
});

test("an existing release at this commit remains eligible for smoke on reruns", () => {
  const smoke = job("action-smoke");
  assert.match(smoke, /needs\.prepare\.outputs\.state == 'released'/);
  assert.match(smoke, /needs\.prepare\.result == 'success'/);
  assert.match(smoke, /ref: refs\/tags\/\$\{\{ needs\.prepare\.outputs\.tag \}\}/);
});

test("the released binary publishes itself, and only a verified stable release is promoted", () => {
  const publish = job("publish");
  assert.match(publish, /needs: \[prepare, build, prepublish-smoke\]/);
  assert.match(publish, /release publish --package quality --assets release --no-promote/);
  const promote = job("promote-major-tag");
  assert.match(promote, /release promote --package quality/);
  assert.match(promote, /needs: \[prepare, action-smoke\]/);
  assert.match(
    promote,
    /if: >-\n {6}always\(\) &&\n {6}needs\.prepare\.result == 'success' &&\n {6}needs\.action-smoke\.result == 'success' &&\n {6}needs\.prepare\.outputs\.prerelease == 'false'/,
  );
  for (const privileged of [publish, promote]) {
    assert.match(privileged, /contents: write/);
    assert.match(privileged, /persist-credentials: false/);
    // Dependencies and build scripts never run with a token that can write.
    assert.doesNotMatch(privileged, /\b(?:node|pnpm|npm|cargo) /);
  }
  for (const name of ["prepare", "validate", "build-intel", "build", "prepublish-smoke", "action-smoke"]) {
    assert.doesNotMatch(job(name), /contents: write/);
  }
});
