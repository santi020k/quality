import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { resolve as absolute, join } from "node:path";
import test from "node:test";

const actionPath = "actions/setup-quality/action.yml";
const resolverPath = absolute("actions/quality-version.sh");
// macOS keeps bash 3.2 at /bin/bash; the resolver must behave the same there and on runners.
const shells = [...new Set(["bash", ...(existsSync("/bin/bash") ? ["/bin/bash"] : [])])];

const stepScript = async (path, name) => {
  const action = await readFile(path, "utf8");
  const step = action.split("    - name: ").find((part) => part.startsWith(name));
  const script = step?.split("      run: |\n")[1];
  assert.ok(script, `Missing the ${name} script`);
  return script.replaceAll(/^ {8}/gm, "");
};

const resolveScript = () => stepScript(actionPath, "Resolve the Quality release");

test("setup-quality reads the release from .quality-version or its input", async (t) => {
  const script = await resolveScript();
  const directory = await mkdtemp(join(tmpdir(), "setup-quality-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const output = join(directory, "output");

  const resolve = async (requested, file) => {
    await writeFile(output, "");
    const result = spawnSync("bash", ["--noprofile", "--norc", "-e", "-o", "pipefail", "-c", script], {
      cwd: directory,
      env: {
        ...process.env,
        GITHUB_ACTION_PATH: absolute("actions/setup-quality"),
        GITHUB_OUTPUT: output,
        REQUESTED_VERSION: requested,
        VERSION_FILE: file,
      },
      encoding: "utf8",
    });
    return { status: result.status, stderr: result.stderr, written: await readFile(output, "utf8") };
  };

  const missing = await resolve("", ".quality-version");
  assert.equal(missing.status, 1);
  assert.match(missing.stderr, /::error::\.quality-version does not exist/);

  await writeFile(join(directory, ".quality-version"), "4.2.0\n");
  assert.equal((await resolve("", ".quality-version")).written, "version=4.2.0\n");
  assert.equal((await resolve("v4.1.0", ".quality-version")).written, "version=4.1.0\n");

  await writeFile(join(directory, ".quality-version"), "4.3.0-rc.1\n");
  assert.equal((await resolve("", ".quality-version")).written, "version=4.3.0-rc.1\n");

  const range = await resolve("^4", ".quality-version");
  assert.equal(range.status, 1);
  assert.match(range.stderr, /must name one release/);

  await writeFile(join(directory, ".quality-version"), "\ufeff5.0.0-rc.1+build.01\r\n");
  assert.equal((await resolve("", ".quality-version")).written, "version=5.0.0-rc.1+build.01\n");
});

test("the shared resolver reads .quality-version like the CLI's release parser", async (t) => {
  const directory = await mkdtemp(join(tmpdir(), "quality-version-"));
  t.after(() => rm(directory, { recursive: true, force: true }));

  const max = "18446744073709551615";
  const accepted = [
    ["4.2.0", "4.2.0"],
    ["\ufeff2.0.0\r\n", "2.0.0"],
    ["1.3.0-beta.1+build.4\n", "1.3.0-beta.1+build.4"],
    ["1.0.0-0a", "1.0.0-0a"],
    // Rust's trim removes Unicode whitespace from both ends.
    [" \t\v\f\u0085\u00a05.0.0\u1680\u2000\u200a\u2028\u2029\u202f\u205f\u3000\n", "5.0.0"],
    [`${max}.${max}.${max}`, `${max}.${max}.${max}`],
    // Only the core numbers are 64-bit integers.
    ["5.0.0-rc.99999999999999999999", "5.0.0-rc.99999999999999999999"],
  ];
  const refused = [
    ["v5.0.0", /without a v prefix or leading zeros/u],
    ["V5.0.0", /without a v prefix or leading zeros/u],
    ["04.0.0", /without a v prefix or leading zeros/u],
    ["5.0.0-rc.01", /without a v prefix or leading zeros/u],
    ["../4.0.0", /without a v prefix or leading zeros/u],
    ["5.0", /without a v prefix or leading zeros/u],
    ["5.0.0 5.0.1\n", /without a v prefix or leading zeros/u],
    ["\ufeff\ufeff5.0.0", /without a v prefix or leading zeros/u],
    // Neither is whitespace to Rust.
    ["5.0.0\u200b", /without a v prefix or leading zeros/u],
    ["\u001C5.0.0", /without a v prefix or leading zeros/u],
    ["4.18446744073709551616.0", /no larger than 18446744073709551615/u],
    ["99999999999999999999.0.0", /no larger than 18446744073709551615/u],
    ["5.0.0\0", /must contain only the release/u],
    ["", /is empty/u],
    [" \n", /is empty/u],
  ];

  for (const shell of shells) {
    const run = (requested, pin) => {
      writeFileSync(join(directory, ".quality-version"), pin);
      return spawnSync(shell, ["--noprofile", "--norc", resolverPath, requested, ".quality-version"], {
        cwd: directory,
        env: { PATH: process.env.PATH, LANG: "en_US.UTF-8" },
        encoding: "utf8",
      });
    };

    for (const [pin, version] of accepted) {
      const result = run("", pin);
      assert.equal(result.status, 0, `${shell}: ${JSON.stringify(pin)} ${result.stderr}`);
      assert.equal(result.stdout, `${version}\n`, `${shell}: ${JSON.stringify(pin)}`);
    }
    for (const [pin, reason] of refused) {
      const result = run("", pin);
      assert.equal(result.status, 1, `${shell}: ${JSON.stringify(pin)}`);
      assert.equal(result.stdout, "", `${shell}: ${JSON.stringify(pin)}`);
      assert.match(result.stderr, /^::error::\.quality-version /u, `${shell}: ${JSON.stringify(pin)}`);
      assert.match(result.stderr, reason, `${shell}: ${JSON.stringify(pin)}`);
    }

    // An explicit input keeps one optional v but is otherwise as strict.
    assert.equal(run("v5.0.0", "bad").stdout, "5.0.0\n", shell);
    assert.equal(run("5.0.0-rc.1", "bad").stdout, "5.0.0-rc.1\n", shell);
    for (const input of ["vv5.0.0", " 5.0.0", "^5", "5.0.0\n"]) {
      const result = run(input, "5.0.0");
      assert.equal(result.status, 1, `${shell}: ${JSON.stringify(input)}`);
      assert.match(result.stderr, /^::error::The Quality version must name one release without leading zeros/u);
    }
    const large = run("v18446744073709551616.0.0", "5.0.0");
    assert.equal(large.status, 1, shell);
    assert.match(large.stderr, /no larger than 18446744073709551615/u);

    // File contents cannot start another workflow command.
    const injected = run("", "5.0.0\n::warning::injected 100%\n");
    assert.equal(injected.status, 1, shell);
    assert.equal(injected.stderr.split("\n").filter(Boolean).length, 1, shell);
    assert.match(injected.stderr, /5\.0\.0%0A::warning::injected 100%25/u);

    const missing = spawnSync(shell, ["--noprofile", "--norc", resolverPath, "", "absent"], {
      cwd: directory,
      encoding: "utf8",
    });
    assert.equal(missing.status, 1, shell);
    assert.match(missing.stderr, /^::error::absent does not exist/u);
  }
});

test("check-pr-title refuses the pins that Quality 5 refuses before installing", async (t) => {
  const body = await stepScript("actions/check-pr-title/action.yml", "Validate the title");
  // Stop before installation, so the test only exercises the version checks.
  const script = `${body.split('case "$INSTALLATION"')[0]}printf '%s' "$VERSION"\n`;
  const directory = await mkdtemp(join(tmpdir(), "check-pr-title-"));
  t.after(() => rm(directory, { recursive: true, force: true }));

  const run = (requested, pin, versionFile = "") => {
    writeFileSync(join(directory, ".quality-version"), pin);
    return spawnSync("bash", ["--noprofile", "--norc", "-c", script], {
      cwd: directory,
      env: {
        ...process.env,
        GITHUB_ACTION_PATH: absolute("actions/check-pr-title"),
        GITHUB_EVENT_NAME: "pull_request",
        PR_TITLE: "fix: title",
        VERSION: requested,
        VERSION_FILE: versionFile,
      },
      encoding: "utf8",
    });
  };

  // version-file names another pin; the action adds it to the base revision's sparse checkout.
  writeFileSync(join(directory, "quality-pin"), "5.0.2\n");
  assert.equal(run("", "bad", "quality-pin").stdout, "5.0.2");
  const absent = run("", "5.0.0\n", "absent-pin");
  assert.equal(absent.status, 1);
  assert.match(absent.stderr, /::error::absent-pin does not exist/u);
  const action = await readFile("actions/check-pr-title/action.yml", "utf8");
  assert.match(
    action,
    /sparse-checkout: \|\n {10}\$\{\{ inputs\.rules \}\}\n {10}\/\$\{\{ inputs\.version-file \}\}\n/u,
  );
  assert.doesNotMatch(action, /quality-version:/u);

  assert.equal(run("", "\ufeff5.0.0-rc.1\r\n").stdout, "5.0.0-rc.1");
  assert.equal(run("", "\u00a05.0.0\u3000\n").stdout, "5.0.0");
  assert.equal(run("v5.0.0", "v5.0.0\n").stdout, "5.0.0");
  for (const pin of ["v5.0.0", "05.0.0", "5.0.0-rc.01", "5.0. 0", "4.18446744073709551616.0", "5.0.0\0"]) {
    const refused = run("", `${pin}\n`);
    assert.equal(refused.status, 1, pin);
    assert.equal(refused.stdout, "", pin);
    assert.match(refused.stderr, /::error::\.quality-version /u, pin);
  }
});

test("setup-quality verifies the installed version on every runner", async () => {
  const action = await readFile(actionPath, "utf8");
  assert.match(action, /if: runner\.os != 'Windows'/);
  assert.match(action, /if: runner\.os == 'Windows'/);
  assert.match(action, /Get-FileHash -LiteralPath \$archive -Algorithm SHA256/);
  assert.match(action, /"quality \$\{QUALITY_VERSION\}"/);
  assert.doesNotMatch(action, /uses: /);
});

const workflowStep = async (path, name) => {
  const workflow = await readFile(path, "utf8");
  const step = workflow.split(`      - name: ${name}\n`)[1]?.split("      - name:")[0];
  const script = step?.split("        run: |\n")[1];
  assert.ok(script, `Missing the ${name} step in ${path}`);
  return { workflow, step, script: script.replaceAll(/^ {10}/gm, "") };
};

// Pins as bytes, so invisible characters stay reviewable in this file.
const pinCases = [
  "5.0.0\n",
  `${String.fromCodePoint(0xfeff)}5.0.0-rc.1+build.01\r\n`,
  `${String.fromCodePoint(0x85, 0xa0)}5.0.0${String.fromCodePoint(0x2028, 0x3000)}\n`,
  `${String.fromCodePoint(0xfeff, 0xfeff)}5.0.0`,
  `5.0.0${String.fromCodePoint(0x200b)}`,
  `5.0.0${String.fromCodePoint(0xfeff)}`,
  "18446744073709551615.0.0",
  "4.18446744073709551616.0",
  "v5.0.0",
  "05.0.0",
  "5.0.0-rc.01",
  "5.0.0\0",
  "5.0.0\n::warning::injected\n",
  " \n",
  "",
];
const versionCases = [
  "v4.3.0-rc.1",
  "5.0.0+build.01",
  "v18446744073709551615.0.0",
  "4.3",
  "latest",
  "^5",
  "vv5.0.0",
  "v05.0.0",
  "v5.0.0-rc.01",
  "v5.0.18446744073709551616",
];

for (const path of [".github/workflows/reusable-pnpm-ci.yml", ".github/workflows/reusable-pr-title.yml"]) {
  test(`${path} resolves the releases that the shared resolver resolves`, async (t) => {
    const { workflow, step, script } = await workflowStep(path, "Resolve the Quality release");
    assert.match(step, /QUALITY_VERSION: \$\{\{ inputs\.version \}\}\n/u);
    assert.match(step, /QUALITY_VERSION_FILE: \$\{\{ inputs\.version-file \}\}\n/u);
    const consumer = path.includes("pnpm") ? "- name: Install quality" : "- name: Validate";
    assert.ok(workflow.indexOf(step) < workflow.indexOf(consumer));
    const directory = await mkdtemp(join(tmpdir(), "quality-release-"));
    t.after(() => rm(directory, { recursive: true, force: true }));
    const output = join(directory, "output");

    const resolve = (requested, pin) => {
      writeFileSync(join(directory, ".quality-version"), pin);
      writeFileSync(output, "");
      const result = spawnSync("bash", ["--noprofile", "--norc", "-ec", script], {
        cwd: directory,
        env: {
          PATH: process.env.PATH,
          GITHUB_OUTPUT: output,
          QUALITY_VERSION: requested,
          QUALITY_VERSION_FILE: ".quality-version",
        },
        encoding: "utf8",
      });
      const version = readFileSync(output, "utf8").match(/^version=(.*)$/mu)?.[1];
      return { status: result.status, stdout: result.stdout, version };
    };
    const shared = (requested, pin) => {
      writeFileSync(join(directory, ".quality-version"), pin);
      return spawnSync("bash", ["--noprofile", "--norc", resolverPath, requested, ".quality-version"], {
        cwd: directory,
        encoding: "utf8",
      });
    };

    for (const [requested, pin] of [
      ...pinCases.map((value) => ["", value]),
      ...versionCases.map((version) => [version, "5.0.0\n"]),
    ]) {
      const label = JSON.stringify([requested, pin]);
      const expected = shared(requested, pin);
      const actual = resolve(requested, pin);
      assert.equal(actual.status, expected.status, label);
      if (expected.status === 0) {
        assert.equal(`${actual.version}\n`, expected.stdout, label);
      } else {
        // One escaped annotation, so file contents cannot start another workflow command.
        assert.equal(actual.stdout.split("\n").filter(Boolean).length, 1, label);
        assert.match(actual.stdout, /^::error::/u, label);
      }
    }
    const injected = resolve("", "5.0.0\n::warning::injected 100%\n").stdout;
    assert.equal(injected.split("\n").filter(Boolean).length, 1);
    assert.match(injected, /::warning::injected 100%25/u);

    // A named file must exist.
    rmSync(join(directory, ".quality-version"));
    writeFileSync(output, "");
    const missing = spawnSync("bash", ["--noprofile", "--norc", "-ec", script], {
      cwd: directory,
      env: { PATH: process.env.PATH, GITHUB_OUTPUT: output, QUALITY_VERSION: "", QUALITY_VERSION_FILE: "config/pin" },
      encoding: "utf8",
    });
    assert.equal(missing.status, 1);
    assert.match(missing.stdout, /::error::config\/pin does not exist/u);
  });
}

test("the reusable PR title workflow uses its own release only when the default pin is absent", async (t) => {
  const { version: released } = JSON.parse(await readFile("crates/quality-cli/package.json", "utf8"));
  // `quality release` keeps the fallback at the release that publishes this workflow.
  const config = await readFile("quality.yml", "utf8");
  assert.match(
    config,
    /- \{ pattern: 'const released = "\{version\}";', file: \.github\/workflows\/reusable-pr-title\.yml \}\n/u,
  );
  const { script } = await workflowStep(".github/workflows/reusable-pr-title.yml", "Resolve the Quality release");
  const directory = await mkdtemp(join(tmpdir(), "quality-title-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const output = join(directory, "output");
  const run = (requested) => {
    writeFileSync(output, "");
    const result = spawnSync("bash", ["--noprofile", "--norc", "-ec", script], {
      cwd: directory,
      env: { PATH: process.env.PATH, GITHUB_OUTPUT: output, QUALITY_VERSION: requested, QUALITY_VERSION_FILE: "" },
      encoding: "utf8",
    });
    return { status: result.status, written: readFileSync(output, "utf8") };
  };
  assert.deepEqual(run(""), { status: 0, written: `package=@santi020k/quality@${released}\nversion=${released}\n` });
  // A pin keeps priority over the fallback, whichever major either names.
  for (const pin of ["4.7.0", "5.0.1", "6.0.0-rc.1"]) {
    assert.deepEqual(run(`v${pin}`), { status: 0, written: `package=@santi020k/quality@${pin}\nversion=${pin}\n` });
  }
  writeFileSync(join(directory, ".quality-version"), "5.0.2\n");
  assert.deepEqual(run(""), { status: 0, written: "package=@santi020k/quality@5.0.2\nversion=5.0.2\n" });
  const workflow = await readFile(".github/workflows/reusable-pr-title.yml", "utf8");
  assert.equal(workflow.match(/const released = "([^"]+)";/gu)?.length, 1);
  assert.ok(workflow.includes(`const released = "${released}";`));
  assert.doesNotMatch(workflow, /version \?\? "5"/u);
  assert.match(workflow, /if \[\[ "\$installed" != "quality \$QUALITY_VERSION" \]\]; then/u);
});
