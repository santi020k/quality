import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { copyFileSync, linkSync, mkdirSync, mkdtempSync, symlinkSync, writeFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

const launcher = new URL("../npm/quality.js", import.meta.url);
const windows = process.platform === "win32";

// The same name that npm/quality.js looks for on this machine.
function platformPackage() {
  let libc = "";
  if (process.platform === "linux") libc = process.report.getReport().header.glibcVersionRuntime ? "-gnu" : "-musl";

  return `@santi020k/quality-${process.platform}-${process.arch}${libc}`;
}

/**
 * Installs the launcher in a `node_modules` folder, as npm would. With `binary`, the package for this
 * platform holds Node itself under the name of the quality binary, so a test decides what it does.
 */
function project(t, { binary }) {
  const directory = mkdtempSync(join(tmpdir(), "quality-npm-"));
  // Windows can keep a program locked for a moment after it ends, so a refused deletion is tried again.
  t.after(() => rm(directory, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }));
  const main = join(directory, "node_modules/@santi020k/quality");
  mkdirSync(join(main, "bin"), { recursive: true });
  writeFileSync(join(main, "package.json"), '{"name":"@santi020k/quality","type":"module"}\n');
  copyFileSync(launcher, join(main, "bin/quality.js"));

  if (binary) {
    const name = platformPackage();
    const platform = join(directory, "node_modules", name);
    mkdirSync(platform, { recursive: true });
    writeFileSync(join(platform, "package.json"), `${JSON.stringify({ name, version: "0.0.0" })}\n`);
    const file = join(platform, windows ? "quality.exe" : "quality");
    try {
      if (windows) linkSync(process.execPath, file);
      else symlinkSync(process.execPath, file);
    } catch {
      copyFileSync(process.execPath, file);
    }
  }

  return (...args) => spawnSync(process.execPath, [join(main, "bin/quality.js"), ...args], { encoding: "utf8" });
}

test("the launcher passes the arguments, output, and exit code of the binary through", (t) => {
  const run = project(t, { binary: true });
  const script = "process.stdout.write(JSON.stringify(process.argv.slice(1))); process.exitCode = 7";

  const result = run("-e", script, "check", "two words", "--version");

  assert.equal(result.status, 7, result.stderr);
  assert.deepEqual(JSON.parse(result.stdout), ["check", "two words", "--version"]);
});

test("the launcher ends with success when the binary does", (t) => {
  const run = project(t, { binary: true });

  const result = run("-e", "process.stderr.write('ok')");

  assert.equal(result.status, 0);
  assert.equal(result.stderr, "ok");
});

test("the launcher names the missing package and the other ways to install Quality", (t) => {
  const run = project(t, { binary: false });

  const result = run("--version");

  assert.equal(result.status, 2);
  assert.equal(result.stdout, "");
  assert.match(result.stderr, new RegExp(`^${platformPackage()} is not installed`, "u"));
  assert.match(result.stderr, /https:\/\/quality\.santi020k\.com\/getting-started\//u);
});

if (!windows) {
  test("the launcher ends with the signal that stopped the binary", (t) => {
    const run = project(t, { binary: true });

    const result = run("-e", "process.kill(process.pid, 'SIGTERM')");

    assert.equal(result.status, null);
    assert.equal(result.signal, "SIGTERM");
  });
}
