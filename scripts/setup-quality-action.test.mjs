import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

const actionPath = "actions/setup-quality/action.yml";

const resolveScript = async () => {
  const action = await readFile(actionPath, "utf8");
  const step = action.split("    - name: ").find((part) => part.startsWith("Resolve the Quality release"));
  const script = step?.split("      run: |\n")[1];
  assert.ok(script, "Missing the resolve script");
  return script.replaceAll(/^ {8}/gm, "");
};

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
        GITHUB_OUTPUT: output,
        REQUESTED_VERSION: requested,
        VERSION_FILE: file,
      },
      encoding: "utf8",
    });
    return { status: result.status, stdout: result.stdout, written: await readFile(output, "utf8") };
  };

  const missing = await resolve("", ".quality-version");
  assert.equal(missing.status, 1);
  assert.match(missing.stdout, /\.quality-version does not exist/);

  await writeFile(join(directory, ".quality-version"), "4.2.0\n");
  assert.equal((await resolve("", ".quality-version")).written, "version=4.2.0\n");
  assert.equal((await resolve("v4.1.0", ".quality-version")).written, "version=4.1.0\n");

  await writeFile(join(directory, ".quality-version"), "4.3.0-rc.1\n");
  assert.equal((await resolve("", ".quality-version")).written, "version=4.3.0-rc.1\n");

  const range = await resolve("^4", ".quality-version");
  assert.equal(range.status, 1);
  assert.match(range.stdout, /must name one release/);
});

test("setup-quality verifies the installed version on every runner", async () => {
  const action = await readFile(actionPath, "utf8");
  assert.match(action, /if: runner\.os != 'Windows'/);
  assert.match(action, /if: runner\.os == 'Windows'/);
  assert.match(action, /Get-FileHash -LiteralPath \$archive -Algorithm SHA256/);
  assert.match(action, /"quality \$\{QUALITY_VERSION\}"/);
  assert.doesNotMatch(action, /uses: /);
});

test("the reusable pnpm workflow accepts the releases that setup-quality accepts", async () => {
  const action = await readFile(actionPath, "utf8");
  const workflow = await readFile(".github/workflows/reusable-pnpm-ci.yml", "utf8");
  const pattern = action.match(/=~ \^(\S+) \]\]/)?.[1];
  assert.ok(pattern, "Missing the setup-quality version pattern");
  assert.ok(workflow.includes(`=~ ^v${pattern} ]]`), "The Linux and macOS install must accept the same releases");
  assert.ok(workflow.includes(`'^v${pattern}'`), "The Windows install must accept the same releases");
  const release = new RegExp(`^${pattern}`, "u");
  assert.match("4.3.0-rc.1", release);
  assert.doesNotMatch("4.3", release);
});
