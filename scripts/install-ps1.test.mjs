// Runs install.ps1 the way its documentation does, with `irm | iex`, in PowerShell 7 and in Windows
// PowerShell 5.1, against a release served from this machine. It needs Windows, so on other systems
// this file has no tests; the Platform Compatibility workflow runs it on Windows.
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, normalize } from "node:path";
import test from "node:test";
import { promisify } from "node:util";

const execute = promisify(execFile);
const installer = readFileSync(new URL("../install.ps1", import.meta.url));
const asset = "quality-x86_64-pc-windows-msvc.zip";
const binary = "the quality binary for Windows\n";
const shells = ["pwsh", "powershell"];

/** Publishes a release of `repository` at `releasePath` and serves it, with install.ps1, as the site does. */
async function release(t, { repository = "santi020k/quality", releasePath = "releases/download/v0.1.0" } = {}) {
  const directory = mkdtempSync(join(tmpdir(), "quality-install-ps1-"));
  // Windows can keep a program locked for a moment after it ends, so a refused deletion is tried again.
  t.after(() => rm(directory, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }));
  const served = join(directory, "served");
  const published = join(served, repository, releasePath);
  const payload = join(directory, "payload");
  mkdirSync(published, { recursive: true });
  mkdirSync(payload);
  writeFileSync(join(payload, "quality.exe"), binary);
  writeFileSync(join(payload, "LICENSE"), "MIT\n");
  // Compress-Archive writes the ZIP file, as it does in release.yml.
  await execute(
    "powershell",
    [
      "-NoProfile",
      "-NonInteractive",
      "-Command",
      "Compress-Archive -Path quality.exe, LICENSE -DestinationPath $env:ARCHIVE",
    ],
    { cwd: payload, env: { ...process.env, ARCHIVE: join(published, asset) } },
  );
  const digest = createHash("sha256")
    .update(readFileSync(join(published, asset)))
    .digest("hex");
  writeFileSync(join(published, `${asset}.sha256`), `${digest}  ${asset}\n`);

  const server = createServer((request, response) => {
    const path = decodeURIComponent(new URL(request.url ?? "/", "http://127.0.0.1").pathname);
    if (path === "/install.ps1") {
      response.writeHead(200, { "content-type": "text/plain; charset=utf-8" });
      response.end(installer);
      return;
    }
    const file = join(served, normalize(path));
    try {
      if (statSync(file).isFile()) {
        response.writeHead(200);
        response.end(readFileSync(file));
        return;
      }
    } catch {
      // Answered below as missing.
    }
    response.writeHead(404);
    response.end("Not Found");
  });
  await new Promise((resolve) => {
    server.listen(0, "127.0.0.1", resolve);
  });
  t.after(() => server.close());
  const address = server.address();
  const base = `http://127.0.0.1:${typeof address === "object" && address ? address.port : 0}`;
  const target = join(directory, "bin");

  return {
    published,
    installed: () =>
      existsSync(join(target, "quality.exe")) ? readFileSync(join(target, "quality.exe"), "utf8") : null,
    install: (shell, environment = {}) =>
      execute(shell, ["-NoProfile", "-NonInteractive", "-Command", `irm ${base}/install.ps1 | iex`], {
        env: {
          ...process.env,
          QUALITY_VERSION: "",
          QUALITY_RELEASE_BASE_URL: base,
          QUALITY_INSTALL_DIR: target,
          QUALITY_NO_MODIFY_PATH: "1",
          ...environment,
        },
        encoding: "utf8",
      }),
  };
}

if (process.platform === "win32") {
  for (const shell of shells) {
    test(`${shell} installs a version after checking its checksum`, async (t) => {
      const { install, installed } = await release(t);

      const { stdout, stderr } = await install(shell, { QUALITY_VERSION: "v0.1.0" });

      // Write-Host goes to the information stream, which hosts print on stdout or stderr.
      assert.match(
        stdout + stderr,
        new RegExp(`Verified the SHA-256 checksum of ${asset.replaceAll(".", "\\.")}`, "u"),
      );
      assert.equal(installed(), binary);
    });

    test(`${shell} installs the latest release without a version`, async (t) => {
      const { install, installed } = await release(t, { releasePath: "releases/latest/download" });

      await install(shell);

      assert.equal(installed(), binary);
    });

    test(`${shell} refuses an archive that does not match its checksum`, async (t) => {
      const { install, installed, published } = await release(t);
      writeFileSync(join(published, `${asset}.sha256`), `${"0".repeat(64)}  ${asset}\n`);

      await assert.rejects(install(shell, { QUALITY_VERSION: "v0.1.0" }), (error) => {
        assert.match(String(error.stderr) + String(error.stdout), /Checksum mismatch/u);
        return true;
      });
      assert.equal(installed(), null);
    });

    test(`${shell} refuses a version that is not a tag`, async (t) => {
      const { install, installed } = await release(t);

      await assert.rejects(install(shell, { QUALITY_VERSION: "0.1.0" }), (error) => {
        assert.match(String(error.stderr) + String(error.stdout), /QUALITY_VERSION must be 'latest'/u);
        return true;
      });
      assert.equal(installed(), null);
    });
  }
}
