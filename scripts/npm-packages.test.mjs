import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

import { archiveName, packageName, platforms, writePackages } from "./npm-packages.mjs";

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
const { version } = JSON.parse(read("crates/quality-cli/package.json"));
const binaryName = ({ os }) => (os === "win32" ? "quality.exe" : "quality");
const binaryText = ({ target }) => `the quality binary for ${target}\n`;

/** Writes a release archive and its checksum for every platform, as release.yml does. */
function release(t) {
  const directory = mkdtempSync(join(tmpdir(), "quality-npm-packages-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const archives = join(directory, "release");
  mkdirSync(archives);
  for (const platform of platforms) {
    const payload = join(directory, "payload", platform.target);
    mkdirSync(payload, { recursive: true });
    writeFileSync(join(payload, binaryName(platform)), binaryText(platform));
    writeFileSync(join(payload, "LICENSE"), "MIT\n");
    writeFileSync(join(payload, "README.md"), "# Quality\n");
    const asset = archiveName(platform);
    const files = [binaryName(platform), "LICENSE", "README.md"];
    if (platform.os === "win32") execFileSync("zip", ["-q", join(archives, asset), ...files], { cwd: payload });
    else execFileSync("tar", ["-czf", join(archives, asset), ...files], { cwd: payload });
    writeChecksum(archives, asset);
  }

  return { archives, output: join(directory, "packages") };
}

function writeChecksum(archives, asset, line) {
  const digest = createHash("sha256")
    .update(readFileSync(join(archives, asset)))
    .digest("hex");
  writeFileSync(join(archives, `${asset}.sha256`), line ?? `${digest}  ${asset}\n`);

  return digest;
}

const manifest = (output, directory) => join(output, directory, "package.json");

// The files that `npm pack` would put in a package.
function packed(directory) {
  const [report] = JSON.parse(
    execFileSync("npm", ["pack", "--dry-run", "--json", "--ignore-scripts"], { cwd: directory, encoding: "utf8" }),
  );

  return report.files.map((file) => file.path).sort();
}

test("every binary gets a package that only its platform installs", async (t) => {
  const { archives, output } = release(t);

  const { names } = await writePackages(archives, output);

  assert.deepEqual(names, [
    "@santi020k/quality",
    "@santi020k/quality-darwin-arm64",
    "@santi020k/quality-darwin-x64",
    "@santi020k/quality-linux-arm64-gnu",
    "@santi020k/quality-linux-x64-gnu",
    "@santi020k/quality-win32-x64",
  ]);
  for (const platform of platforms) {
    const directory = packageName(platform).slice("@santi020k/".length);
    const binary = join(output, directory, binaryName(platform));
    const pkg = JSON.parse(readFileSync(manifest(output, directory), "utf8"));

    assert.equal(pkg.name, packageName(platform));
    assert.equal(pkg.version, version);
    assert.deepEqual(pkg.os, [platform.os]);
    assert.deepEqual(pkg.cpu, [platform.cpu]);
    assert.deepEqual(pkg.libc, platform.libc ? [platform.libc] : undefined);
    assert.equal(pkg.repository.url, "git+https://github.com/santi020k/quality.git");
    assert.equal(readFileSync(binary, "utf8"), binaryText(platform));
    if (process.platform !== "win32") assert.equal(statSync(binary).mode & 0o111, 0o111);
    assert.match(readFileSync(join(output, directory, "README.md"), "utf8"), /Install \[`@santi020k\/quality`\]/u);
    assert.deepEqual(
      packed(join(output, directory)),
      [binaryName(platform), "LICENSE", "README.md", "package.json"].sort(),
    );
  }
});

test("@santi020k/quality runs the launcher and depends on every binary package at its own version", async (t) => {
  const { archives, output } = release(t);

  await writePackages(archives, output);

  const pkg = JSON.parse(readFileSync(manifest(output, "quality"), "utf8"));
  assert.equal(pkg.name, "@santi020k/quality");
  assert.equal(pkg.version, version);
  assert.equal(pkg.type, "module");
  assert.deepEqual(pkg.bin, { quality: "bin/quality.js" });
  assert.deepEqual(
    pkg.optionalDependencies,
    Object.fromEntries(platforms.map((platform) => [packageName(platform), version])),
  );
  assert.equal(pkg.dependencies, undefined);
  assert.equal(pkg.scripts, undefined, "The package must not run install scripts.");
  assert.equal(readFileSync(join(output, "quality/bin/quality.js"), "utf8"), read("npm/quality.js"));
  assert.equal(readFileSync(join(output, "quality/README.md"), "utf8"), read("npm/README.md"));
  assert.deepEqual(packed(join(output, "quality")), ["LICENSE", "README.md", "bin/quality.js", "package.json"]);
});

test("an archive that does not match its checksum is refused", async (t) => {
  const { archives, output } = release(t);
  const asset = archiveName(platforms[3]);
  writeChecksum(archives, asset, `${"0".repeat(64)}  ${asset}\n`);

  await assert.rejects(
    writePackages(archives, output),
    new RegExp(`^Error: ${asset} does not match its checksum`, "u"),
  );
});

for (const [name, entries] of [
  ["no entry", (digest, asset) => `${digest}  other-${asset}\n`],
  ["an entry for /dev/null", () => "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  /dev/null\n"],
  ["two entries", (digest, asset) => `${digest}  ${asset}\n${digest}  ${asset}\n`],
]) {
  test(`a checksum file with ${name} for the archive is refused`, async (t) => {
    const { archives, output } = release(t);
    const asset = archiveName(platforms[4]);
    const digest = writeChecksum(archives, asset);
    writeChecksum(archives, asset, entries(digest, asset));

    await assert.rejects(writePackages(archives, output), {
      message: `The checksum file must contain exactly one SHA-256 entry for ${asset}.`,
    });
  });
}

test("the standard checksum entries are accepted", async (t) => {
  const { archives, output } = release(t);
  for (const platform of platforms) {
    const asset = archiveName(platform);
    const digest = writeChecksum(archives, asset);
    writeChecksum(archives, asset, `# Release checksums\r\n${digest.toUpperCase()} *${asset}\r\n`);
  }

  await writePackages(archives, output);

  assert.equal(JSON.parse(readFileSync(manifest(output, "quality"), "utf8")).version, version);
});
