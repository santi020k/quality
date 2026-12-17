import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import test from "node:test";

const actionPath = "actions/inspect-metadata/action.yml";

const inspectScript = async () => {
  const action = await readFile(actionPath, "utf8");
  const step = action.split(/(?=^ {4}- name: )/m).find((part) => part.startsWith("    - name: Inspect metadata\n"));
  assert.ok(step, "Missing Inspect metadata step");
  const script = step.split("      run: |\n")[1];
  assert.ok(script, "Missing shell script");
  return script;
};

test("the metadata action sets up a pinned Node.js only when asked and keeps inputs out of the script", async () => {
  const action = await readFile(actionPath, "utf8");
  const script = await inspectScript();

  assert.match(action, /^ {2}urls:\n {4}description: .+\n {4}required: true$/m);
  assert.match(
    action,
    /if: inputs\.node-version != ''\n {6}uses: actions\/setup-node@8fccf151e3ba8038c300f83b40c8fd1e94f9c5ce # v7\.2\.0\n/,
  );
  // Inputs reach the shell through env, so a URL cannot inject commands.
  assert.doesNotMatch(script, /\$\{\{/);
});

test("the metadata action runs the inspector with the selected options", async (t) => {
  const script = await inspectScript();
  const directory = await mkdtemp(join(tmpdir(), "inspect-metadata-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const bin = join(directory, "bin");
  await mkdir(bin);
  await writeFile(join(bin, "npx"), '#!/bin/sh\nprintf \'%s\\n\' "$@" > "$ARGUMENTS_FILE"\nexit "$NPX_STATUS"\n');
  await chmod(join(bin, "npx"), 0o755);

  // Each run records its arguments in its own file, so runs can share the fake npx.
  const run = async (name, inputs, npxStatus = "0") => {
    const argumentsFile = join(directory, `${name}.arguments`);
    await writeFile(argumentsFile, "");
    const result = spawnSync("bash", ["--noprofile", "--norc", "-e", "-o", "pipefail", "-c", script], {
      cwd: directory,
      env: {
        ...process.env,
        ARGUMENTS_FILE: argumentsFile,
        INSPECT_FAIL_ON_WARNINGS: "true",
        INSPECT_LIMIT: "",
        INSPECT_SITEMAP: "false",
        NPX_STATUS: npxStatus,
        OG_VERSION: "2",
        PATH: `${bin}${delimiter}${process.env.PATH}`,
        ...inputs,
      },
      encoding: "utf8",
    });
    const recorded = await readFile(argumentsFile, "utf8");
    return { ...result, arguments: recorded === "" ? [] : recorded.trimEnd().split("\n") };
  };

  const strict = await run("strict", {
    INSPECT_URLS: "  https://example.com/\n\thttps://example.com/docs/?a=1&b=*  \n",
  });
  assert.equal(strict.status, 0, strict.stderr);
  assert.deepEqual(strict.arguments, [
    "--yes",
    "--package=@santi020k/og@2",
    "--",
    "santi-og",
    "inspect",
    "--fail-on-warnings",
    "https://example.com/",
    "https://example.com/docs/?a=1&b=*",
  ]);

  const sitemap = await run("sitemap", {
    INSPECT_FAIL_ON_WARNINGS: "false",
    INSPECT_LIMIT: "25",
    INSPECT_SITEMAP: "true",
    INSPECT_URLS: "https://example.com/",
    OG_VERSION: "2.1.0",
  });
  assert.equal(sitemap.status, 0, sitemap.stderr);
  assert.deepEqual(sitemap.arguments, [
    "--yes",
    "--package=@santi020k/og@2.1.0",
    "--",
    "santi-og",
    "inspect",
    "--sitemap",
    "--limit",
    "25",
    "https://example.com/",
  ]);

  const failing = await run("failing", { INSPECT_URLS: "https://example.com/" }, "1");
  assert.equal(failing.status, 1);

  const invalidInputs = [
    [{ INSPECT_URLS: " \n " }, "::error::Set urls to at least one page to inspect."],
    [{ INSPECT_SITEMAP: "yes", INSPECT_URLS: "https://example.com/" }, "::error::sitemap must be true or false"],
    [
      { INSPECT_FAIL_ON_WARNINGS: "1", INSPECT_URLS: "https://example.com/" },
      "::error::fail-on-warnings must be true or false",
    ],
  ];
  const rejections = await Promise.all(invalidInputs.map(([inputs], index) => run(`invalid-${index}`, inputs)));

  for (const [index, rejected] of rejections.entries()) {
    assert.equal(rejected.status, 1);
    assert.ok(rejected.stdout.includes(invalidInputs[index][1]), rejected.stdout);
    assert.deepEqual(rejected.arguments, [], "The inspector must not run with invalid inputs");
  }
});
