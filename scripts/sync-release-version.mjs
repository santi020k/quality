import { readFile, writeFile } from "node:fs/promises";

import {
  ensureReleaseHeading,
  mergeReleaseNotes,
  releaseNotesForVersion,
  replaceReleaseVersionReferences,
} from "./release-version-reference.mjs";

const checkOnly = process.argv.includes("--check");
const actionPackage = JSON.parse(await readFile("packages/action/package.json", "utf8"));
const cliPackage = JSON.parse(await readFile("crates/quality-cli/package.json", "utf8"));
const cargoPath = "crates/quality-cli/Cargo.toml";
const cargoManifest = await readFile(cargoPath, "utf8");
const cargoVersion = cargoManifest.match(/^version = "([^"]+)"$/m)?.[1];
const targetVersion = cliPackage.version;
const majorVersion = targetVersion.split(".")[0];
const changedFiles = new Set();

if (!cargoVersion) throw new Error("Could not read the quality-cli Cargo version");
if (actionPackage.version !== cliPackage.version) {
  throw new Error(`Release package versions differ: action=${actionPackage.version}, cli=${cliPackage.version}`);
}

if (!/^[1-9]\d*\.\d+\.\d+([+-].+)?$/.test(targetVersion)) {
  throw new Error(`Invalid release version: ${targetVersion}`);
}

async function synchronize(path, transform) {
  const current = await readFile(path, "utf8");
  const expected = transform(current);

  if (current === expected) return;
  changedFiles.add(path);
  if (!checkOnly) await writeFile(path, expected);
}

await synchronize(cargoPath, (contents) => contents.replace(/^version = "[^"]+"$/m, `version = "${targetVersion}"`));

const releaseReferenceFiles = [
  "README.md",
  "install.sh",
  "apps/site/src/content/docs/commands.md",
  "apps/site/src/content/docs/getting-started.md",
  "apps/site/src/content/docs/github-actions.md",
  "apps/site/src/content/docs/migrating-to-faster-gates.md",
  "apps/site/src/content/docs/upgrading-to-quality-3.md",
];

for (const path of releaseReferenceFiles) {
  await synchronize(path, (contents) => replaceReleaseVersionReferences(contents, targetVersion));
}

await synchronize("README.md", (contents) => {
  const status = `> Status: \`${majorVersion}.x\` stable. Public CLI, configuration, report, and Action contracts follow the\n> documented compatibility policy for this major release.`;
  return contents.replace(/^> Status:.*\n> .*release\.$/m, status);
});

// Keep generated Markdown blank lines free of indentation from renderer output.
for (const path of ["packages/action/CHANGELOG.md", "crates/quality-cli/CHANGELOG.md", "CHANGELOG.md"]) {
  await synchronize(path, (contents) => contents.replace(/^[ \t]+$/gm, ""));
}

const changelogs = await Promise.all([
  readFile("packages/action/CHANGELOG.md", "utf8"),
  readFile("crates/quality-cli/CHANGELOG.md", "utf8"),
]);
const releaseNotes = mergeReleaseNotes(changelogs.map((changelog) => releaseNotesForVersion(changelog, targetVersion)));
if (!releaseNotes) {
  throw new Error(`Could not read release notes for ${targetVersion}`);
}
await synchronize("CHANGELOG.md", (contents) => ensureReleaseHeading(contents, targetVersion, releaseNotes));

if (checkOnly) {
  if (changedFiles.size > 0) {
    throw new Error(`Release metadata does not match ${targetVersion}: ${[...changedFiles].join(", ")}`);
  }
  process.stdout.write(`Release metadata agrees at ${targetVersion}.\n`);
} else if (changedFiles.size > 0) {
  process.stdout.write(`Synchronized ${targetVersion}: ${[...changedFiles].join(", ")}\n`);
} else {
  process.stdout.write(`Release metadata already agrees at ${targetVersion}.\n`);
}
