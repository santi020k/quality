// Writes the npm packages of Quality from the release archives that release.yml builds:
//   node scripts/npm-packages.mjs <archives directory> <output directory>
// Each binary gets a package that only its platform installs, like `@santi020k/quality-darwin-arm64`,
// and `@santi020k/quality` lists them as optional dependencies and runs the right one with npm/quality.js.
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { chmod, copyFile, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));

// npm/quality.js finds a binary by the same name: `@santi020k/quality-${process.platform}-${process.arch}`,
// with `-gnu` on Linux with glibc.
export const platforms = [
  { target: "aarch64-apple-darwin", os: "darwin", cpu: "arm64", label: "macOS on arm64" },
  { target: "x86_64-apple-darwin", os: "darwin", cpu: "x64", label: "macOS on x64" },
  { target: "aarch64-unknown-linux-gnu", os: "linux", cpu: "arm64", libc: "glibc", label: "Linux on arm64" },
  { target: "x86_64-unknown-linux-gnu", os: "linux", cpu: "x64", libc: "glibc", label: "Linux on x64" },
  { target: "x86_64-pc-windows-msvc", os: "win32", cpu: "x64", label: "Windows on x64" },
];

const shared = {
  homepage: "https://quality.santi020k.com",
  bugs: "https://github.com/santi020k/quality/issues",
  repository: { type: "git", url: "git+https://github.com/santi020k/quality.git" },
  license: "MIT",
  author: { name: "Santiago Molina", url: "https://santi020k.com" },
  publishConfig: { access: "public" },
};

export const packageName = ({ os, cpu, libc }) => `@santi020k/quality-${os}-${cpu}${libc === "glibc" ? "-gnu" : ""}`;

// The release archive of a target, as release.yml names it: a ZIP file for Windows, and a gzipped
// tarball for everything else.
export const archiveName = ({ os, target }) => `quality-${target}.${os === "win32" ? "zip" : "tar.gz"}`;

async function writeJson(file, value) {
  await writeFile(file, `${JSON.stringify(value, null, 2)}\n`);
}

// Reads the digest of `asset` from the checksum file published beside it. Like install.sh, it uses
// only the entry that names this archive, and needs exactly one.
function listedDigest(checksums, asset) {
  const entries = checksums
    .split(/\r?\n/u)
    .map((line) => /^([0-9A-Fa-f]{64})(?: {2}| \*| )(.+)$/u.exec(line))
    .filter((match) => match?.[2] === asset);

  if (entries.length !== 1) throw new Error(`The checksum file must contain exactly one SHA-256 entry for ${asset}.`);

  return entries[0][1].toLowerCase();
}

// Unpacks a release archive after checking it against the SHA-256 checksum published beside it.
async function unpack(archives, asset, directory) {
  const archive = await readFile(join(archives, asset));
  const listed = listedDigest(await readFile(join(archives, `${asset}.sha256`), "utf8"), asset);
  const digest = createHash("sha256").update(archive).digest("hex");

  if (digest !== listed) throw new Error(`${asset} does not match its checksum: expected ${listed}, got ${digest}.`);

  // GNU tar reads `C:` in an archive path as a host name, so a tarball goes in on stdin.
  const result = asset.endsWith(".zip")
    ? spawnSync("unzip", ["-q", "-o", join(archives, asset), "-d", directory], { encoding: "utf8" })
    : spawnSync("tar", ["-xzf", "-", "-C", directory], { input: archive, encoding: "utf8" });

  if (result.error) throw new Error(`Could not unpack ${asset}: ${result.error.message}`);

  if (result.status !== 0) throw new Error(`Could not unpack ${asset}: ${result.stderr}`);
}

async function platformPackage(archives, output, version, platform) {
  const name = packageName(platform);
  const directory = join(output, name.slice("@santi020k/".length));
  const binary = platform.os === "win32" ? "quality.exe" : "quality";

  await mkdir(directory, { recursive: true });
  await unpack(archives, archiveName(platform), directory);
  await chmod(join(directory, binary), 0o755);
  // The archive's README describes the whole project; this package gets one of its own.
  await rm(join(directory, "README.md"), { force: true });
  await writeJson(join(directory, "package.json"), {
    name,
    version,
    description: `The quality binary for ${platform.label}. Install @santi020k/quality, which runs it.`,
    ...shared,
    os: [platform.os],
    cpu: [platform.cpu],
    ...(platform.libc ? { libc: [platform.libc] } : {}),
    files: [binary, "LICENSE"],
    preferUnplugged: true,
  });
  await writeFile(
    join(directory, "README.md"),
    `# ${name}\n\nThe binary of [Quality](https://quality.santi020k.com), one deterministic code-quality ` +
      `workflow for multi-platform repositories, for ${platform.label}. Install ` +
      "[`@santi020k/quality`](https://www.npmjs.com/package/@santi020k/quality) instead: it installs this " +
      "package on this platform and runs it.\n",
  );

  return name;
}

/** Writes `@santi020k/quality` and a package for each binary below `output`, and returns their names. */
export async function writePackages(archives, output) {
  const { version } = JSON.parse(await readFile(join(root, "crates/quality-cli/package.json"), "utf8"));

  await rm(output, { recursive: true, force: true });

  const names = await Promise.all(platforms.map((platform) => platformPackage(archives, output, version, platform)));
  const main = join(output, "quality");

  await mkdir(join(main, "bin"), { recursive: true });
  await copyFile(join(root, "npm/quality.js"), join(main, "bin", "quality.js"));
  await chmod(join(main, "bin", "quality.js"), 0o755);
  await copyFile(join(root, "npm/README.md"), join(main, "README.md"));
  await copyFile(join(root, "LICENSE"), join(main, "LICENSE"));
  await writeJson(join(main, "package.json"), {
    name: "@santi020k/quality",
    version,
    description: "One deterministic code-quality workflow for multi-platform repositories",
    keywords: ["quality", "lint", "linter", "code-quality", "ci", "git-hooks", "monorepo", "cli"],
    ...shared,
    type: "module",
    bin: { quality: "bin/quality.js" },
    files: ["bin"],
    engines: { node: ">=18" },
    optionalDependencies: Object.fromEntries(names.map((name) => [name, version])),
  });

  return { version, names: ["@santi020k/quality", ...names] };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const [archives, output] = process.argv.slice(2);

  if (!archives || !output) {
    console.error("Usage: node scripts/npm-packages.mjs <archives directory> <output directory>");
    process.exit(2);
  }

  const { version, names } = await writePackages(archives, output);

  console.log(`Wrote ${names.length} packages of Quality ${version} to ${output}.`);
}
