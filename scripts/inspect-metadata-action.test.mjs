import assert from "node:assert/strict";
import { execFile, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { chmod, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import test from "node:test";
import { promisify } from "node:util";

const execute = promisify(execFile);
const actionPath = "actions/inspect-metadata/action.yml";

const inspectScript = async () => {
  const action = await readFile(actionPath, "utf8");
  const step = action.split(/(?=^ {4}- name: )/m).find((part) => part.startsWith("    - name: Inspect metadata\n"));
  assert.ok(step, "Missing Inspect metadata step");
  const script = step.split("      run: |\n")[1];
  assert.ok(script, "Missing shell script");
  return script;
};

const bash = ["--noprofile", "--norc", "-e", "-o", "pipefail", "-c"];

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
    const result = spawnSync("bash", [...bash, script], {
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
    // The prefix is a new temporary folder for each run.
    const list = recorded.trimEnd().replace(/^--prefix=.+$/m, "--prefix=<folder>");
    return { ...result, arguments: list === "" ? [] : list.split("\n") };
  };

  const strict = await run("strict", {
    INSPECT_URLS: "  https://example.com/\n\thttps://example.com/docs/?a=1&b=*  \n",
  });
  assert.equal(strict.status, 0, strict.stderr);
  assert.deepEqual(strict.arguments, [
    "--yes",
    "--prefix=<folder>",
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
    "--prefix=<folder>",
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

/** Serves the test's OG package the way the npm registry does, so npx can install it without a network. */
const serveRegistry = async (t, directory, manifest) => {
  await execute("npm", ["pack"], { cwd: directory });
  const tarball = await readFile(join(directory, "santi020k-og-2.0.1.tgz"));
  const server = createServer((request, response) => {
    if (request.url.endsWith(".tgz")) return response.end(tarball);
    const dist = {
      integrity: `sha512-${createHash("sha512").update(tarball).digest("base64")}`,
      tarball: `http://${request.headers.host}/package.tgz`,
    };
    const { name, version } = manifest;
    response.setHeader("content-type", "application/json");
    response.end(
      JSON.stringify({ name, "dist-tags": { latest: version }, versions: { [version]: { ...manifest, dist } } }),
    );
  });
  t.after(() => server.close());
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return `http://127.0.0.1:${server.address().port}/`;
};

test("the metadata action runs the inspector when the job installed OG only as a nested dependency", async (t) => {
  const directory = await realpath(await mkdtemp(join(tmpdir(), "inspect-metadata-nested-")));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const manifest = { name: "@santi020k/og", version: "2.0.1", bin: { "santi-og": "cli.js" } };
  const published = join(directory, "published");
  await mkdir(published);
  await writeFile(join(published, "package.json"), JSON.stringify(manifest));
  await writeFile(
    join(published, "cli.js"),
    "#!/usr/bin/env node\nconsole.log(JSON.stringify([process.cwd(), ...process.argv.slice(2)]));\nprocess.exit(3);\n",
  );
  const registry = await serveRegistry(t, published, manifest);

  // A package manager links commands only for direct dependencies, so santi-og is not in node_modules/.bin.
  const project = join(directory, "project");
  const nested = join(project, "node_modules/wrapper/node_modules/@santi020k/og");
  await mkdir(nested, { recursive: true });
  await writeFile(join(project, "package.json"), JSON.stringify({ private: true, dependencies: { wrapper: "1.0.0" } }));
  await writeFile(
    join(project, "node_modules/wrapper/package.json"),
    JSON.stringify({ name: "wrapper", version: "1.0.0", dependencies: { "@santi020k/og": "2.0.1" } }),
  );
  await writeFile(join(nested, "package.json"), JSON.stringify(manifest));

  const inspection = execute("bash", [...bash, await inspectScript()], {
    cwd: project,
    env: {
      ...process.env,
      INSPECT_FAIL_ON_WARNINGS: "true",
      INSPECT_LIMIT: "",
      INSPECT_SITEMAP: "false",
      INSPECT_URLS: "https://example.com/",
      OG_VERSION: "2",
      npm_config_audit: "false",
      npm_config_cache: join(directory, "cache"),
      npm_config_registry: registry,
      npm_config_update_notifier: "false",
    },
  });

  // The inspector's own exit code reaches the job, and it runs where the job runs.
  await assert.rejects(inspection, (error) => {
    assert.equal(error.code, 3, error.stderr);
    assert.deepEqual(JSON.parse(error.stdout), [project, "inspect", "--fail-on-warnings", "https://example.com/"]);
    return true;
  });
});
