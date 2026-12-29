import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

const workflow = readFileSync(".github/workflows/release.yml", "utf8");

test("the docs site and CLI share a major version", () => {
  const cli = JSON.parse(readFileSync("crates/quality-cli/package.json", "utf8"));
  const site = JSON.parse(readFileSync("apps/site/package.json", "utf8"));
  assert.equal(site.version.split(".")[0], cli.version.split(".")[0], "Release the site with the Quality major");
});

function job(name) {
  const section = workflow.split(/(?=^ {2}[a-z][a-z-]*:\n)/m).find((part) => part.startsWith(`  ${name}:\n`));
  assert.ok(section, `Missing ${name} job`);
  return section;
}

/** The jobs that a job waits for. */
function needs(name) {
  const value = job(name).match(/^ {4}needs: (.+)$/m)?.[1];
  assert.ok(value, `${name} needs no job`);
  return value.startsWith("[") ? value.slice(1, -1).split(", ") : [value];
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

/** The fake `quality`: it prints a plan, or fails with a message, or fails silently. */
function fakeQuality(plan) {
  if (typeof plan === "string") {
    return `#!/bin/sh\ncat >&2 <<'LOG'\nChecking the release\n\n${plan}\nLOG\nexit 2\n`;
  }
  return plan ? `#!/bin/sh\ncat <<'JSON'\n${JSON.stringify(plan)}\nJSON\n` : "#!/bin/sh\nexit 1\n";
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
  writeFileSync(join(directory, "target/debug/quality"), fakeQuality(plan), { mode: 0o755 });
  writeFileSync(join(bin, "gh"), '#!/bin/sh\nprintf "%s\\n" "$FAKE_TAG_SHA"\n', { mode: 0o755 });
  return {
    directory,
    bin,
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
    const f = fixture(t, {
      packages: [{ name: "quality", version, tag: `v${version}`, prerelease, state, publish }],
    });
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
  const result = f.run("prepare", "Resolve version");
  assert.notEqual(result.status, 0);
  assert.match(result.stdout, /^::error title=No release plan::quality release publish --dry-run failed/m);
  assert.deepEqual(f.outputs(), {});
});

test("a waiting quality package names the reason in the error", (t) => {
  const reason = "quality: `quality` waits for the next release: 2.0.0 has pending changes and no notes";
  const f = fixture(t, reason);
  const result = f.run("prepare", "Resolve version");
  assert.notEqual(result.status, 0);
  assert.ok(result.stdout.includes(`::error title=No release plan::${reason}\n`), result.stdout);
  assert.match(result.stderr, /Checking the release/);
  assert.deepEqual(f.outputs(), {});
});

for (const [description, packages] of [
  ["no package", []],
  ["another package", [{ name: "site", version: "1.0.0", tag: null, prerelease: false, state: null, publish: false }]],
]) {
  test(`a plan with ${description} fails instead of skipping the release`, (t) => {
    const f = fixture(t, { packages });
    const result = f.run("prepare", "Resolve version");
    assert.notEqual(result.status, 0);
    assert.match(result.stdout, /^::error title=Unexpected release plan::/m);
    assert.deepEqual(f.outputs(), {});
  });
}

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

const npmPackages = [
  "quality-darwin-arm64",
  "quality-darwin-x64",
  "quality-linux-arm64-gnu",
  "quality-linux-x64-gnu",
  "quality-win32-x64",
  "quality",
];

const platformPackages = npmPackages.filter((name) => name !== "quality");

// Use a separate process per package, just like the publisher. The barrier proves overlap
// without relying on how quickly the test runner can start the processes.
const fakeNpm = String.raw`#!/bin/sh
printf '%s\n' "$*" >> "$NPM_LOG"
case "$1 $3" in
  "view dist-tags")
    [ "$4" = --json ] && [ -z "$FAKE_TAGS_FAIL" ] || exit 1
    printf '%s' "$FAKE_DIST_TAGS"
    exit 0 ;;
  "view versions")
    [ "$4" = --json ] || exit 1
    case " $FAKE_VIEW_FAIL " in *" $2 "*) exit 1 ;; esac
    case " $FAKE_PUBLISHED " in
      *" $2 "*) printf '["0.0.0","%s"]' "$VERSION" ;;
      *) printf '%s' "$FAKE_VERSIONS" ;;
    esac
    exit 0 ;;
esac
[ "$1" = publish ] || exit 1
# npm 12 treats paths without ./ as GitHub repositories.
case "$2" in ./packs/*.tgz) ;; *) exit 1 ;; esac
log() { printf '%s %s\n' "$1" "$file" >> "$NPM_LOG"; }
file=$2
log start
for name in $FAKE_FAIL; do
  if [ "$file" = "./packs/santi020k-$name-$VERSION.tgz" ]; then log failed; exit 1; fi
done
if [ "$file" != "./packs/santi020k-quality-$VERSION.tgz" ]; then
  if [ -n "$FAKE_BARRIER" ]; then
    touch "$FAKE_STARTED/$(basename "$file")"
    for attempt in $(seq 1 300); do
      set -- "$FAKE_STARTED"/*
      if [ "$#" -ge "$FAKE_BARRIER" ]; then log overlap; break; fi
      sleep 0.01
    done
  fi
  if [ -n "$FAKE_DELAY" ]; then sleep "$FAKE_DELAY"; fi
fi
log done
`;

/**
 * Runs the npm publishing step with the packed packages of `version` and the fake `npm` above.
 * `published` lists the packages that npm has at `version` already.
 */
function publishToNpm(
  t,
  version,
  { latest = "", distTags, tagsFail = false, versions, viewFail = [], published = [], fail = [], barrier, delay } = {},
) {
  const f = fixture(t);
  const log = join(f.directory, "npm.log");
  const started = join(f.directory, "started");
  writeFileSync(log, "");
  mkdirSync(started);
  for (const name of npmPackages) {
    const payload = join(f.directory, "payload", name, "package");
    mkdirSync(payload, { recursive: true });
    writeFileSync(join(payload, "package.json"), JSON.stringify({ name: `@santi020k/${name}`, version }));
    mkdirSync(join(f.directory, "packs"), { recursive: true });
    execFileSync("tar", ["-czf", join(f.directory, "packs", `santi020k-${name}-${version}.tgz`), "package"], {
      cwd: join(payload, ".."),
    });
  }
  writeFileSync(join(f.bin, "npm"), fakeNpm, { mode: 0o755 });
  const environment = {
    VERSION: version,
    NPM_LOG: log,
    FAKE_DIST_TAGS: distTags ?? JSON.stringify({ latest }),
    FAKE_VERSIONS: versions ?? '["0.0.0"]',
    FAKE_PUBLISHED: published.map((name) => `@santi020k/${name}`).join(" "),
    FAKE_VIEW_FAIL: viewFail.map((name) => `@santi020k/${name}`).join(" "),
    FAKE_FAIL: fail.join(" "),
    FAKE_STARTED: started,
  };
  for (const [key, value] of [
    ["FAKE_TAGS_FAIL", tagsFail ? "1" : undefined],
    ["FAKE_BARRIER", barrier && String(barrier)],
    ["FAKE_DELAY", delay && String(delay)],
  ]) {
    if (value !== undefined) environment[key] = value;
  }
  const result = f.run("npm-publish", "Publish the packages that npm does not have", environment);
  const events = readFileSync(log, "utf8").split("\n").filter(Boolean);

  return {
    result,
    events,
    published: events.filter((line) => line.startsWith("publish ")),
    /** The tarballs that logged `kind`, such as `done` or `overlap`, sorted. */
    logged: (kind) =>
      events
        .filter((line) => line.startsWith(`${kind} `))
        .map((line) => line.slice(kind.length + 1))
        .sort(),
  };
}

const tarball = (name, version = "4.0.0") => `./packs/santi020k-${name}-${version}.tgz`;
const publishCommand = (name, version, tag) =>
  `publish ${tarball(name, version)} --access public --provenance --tag ${tag} --ignore-scripts`;

/** Asserts that @santi020k/quality started only after every binary package finished. */
function assertMainLast(events, version = "4.0.0") {
  const main = events.indexOf(`start ${tarball("quality", version)}`);
  assert.ok(main >= 0, "@santi020k/quality was not published");
  for (const name of platformPackages) {
    const done = events.indexOf(`done ${tarball(name, version)}`);
    assert.ok(done >= 0 && done < main, `${name} did not finish before @santi020k/quality started`);
  }
  assert.equal(events.at(-1), `done ${tarball("quality", version)}`);
}

for (const [version, latest, tag] of [
  ["4.0.0", "3.0.0", "latest"],
  ["4.0.0", "0.0.0", "latest"],
  ["4.0.0", "4.0.0", "latest"],
  ["4.0.1", "4.1.0", "release-4.0"],
  ["4.1.0", "4.0.10", "latest"],
  ["4.1.0-rc.1", "4.0.0", "rc"],
  ["4.1.0-0", "4.0.0", "next"],
]) {
  test(`npm publishes ${version} under the ${tag} tag when npm's latest is ${latest}`, (t) => {
    const { result, published, events } = publishToNpm(t, version, { latest });

    assert.equal(result.status, 0, result.stderr + result.stdout);
    assert.deepEqual(
      published.slice(0, -1).sort(),
      platformPackages.map((name) => publishCommand(name, version, tag)).sort(),
    );
    assert.equal(published.at(-1), publishCommand("quality", version, tag));
    assertMainLast(events, version);
  });
}

test("npm 12 dist-tags inside a one-element array still name the latest version", (t) => {
  for (const [version, latest, tag] of [
    ["4.8.0", "4.7.0", "latest"],
    ["4.6.1", "4.7.0", "release-4.6"],
  ]) {
    const { result, published } = publishToNpm(t, version, { distTags: JSON.stringify([{ latest }]) });
    assert.equal(result.status, 0, result.stderr + result.stdout);
    assert.equal(published.length, npmPackages.length);
    assert.equal(published.at(-1), publishCommand("quality", version, tag));
  }
});

test("npm 12 version lists as a flat array find what npm has", (t) => {
  const missing = publishToNpm(t, "4.8.0", { latest: "4.7.0", versions: '["0.0.0","4.6.0","4.7.0"]' });
  assert.equal(missing.result.status, 0, missing.result.stderr + missing.result.stdout);
  assert.equal(missing.published.length, npmPackages.length);

  const present = publishToNpm(t, "4.7.0", { latest: "4.7.0", versions: '["0.0.0","4.7.0"]' });
  assert.equal(present.result.status, 0, present.result.stderr + present.result.stdout);
  assert.deepEqual(present.published, []);
});

test("prerelease tags never ask npm for its latest version", (t) => {
  for (const [version, tag] of [
    ["4.1.0-rc.1", "rc"],
    ["4.1.0-0", "next"],
  ]) {
    const { result, published, events } = publishToNpm(t, version, { tagsFail: true });
    assert.equal(result.status, 0, result.stderr + result.stdout);
    assert.ok(!events.some((line) => line.includes("dist-tags")), events.join("\n"));
    assert.equal(published.at(-1), publishCommand("quality", version, tag));
  }
});

test("an unreadable or unclear npm latest version stops a stable release before it publishes anything", (t) => {
  const failed = publishToNpm(t, "4.0.1", { tagsFail: true });
  assert.notEqual(failed.result.status, 0);
  assert.match(failed.result.stdout, /::error::Could not read the npm dist-tags of @santi020k\/quality/);
  assert.deepEqual(failed.published, []);

  for (const distTags of [
    "",
    "not json",
    "{}",
    '{"next":"4.1.0-0"}',
    '{"latest":""}',
    '{"latest":4}',
    '{"latest":"banana"}',
    '{"latest":"4.1.0-rc.1"}',
    '{"latest":"4.1"}',
    '{"latest":"04.0.0"}',
    '{"latest":"3.0.0"} {"latest":"4.1.0"}',
    '["4.1.0"]',
    "[]",
    "[{}]",
    "[null]",
    "[[]]",
    '[[{"latest":"4.0.0"}]]',
    '[{"latest":"4.0.0"},{"latest":"4.1.0"}]',
    '[{"latest":"4.0.0"}] [{"latest":"4.0.0"}]',
    '[{"latest":"4.1.0-rc.1"}]',
    '[{"latest":"04.0.0"}]',
    '[{"latest":4}]',
    '[{"next":"4.1.0-0"}]',
    "null",
    '"4.0.0"',
  ]) {
    const { result, published } = publishToNpm(t, "4.0.1", { distTags });
    assert.notEqual(result.status, 0, distTags);
    assert.match(result.stdout, /::error::npm did not name a stable latest version of @santi020k\/quality/, distTags);
    assert.deepEqual(published, [], `${distTags} would risk moving latest back`);
  }
});

test("the binary packages publish at the same time, and @santi020k/quality last", (t) => {
  const { result, events, logged } = publishToNpm(t, "4.0.0", { latest: "3.0.0", barrier: platformPackages.length });

  assert.equal(result.status, 0, result.stderr + result.stdout);
  assert.deepEqual(
    logged("overlap"),
    platformPackages.map((name) => tarball(name)).sort(),
    "every binary package was publishing while all the others had started",
  );
  assertMainLast(events);
});

test("a rerun publishes only the npm packages that npm does not have", (t) => {
  const { result, published, events } = publishToNpm(t, "4.0.0", {
    latest: "3.0.0",
    published: ["quality-darwin-arm64", "quality-linux-x64-gnu"],
  });

  assert.equal(result.status, 0, result.stderr + result.stdout);
  assert.match(result.stdout, /@santi020k\/quality-darwin-arm64@4\.0\.0 is already on npm\./);
  assert.match(result.stdout, /@santi020k\/quality-linux-x64-gnu@4\.0\.0 is already on npm\./);
  assert.deepEqual(
    published
      .slice(0, -1)
      .map((line) => line.split(" ")[1])
      .sort(),
    ["quality-darwin-x64", "quality-linux-arm64-gnu", "quality-win32-x64"].map((name) => tarball(name)).sort(),
  );
  assert.equal(published.at(-1).split(" ")[1], tarball("quality"));
  const main = events.indexOf(`start ${tarball("quality")}`);
  for (const name of ["quality-darwin-x64", "quality-linux-arm64-gnu", "quality-win32-x64"]) {
    assert.ok(events.indexOf(`done ${tarball(name)}`) < main, name);
  }

  const done = publishToNpm(t, "4.0.0", { latest: "4.0.0", published: npmPackages });
  assert.equal(done.result.status, 0, done.result.stderr + done.result.stdout);
  assert.deepEqual(done.published, []);
  assert.match(done.result.stdout, /@santi020k\/quality@4\.0\.0 is already on npm\./);
});

test("npm answering with one version as a string still finds what it has", (t) => {
  const missing = publishToNpm(t, "4.0.0", { latest: "3.0.0", versions: '"0.0.0"' });
  assert.equal(missing.result.status, 0, missing.result.stderr + missing.result.stdout);
  assert.equal(missing.published.length, npmPackages.length);

  const present = publishToNpm(t, "4.0.0", { latest: "3.0.0", versions: '"4.0.0"' });
  assert.equal(present.result.status, 0, present.result.stderr + present.result.stdout);
  assert.deepEqual(present.published, []);
});

test("a failed npm publication waits for the other binaries and never publishes @santi020k/quality", (t) => {
  const { result, events, logged } = publishToNpm(t, "4.0.0", {
    latest: "3.0.0",
    fail: ["quality-linux-arm64-gnu"],
    delay: 0.1,
  });

  assert.notEqual(result.status, 0);
  assert.match(result.stdout, /::error::Could not publish @santi020k\/quality-linux-arm64-gnu\./);
  assert.match(result.stdout, /::error::A binary package is not on npm, so @santi020k\/quality is not published\./);
  assert.deepEqual(logged("failed"), [tarball("quality-linux-arm64-gnu")]);
  // The slower binaries were not abandoned, so a rerun finds them on npm.
  assert.deepEqual(
    logged("done"),
    platformPackages
      .filter((name) => name !== "quality-linux-arm64-gnu")
      .map((name) => tarball(name))
      .sort(),
  );
  assert.ok(!events.some((line) => line.startsWith(`publish ${tarball("quality")}`)), events.join("\n"));
});

test("a failed or unclear version lookup is an error, not a missing version", (t) => {
  const failed = publishToNpm(t, "4.0.0", { latest: "3.0.0", viewFail: ["quality-darwin-x64"] });
  assert.notEqual(failed.result.status, 0);
  assert.match(
    failed.result.stdout,
    /::error::Could not check whether npm has @santi020k\/quality-darwin-x64@4\.0\.0\./,
  );
  assert.ok(!failed.published.some((line) => line.includes("quality-darwin-x64")), "no blind publish");
  assert.ok(!failed.published.some((line) => line.includes(tarball("quality"))));
  assert.equal(failed.logged("done").length, platformPackages.length - 1);

  for (const versions of ["", "not json", "{}", "null", "[]", "[4]", '["garbage"]', '"4.0.0" "0.0.0"']) {
    const { result, published } = publishToNpm(t, "4.0.0", { latest: "3.0.0", versions });
    assert.notEqual(result.status, 0, versions);
    assert.match(result.stdout, /::error::npm did not answer with a version list for @santi020k\//, versions);
    assert.deepEqual(published, [], versions);
  }
});

/**
 * Runs the check that installs the published package, with a fake `npm` that acts like the registry
 * just after publishing: until attempt `ready`, it installs the launcher without this runner's
 * binary, and it reuses an install that its cache already has, as npm exec does.
 */
function installFromNpm(t, ready, { printed = "quality $VERSION" } = {}) {
  const f = fixture(t);
  const attempts = join(f.directory, "attempts");
  const sleeps = join(f.directory, "sleeps");
  writeFileSync(attempts, "0");
  writeFileSync(sleeps, "");
  // Each wait is logged after the attempt count at that moment, so the test sees when it happened.
  writeFileSync(join(f.bin, "sleep"), '#!/bin/sh\nprintf "%s %s\\n" "$(cat "$ATTEMPTS")" "$1" >> "$SLEEPS"\n', {
    mode: 0o755,
  });
  writeFileSync(
    join(f.bin, "npm"),
    [
      "#!/bin/sh",
      'cache="$HOME/.npm"',
      'while [ $# -gt 0 ]; do case "$1" in --cache) cache=$2; shift ;; esac; shift; done',
      'attempt=$(($(cat "$ATTEMPTS") + 1)); echo "$attempt" > "$ATTEMPTS"',
      'if [ -e "$cache/_npx/launcher" ] || [ "$attempt" -lt "$READY" ]; then',
      '  mkdir -p "$cache/_npx"; touch "$cache/_npx/launcher"',
      '  echo "@santi020k/quality-linux-x64-gnu is not installed" >&2; exit 1',
      "fi",
      `echo "${printed}"`,
      "",
    ].join("\n"),
    { mode: 0o755 },
  );
  const result = f.run("npm-verify", "Install @santi020k/quality from npm", {
    VERSION: "4.0.0",
    ATTEMPTS: attempts,
    SLEEPS: sleeps,
    READY: String(ready),
    HOME: f.directory,
    TMPDIR: f.directory,
  });
  const waits = readFileSync(sleeps, "utf8")
    .split("\n")
    .filter(Boolean)
    .map((line) => line.split(" ").map(Number));

  return {
    result,
    attempts: Number(readFileSync(attempts, "utf8")),
    // Each wait as [the attempts made before it, its seconds].
    waits,
    seconds: waits.map(([, seconds]) => seconds),
  };
}

test("the npm check tries at once and starts each attempt from an empty cache", (t) => {
  const script = runStep("npm-verify", "Install @santi020k/quality from npm");
  assert.match(script, /npm exec --cache "\$cache" --prefer-online --fetch-retries=0/);
  const first = installFromNpm(t, 1);
  assert.equal(first.result.status, 0, first.result.stderr + first.result.stdout);
  assert.equal(first.attempts, 1);
  assert.deepEqual(first.waits, [], "The first attempt does not wait.");

  // An install without the binary would be reused from the cache if the attempts shared one.
  const { result, attempts, waits } = installFromNpm(t, 3);
  assert.equal(result.status, 0, result.stderr + result.stdout);
  assert.equal(attempts, 3);
  assert.deepEqual(waits, [
    [1, 1],
    [2, 2],
  ]);
});

test("the npm check retries for at least 300 seconds in short waits and fails without a final wait", (t) => {
  const { result, attempts, waits, seconds } = installFromNpm(t, 1000);

  assert.notEqual(result.status, 0);
  assert.match(result.stdout, /::error::npm does not install @santi020k\/quality@4\.0\.0 after \d+ attempts\./);
  const total = seconds.reduce((sum, value) => sum + value, 0);
  assert.ok(total >= 300, `The retries wait ${total} seconds`);
  assert.ok(total - seconds.at(-1) < 300, "The retries stop once they wait 300 seconds");
  assert.ok(
    seconds.every((value) => value >= 1 && value <= 2),
    seconds.join(" "),
  );
  assert.deepEqual(seconds.slice(0, 5), [1, 2, 2, 2, 2]);
  // One wait between each two attempts, and none after the last.
  assert.equal(waits.length, attempts - 1);
  assert.deepEqual(
    waits.map(([before]) => before),
    waits.map((_, index) => index + 1),
  );
});

test("the npm check fails at once when npm installs another version", (t) => {
  const { result, attempts, waits } = installFromNpm(t, 1, { printed: "quality 3.9.9" });

  assert.equal(result.status, 1);
  assert.equal(attempts, 1);
  assert.deepEqual(waits, []);
  assert.match(result.stdout, /::error::npm installed @santi020k\/quality@4\.0\.0, but it printed: quality 3\.9\.9/);
});

test("npm is published and installable before the GitHub release, and only one job can publish it", () => {
  assert.deepEqual(needs("npm"), ["prepare", "build", "package-intel"]);
  assert.match(job("npm-test"), /needs: \[prepare, npm\]/);
  assert.deepEqual(needs("npm-publish"), [
    "prepare",
    "validate",
    "prepublish-smoke",
    "npm",
    "npm-test",
    "crates-verify",
  ]);
  assert.match(job("npm-verify"), /needs: \[prepare, npm-publish\]/);
  for (const name of ["npm", "npm-test", "npm-publish", "npm-verify"]) {
    assert.match(job(name), /if: needs\.prepare\.outputs\.release == 'true'/);
  }
  const publisher = job("npm-publish");
  assert.match(publisher, /environment:\n {6}name: npm\n/);
  assert.match(publisher, /permissions:\n {6}contents: read\n {6}id-token: write\n/);
  // The job that can publish to npm runs no package code: no checkout, no scripts, no installed binary.
  assert.doesNotMatch(publisher, /actions\/checkout|npm exec|npx |pnpm |node /);
  for (const command of publisher.match(/npm (?:install|publish) [^\n]*/g) ?? []) {
    assert.match(command, /--ignore-scripts/);
  }
  const jobs = [...workflow.matchAll(/^ {2}([a-z][a-z-]*):\n/gm)].map(([, name]) => name);
  assert.deepEqual(
    jobs.filter((name) => /id-token: write/.test(job(name))),
    ["npm-publish", "crates-publish", "publish"],
  );
});

test("crates.io is published before the GitHub release by a job that runs no package code", () => {
  assert.deepEqual(needs("crates-verify"), ["prepare"]);
  assert.match(job("crates-verify"), /cargo package --locked --package quality\n/);
  assert.deepEqual(needs("crates-publish"), ["prepare", "validate", "prepublish-smoke", "npm-test", "crates-verify"]);
  for (const name of ["crates-verify", "crates-publish"]) {
    assert.match(job(name), /if: needs\.prepare\.outputs\.release == 'true'/);
  }
  const publisher = job("crates-publish");
  assert.match(publisher, /environment:\n {6}name: crates-io\n/);
  assert.match(publisher, /permissions:\n {6}contents: read\n {6}id-token: write\n/);
  assert.match(publisher, /persist-credentials: false/);
  // Building a crate runs its build scripts, so the job with the token only uploads.
  assert.deepEqual(publisher.match(/\bcargo [a-z]+[^\n]*/g), [
    'cargo publish --locked --no-verify --package "$crate" || {',
  ]);
  assert.match(
    runStep("crates-publish", "Find the crates that crates.io does not have"),
    /for crate in quality quality-cli;/,
  );
});

/** Runs the crates.io steps with a fake `curl` and `cargo`; `published` lists what crates.io has. */
function publishToCrates(t, { published = [], status = "", fail = "" } = {}) {
  const f = fixture(t);
  const log = join(f.directory, "cargo.log");
  writeFileSync(log, "");
  writeFileSync(
    join(f.bin, "curl"),
    [
      "#!/bin/sh",
      "for argument; do url=$argument; done",
      // https://crates.io/api/v1/crates/<crate>/<version>
      'crate=$(printf %s "$url" | cut -d / -f 7)',
      'if [ -n "$FAKE_STATUS" ]; then printf %s "$FAKE_STATUS"; exit 0; fi',
      'case " $FAKE_PUBLISHED " in *" $crate "*) printf 200 ;; *) printf 404 ;; esac',
      "",
    ].join("\n"),
    { mode: 0o755 },
  );
  writeFileSync(
    join(f.bin, "cargo"),
    [
      "#!/bin/sh",
      'printf "%s\\n" "$*" >> "$CARGO_LOG"',
      'case "$*" in *"--package $FAKE_FAIL") exit 1 ;; esac',
      "",
    ].join("\n"),
    { mode: 0o755 },
  );
  const environment = {
    VERSION: "4.0.0",
    CARGO_LOG: log,
    FAKE_PUBLISHED: published.join(" "),
    FAKE_STATUS: status,
    FAKE_FAIL: fail,
  };
  const found = f.run("crates-publish", "Find the crates that crates.io does not have", environment);
  const missing = f.outputs().missing ?? "";
  const result =
    found.status === 0 && missing
      ? f.run("crates-publish", "Publish the crates that crates.io does not have", { ...environment, MISSING: missing })
      : undefined;
  const published_ = readFileSync(log, "utf8").split("\n").filter(Boolean);
  return { found, missing, result, published: published_ };
}

test("crates.io gets quality before the quality-cli alias that starts it", (t) => {
  const { found, missing, result, published } = publishToCrates(t);

  assert.equal(found.status, 0, found.stderr + found.stdout);
  assert.equal(missing, "quality quality-cli");
  assert.equal(result.status, 0, result.stderr + result.stdout);
  assert.deepEqual(published, [
    "publish --locked --no-verify --package quality",
    "publish --locked --no-verify --package quality-cli",
  ]);
});

test("a rerun publishes only the crates that crates.io does not have", (t) => {
  const { found, missing, published } = publishToCrates(t, { published: ["quality"] });

  assert.equal(found.status, 0, found.stderr + found.stdout);
  assert.match(found.stdout, /quality 4\.0\.0 is already on crates\.io\./);
  assert.equal(missing, "quality-cli");
  assert.deepEqual(published, ["publish --locked --no-verify --package quality-cli"]);

  const done = publishToCrates(t, { published: ["quality", "quality-cli"] });
  assert.equal(done.found.status, 0);
  assert.equal(done.missing, "");
  assert.deepEqual(done.published, []);
});

test("an unclear crates.io answer or a failed upload stops the release", (t) => {
  const unclear = publishToCrates(t, { status: "503" });
  assert.notEqual(unclear.found.status, 0);
  assert.match(unclear.found.stdout, /::error::Could not check whether crates\.io has quality 4\.0\.0 \(HTTP 503\)\./);

  const { result, published } = publishToCrates(t, { fail: "quality" });
  assert.notEqual(result.status, 0);
  assert.match(result.stdout, /::error::Could not publish quality\./);
  assert.deepEqual(published, ["publish --locked --no-verify --package quality"]);
});

/** The `target` values of a job's build matrix. */
function targets(name) {
  return [...job(name).matchAll(/^ {12}target: (.+)$/gm)].map(([, target]) => target);
}

test("only the Intel Mac archive waits for its cross-compiled binary", () => {
  assert.deepEqual(needs("build-intel"), ["prepare"]);
  assert.deepEqual(needs("build"), ["prepare"]);
  assert.deepEqual(needs("package-intel"), ["prepare", "build-intel"]);
  assert.deepEqual(targets("build"), [
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
  ]);
  assert.deepEqual(targets("package-intel"), ["x86_64-apple-darwin"]);
  assert.doesNotMatch(job("build"), /x86_64-apple-darwin|intel-mac-executable/);

  // The Intel binary is cross-compiled on Apple silicon and smoke-tested on an Intel Mac.
  const compile = job("build-intel");
  assert.match(compile, /runs-on: xcode-27\n/);
  assert.match(compile, /cargo build --locked --release --package quality --target x86_64-apple-darwin\n/);
  assert.match(compile, /CARGO_PROFILE_RELEASE_CODEGEN_UNITS: "16"/);
  assert.match(compile, /name: intel-mac-executable\n +compression-level: 0/);
  assert.ok(job("build").includes("runner.os == 'Windows' && '16' || '1'"));
  const intel = job("package-intel");
  assert.match(intel, /- os: macos-15-intel\n/);
  assert.match(intel, /name: intel-mac-executable\n {10}path: target\/x86_64-apple-darwin\/release\n/);
  assert.doesNotMatch(intel, /rust-toolchain|cargo /);

  // Both jobs check out, package, smoke-test and upload with the same steps, under the same names.
  for (const anchor of ["checkout-release", "package-unix", "upload-release"]) {
    assert.match(job("build"), new RegExp(`^ {6}- &${anchor}\\n`, "m"));
    assert.match(intel, new RegExp(`^ {6}- \\*${anchor}\\n`, "m"));
  }
  const build = job("build");
  assert.match(build, /- &upload-release\n(?: {8}.*\n)*? {10}name: release-\$\{\{ matrix\.target \}\}\n/);
  assert.match(
    build,
    /- &package-unix\n {8}name: Package and smoke-test Unix binary\n {8}if: matrix\.format == 'tar'\n/,
  );
});

test("the binaries build while the repository is validated, and nothing is published before every check passes", () => {
  // Building has no side effects, so it does not wait for validate.
  for (const name of [
    "build-intel",
    "build",
    "package-intel",
    "prepublish-smoke",
    "npm",
    "npm-test",
    "crates-verify",
  ]) {
    assert.ok(!needs(name).includes("validate"), `${name} waits for validate`);
  }
  // npm and crates.io keep every version, so each publisher waits for every check, the other's too.
  // The GitHub release waits for both publishers.
  for (const publisher of ["npm-publish", "crates-publish"]) {
    for (const check of ["validate", "prepublish-smoke", "npm-test", "crates-verify"]) {
      assert.ok(needs(publisher).includes(check), `${publisher} does not wait for ${check}`);
    }
  }
  assert.ok(needs("publish").includes("crates-publish"));
  assert.ok(needs("publish").includes("npm-verify"));
});

test("the Linux native build supplies the locked CLI build required by both publishers", () => {
  const cli = JSON.parse(readFileSync("crates/quality-cli/package.json", "utf8")).scripts.build;
  assert.equal(cli, "cargo build --locked --release --package quality");
  const build = job("build");
  assert.match(build, /- os: ubuntu-22\.04\n {12}target: x86_64-unknown-linux-gnu\n/);
  assert.ok(build.includes(`run: ${cli} --target \${{ matrix.target }}\n`));
  // Both publishers require prepublish-smoke, as checked above.
  assert.ok(needs("prepublish-smoke").includes("build"));
  assert.match(job("prepublish-smoke"), /name: release-x86_64-unknown-linux-gnu\n/);
});

test("only preparation and validation cache dependencies and both remove workspace outputs before saving", () => {
  const cached = ["prepare", "validate"];
  for (const [, name] of workflow.split("\njobs:\n")[1].matchAll(/^ {2}([a-z][a-z-]*):\n/gm)) {
    assert.equal(/actions\/cache|restore-rust-cache|save-rust-cache/.test(job(name)), cached.includes(name), name);
  }
  const prepare = job("prepare");
  for (const part of [
    "github.job",
    "runner.os",
    "runner.arch",
    "steps.toolchain.outputs.cachekey",
    "hashFiles('Cargo.lock')",
  ]) {
    assert.ok(prepare.includes(part), part);
  }
  // Cargo refuses to clean a restored target directory without its own tag.
  for (const dir of ["target", "target/tests"]) {
    assert.ok(prepare.includes(`            ${dir}/CACHEDIR.TAG\n            ${dir}/debug/\n`));
  }
  const key = prepare.match(/^ {10}key: (.+)$/m)?.[1];
  assert.match(key, /^release-v2-/);
  const fallback = prepare.match(/restore-keys: \|\n {12}(.+)\n/)?.[1];
  assert.equal(fallback, key.slice(0, key.lastIndexOf("$")));
  const cleanup = runStep("prepare", "Remove workspace output from the Rust cache");
  assert.match(cleanup, /for dir in target target\/tests/);
  assert.match(cleanup, /cargo clean --locked --target-dir "\$dir" --package quality --package quality-cli/);
  for (const name of cached) {
    const section = job(name);
    const order = ["id: toolchain", "restore-rust-cache", "prune-rust-cache", "save-rust-cache"].map((step) =>
      section.indexOf(step),
    );
    assert.ok(
      order.every((index, position) => index > (order[position - 1] ?? -1)),
      `${name}: ${order}`,
    );
  }
});

test("binary builds check out without history or credentials, and archives upload uncompressed", () => {
  for (const name of ["build-intel", "build"]) {
    const checkout = job(name).match(/uses: actions\/checkout@.*\n(?: {8}.*\n)*/)[0];
    assert.doesNotMatch(checkout, /fetch-depth/, name);
    assert.match(checkout, /persist-credentials: false/, name);
  }
  assert.match(job("package-intel"), /- \*checkout-release\n/);
  // Release validation reads the history, such as for the migration audit and release notes.
  assert.match(job("validate"), /uses: actions\/checkout@.*\n {8}with:\n {10}fetch-depth: 0\n/);
  for (const [name, artifact] of [
    ["build", `release-\${{ matrix.target }}`],
    ["npm", "npm-packages"],
  ]) {
    const upload = job(name)
      .split(`name: ${artifact}\n`)[1]
      .split(/\n {6}- |\n\n/)[0];
    assert.match(upload, /retention-days: 7\n/, name);
    assert.match(upload, /compression-level: 0$/m, name);
  }
});

test("the released binary publishes itself, and only a verified stable release is promoted", () => {
  const publish = job("publish");
  assert.deepEqual(needs("publish"), [
    "prepare",
    "build",
    "package-intel",
    "prepublish-smoke",
    "npm-verify",
    "crates-publish",
  ]);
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
  for (const name of [
    "prepare",
    "validate",
    "build-intel",
    "build",
    "package-intel",
    "prepublish-smoke",
    "npm",
    "npm-test",
    "npm-publish",
    "npm-verify",
    "crates-verify",
    "crates-publish",
    "action-smoke",
  ]) {
    assert.doesNotMatch(job(name), /contents: write/);
  }
});
