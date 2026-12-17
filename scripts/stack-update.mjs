import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

const catalog = "crates/quality-cli/src/stack.json";
const guide = "apps/site/src/content/docs/stack.md";
const constants = new Map([
  ["@santi020k/pawl", "PAWL_VERSION"],
  ["@biomejs/biome", "BIOME_VERSION"],
  ["@santi020k/tilde", "TILDE_VERSION"],
]);
/** Every file that repeats a version from the stack list. Tests compare most of them. */
export const files = [
  catalog,
  guide,
  "crates/quality-cli/src/presets.rs",
  "crates/quality-cli/src/tools.rs",
  "crates/quality-cli/tests/cli/init.rs",
  "crates/quality-cli/tests/cli/presets.rs",
  "crates/quality-cli/tests/cli/stack.rs",
  "apps/site/src/content/docs/adapters.md",
  "package.json",
  "apps/site/package.json",
  "pnpm-workspace.yaml",
];

const literal = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/** Whether `next` is a stable version above `current`. */
export function isNewer(next, current) {
  if (!/^\d+\.\d+\.\d+$/.test(next)) return false;
  const [a, b] = [next, current].map((version) => version.split(".").map(Number));
  const index = a.findIndex((part, position) => part !== b[position]);
  return index !== -1 && a[index] > b[index];
}

/** Replaces `from` with `to` where the text gives it as the version of `name`. */
function replaceVersion(text, name, from, to) {
  const version = `${literal(from)}(?![\\w-]|\\.\\d)`;
  const constant = constants.get(name);
  const updated = text.replace(new RegExp(`(${literal(name)}(?:"\\s*:\\s*"|@| ))${version}`, "g"), `$1${to}`);
  return constant ? updated.replace(new RegExp(`(const ${constant}: &str = ")${version}`), `$1${to}`) : updated;
}

/** Applies one tool's new version to the text of one file. */
export function updateText(path, text, { tool, to, requires = {} }) {
  const from = tool.recommended;
  let updated = text;
  if (path === catalog) {
    updated = updated.replace(
      new RegExp(`("id": "${literal(tool.id)}",(?:(?!"id":)[\\s\\S])*?"recommended": ")${literal(from)}"`),
      `$1${to}"`,
    );
  }
  if (path === guide) {
    updated = updated
      .split("\n")
      .map((line) => {
        if (!line.includes(`| [${tool.name}](`)) return line;
        const cells = line.split("|");
        cells[3] = ` ${to}`.padEnd(cells[3].length);
        return cells.join("|");
      })
      .join("\n");
  }
  for (const name of tool.packages ?? [tool.id]) updated = replaceVersion(updated, name, from, to);
  // pnpm-workspace.yaml also exempts the binary of each platform, like `@santi020k/tilde-darwin-arm64`,
  // from the minimum release age.
  if (path === "pnpm-workspace.yaml") {
    for (const name of tool.packages ?? []) {
      const platform = new RegExp(`(${literal(name)}-[\\w-]+@)${literal(from)}(?![\\w-]|\\.\\d)`, "g");
      updated = updated.replace(platform, `$1${to}`);
    }
  }
  for (const [name, version] of Object.entries(requires)) {
    updated = replaceVersion(updated, name, tool.requires[name], version);
  }
  // Installers and Cargo name the GitHub release, as in `santi020k/tilde/v1.0.0/install.sh`.
  return updated.replace(
    new RegExp(`(${literal(tool.repository)}(?:/| | --tag )v)${literal(from)}(?!\\d|\\.\\d)`, "g"),
    `$1${to}`,
  );
}

async function fetchJson(url) {
  const response = await fetch(url, { signal: AbortSignal.timeout(15_000) });
  if (response.status === 404) return null;
  if (!response.ok) throw new Error(`${url} answered ${response.status}`);
  return response.json();
}

/** The latest published version, from npm or else from GitHub Releases. */
async function latest(tool) {
  const name = tool.packages?.[0];
  const published = name && (await fetchJson(`https://registry.npmjs.org/${name.replaceAll("/", "%2f")}/latest`));
  if (published) {
    const needs = Object.keys(tool.requires ?? {}).map((other) => [other, published.peerDependencies?.[other]]);
    return { to: published.version, requires: Object.fromEntries(needs) };
  }
  const release = await fetchJson(`https://api.github.com/repos/${tool.repository}/releases/latest`);
  if (!release) throw new Error(`${tool.name} has no published release`);
  return { to: release.tag_name.replace(/^v/, ""), requires: {} };
}

async function findUpdates(tools) {
  const found = await Promise.all(tools.map(async (tool) => ({ tool, ...(await latest(tool)) })));
  const updates = found.filter(({ tool, to }) => isNewer(to, tool.recommended));
  for (const { tool, requires } of updates) {
    for (const [name, version] of Object.entries(requires)) {
      if (!/^\d+\.\d+\.\d+$/.test(version ?? "")) {
        throw new Error(`${tool.name} no longer needs one exact ${name} version; update ${catalog} by hand`);
      }
    }
  }
  return updates;
}

async function main() {
  const { values } = parseArgs({ options: { write: { type: "boolean", default: false } } });
  const { tools } = JSON.parse(readFileSync(catalog, "utf8"));
  const updates = await findUpdates(tools.filter((tool) => tool.recommended));
  if (updates.length === 0) {
    console.log("The stack list has the latest release of every tool.");
    return;
  }
  for (const { tool, to } of updates) console.log(`${tool.name} ${tool.recommended} -> ${to}`);
  if (!values.write) {
    console.log("Run `pnpm stack:update` to apply these versions.");
    process.exitCode = 1;
    return;
  }
  for (const path of files) {
    const before = readFileSync(path, "utf8");
    const after = updates.reduce((text, update) => updateText(path, text, update), before);
    if (after !== before) writeFileSync(path, after);
  }
  console.log("Next: read the release notes, then run `pnpm install`, `pnpm lint:fix`, and `pnpm validate`.");
  if (updates.some(({ tool }) => tool.id === "og")) {
    console.log("OG changed: `pnpm --filter @quality/site generate:og` renders the cards again.");
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  main().catch((error) => {
    console.error(`Could not check the stack: ${error.message}`);
    process.exitCode = 2;
  });
}
