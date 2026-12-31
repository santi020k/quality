#!/usr/bin/env node
// Prepublication metadata parity. Runs the inspector that the live `inspect` job of deploy-site.yml
// runs, @santi020k/og's public `inspectSite`, against the built site before it is published. Every
// request the inspector makes is answered from the build directory the way Cloudflare Workers static
// assets would serve it, so the check reads no network, no Git state and no secrets.
import { readdir, readFile, stat } from "node:fs/promises";
import { createRequire } from "node:module";
import { dirname, extname, join, relative, resolve, sep } from "node:path";
import { pathToFileURL } from "node:url";

export const DEFAULTS = Object.freeze({
  dist: "apps/site/.astro-dist",
  limit: 500,
  ogVersion: "2.0.1",
  origin: "https://quality.santi020k.com",
  site: "apps/site",
});

const USAGE = `Usage: inspect-built-metadata.mjs [options]

Inspects the built site's metadata offline with the pinned @santi020k/og inspector, as the live
inspection would after publication. Errors and warnings both fail.

Options:
  --dist <dir>          Built site to inspect (default: ${DEFAULTS.dist})
  --site <dir>          Package that pins @santi020k/og (default: ${DEFAULTS.site})
  --origin <url>        Production origin the pages must use (default: ${DEFAULTS.origin})
  --og-version <ver>    Exact @santi020k/og version required (default: ${DEFAULTS.ogVersion})
  --limit <n>           Most pages to inspect; more sitemap routes fail the check (default: ${DEFAULTS.limit})
  --json                Print the report as JSON
  --help                Show this help
`;

const HTML = "text/html; charset=utf-8";
const CONTENT_TYPES = {
  ".avif": "image/avif",
  ".css": "text/css; charset=utf-8",
  ".gif": "image/gif",
  ".html": HTML,
  ".ico": "image/x-icon",
  ".jpeg": "image/jpeg",
  ".jpg": "image/jpeg",
  ".js": "text/javascript; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".md": "text/markdown; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".png": "image/png",
  ".svg": "image/svg+xml",
  ".txt": "text/plain; charset=utf-8",
  ".webmanifest": "application/manifest+json",
  ".webp": "image/webp",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
  ".xml": "application/xml; charset=utf-8",
};

/** Metadata URLs that a published page must point at the production origin. */
const ORIGIN_BOUND_METADATA = [
  ["canonical", (metadata) => metadata.canonical],
  ["og:url", (metadata) => metadata.openGraph["og:url"]],
  ["og:image", (metadata) => metadata.openGraph["og:image"]],
  ["og:image:secure_url", (metadata) => metadata.openGraph["og:image:secure_url"]],
  ["twitter:url", (metadata) => metadata.twitter["twitter:url"]],
  ["twitter:image", (metadata) => metadata.twitter["twitter:image"]],
];

/** The same robots test the inspector applies before it compares pages. */
const blocksIndexing = (robots = "") =>
  robots
    .toLowerCase()
    .replaceAll(/:\s+/g, ":")
    .split(/[,\s]+/)
    .some((token) => token === "noindex" || token === "none");

const escapeRegExp = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/** Matches a Cloudflare `_headers` path rule. `*` is a splat and `:name` one path segment. */
function pathMatcher(pattern) {
  if (!pattern.startsWith("/")) return null;
  const names = new Set();
  let source = "";
  for (const part of pattern.split(/(\*|:[A-Za-z]\w*)/)) {
    if (part === "*") {
      source += names.has("splat") ? ".*" : "(?<splat>.*)";
      names.add("splat");
    } else if (/^:[A-Za-z]\w*$/.test(part) && !names.has(part.slice(1))) {
      names.add(part.slice(1));
      source += `(?<${part.slice(1)}>[^/]+)`;
    } else {
      source += escapeRegExp(part);
    }
  }
  return new RegExp(`^${source}$`);
}

/** Parses the rules of a Cloudflare static assets `_headers` file. */
export function parseHeadersFile(text) {
  const rules = [];
  let current = null;
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith("#")) continue;
    if (!/^\s/.test(raw)) {
      current = { matcher: pathMatcher(line), pattern: line, remove: [], set: [] };
      rules.push(current);
    } else if (current && line.startsWith("!")) {
      current.remove.push(line.slice(1).trim().toLowerCase());
    } else if (current && line.indexOf(":") > 0) {
      const colon = line.indexOf(":");
      current.set.push([line.slice(0, colon).trim(), line.slice(colon + 1).trim()]);
    }
  }
  return rules;
}

/** Applies every matching rule. A rule replaces a default header, and later rules add to it. */
export function applyHeaderRules(rules, pathname, headers) {
  const assigned = new Set();
  for (const rule of rules) {
    const match = rule.matcher?.exec(pathname);
    if (!match) continue;
    for (const name of rule.remove) headers.delete(name);
    for (const [name, template] of rule.set) {
      const value = template.replaceAll(/:([A-Za-z]\w*)/g, (text, placeholder) => match.groups?.[placeholder] ?? text);
      const header = name.toLowerCase();
      if (assigned.has(header)) headers.append(name, value);
      else headers.set(name, value);
      assigned.add(header);
    }
  }
  return headers;
}

const contentType = (file) => CONTENT_TYPES[extname(file).toLowerCase()] ?? "application/octet-stream";

async function isFile(path) {
  try {
    return (await stat(path)).isFile();
  } catch {
    return false;
  }
}

async function readOptional(path) {
  try {
    return await readFile(path, "utf8");
  } catch {
    return null;
  }
}

/**
 * Answers inspector requests from the build directory, like Cloudflare static assets with
 * `html_handling: "auto-trailing-slash"` and `not_found_handling: "404-page"` in wrangler.jsonc.
 * A request for another origin throws, so nothing leaves the machine.
 */
export function createBuildFetcher({ directory, origin, headerRules = [] }) {
  const root = resolve(directory);
  const fileFor = (pathname) => {
    const full = join(root, ...pathname.split("/"));
    return full === root || full.startsWith(`${root}${sep}`) ? full : undefined;
  };
  const exists = async (pathname) => {
    const full = fileFor(pathname);
    return full !== undefined && (await isFile(full));
  };
  const resolveAsset = async (path) => {
    const html = path.endsWith(".html");
    if (!path.endsWith("/") && !html && (await exists(path))) return { file: path };
    if (html && (await exists(path))) {
      const index = path.endsWith("/index.html");
      return { redirect: path.slice(0, index ? -"index.html".length : -".html".length) };
    }
    if (path.endsWith("/")) {
      if (await exists(`${path}index.html`)) return { file: `${path}index.html` };
      if (path !== "/" && (await exists(`${path.slice(0, -1)}.html`))) return { redirect: path.slice(0, -1) };
      return;
    }
    if (await exists(`${path}.html`)) return { file: `${path}.html` };
    if (await exists(`${path}/index.html`)) return { redirect: `${path}/` };
  };

  return async (input) => {
    const url = new URL(input instanceof URL ? input.href : String(input));
    if (url.origin !== origin) {
      throw new Error(`${url.href} is outside ${origin}. The offline check reads only the build.`);
    }
    let pathname;
    try {
      pathname = decodeURIComponent(url.pathname);
    } catch {
      return new Response("Bad request", { status: 400 });
    }
    if (pathname.includes("\0") || fileFor(pathname) === undefined) return new Response("Bad request", { status: 400 });

    const asset = await resolveAsset(pathname);
    if (asset?.redirect) {
      return new Response(null, { headers: { location: `${encodeURI(asset.redirect)}${url.search}` }, status: 307 });
    }
    if (!asset) {
      const page = await readOptional(join(root, "404.html"));
      return new Response(page ?? "Not found", {
        headers: { "content-type": page === undefined ? "text/plain; charset=utf-8" : HTML },
        status: 404,
      });
    }
    const body = await readFile(fileFor(asset.file));
    const headers = new Headers({ "content-length": String(body.byteLength), "content-type": contentType(asset.file) });
    applyHeaderRules(headerRules, pathname, headers);
    return new Response(body, { headers, status: 200 });
  };
}

const NAMED_ENTITIES = { amp: "&", apos: "'", gt: ">", lt: "<", quot: '"' };

function decodeEntity(entity, name) {
  if (!name.startsWith("#")) return NAMED_ENTITIES[name] ?? entity;
  const hex = name.startsWith("#x") || name.startsWith("#X");
  const codePoint = hex ? Number.parseInt(name.slice(2), 16) : Number(name.slice(1));
  return Number.isInteger(codePoint) && codePoint > 0 && codePoint <= 0x10ffff
    ? String.fromCodePoint(codePoint)
    : entity;
}

/** One element's text: CDATA stays as written, and each entity is decoded once. */
const xmlText = (value) =>
  value
    .split(/(<!\[CDATA\[[\s\S]*?\]\]>)/)
    .map((part) =>
      part.startsWith("<![CDATA[")
        ? part.slice("<![CDATA[".length, -"]]>".length)
        : part.replaceAll(/&(#\d+|#x[\da-f]+|[a-z]+);/gi, decodeEntity),
    )
    .join("")
    .trim();

/**
 * Reads the `<loc>` values of a sitemap or sitemap index the way @santi020k/og 2.0.1 does, so this
 * check and the inspector list the same routes. Comments may hold retired routes and are skipped.
 */
export function sitemapLocations(xml) {
  const contents = xml.replaceAll(/<!--[\s\S]*?-->/g, "");
  return {
    index: /<sitemapindex[\s>]/i.test(contents),
    locations: [...contents.matchAll(/<loc\b[^>]*>([\s\S]*?)<\/loc>/gi)].map(([, value = ""]) => xmlText(value)),
  };
}

/** Maps a built HTML file to the URL path that serves it. */
function routeFor(file) {
  const path = `/${file.split(sep).join("/")}`;
  if (path.endsWith("/index.html")) return path.slice(0, -"index.html".length);
  return path.slice(0, -".html".length);
}

async function builtPages(directory) {
  const root = resolve(directory);
  const entries = await readdir(root, { recursive: true, withFileTypes: true });
  return entries
    .filter((entry) => entry.isFile() && entry.name.endsWith(".html"))
    .map((entry) => relative(root, join(entry.parentPath, entry.name)))
    .sort();
}

/**
 * Inspects a built site offline. Returns every problem: inspector errors and warnings, plus the
 * parity checks that a live inspection cannot report, such as routes missing from the sitemap.
 */
export async function inspectBuild({ directory, origin, inspector, limit = DEFAULTS.limit }) {
  const problems = [];
  const add = (severity, code, url, message) => problems.push({ code, message, severity, url });
  const home = `${origin}/`;

  const headersFile = await readOptional(join(directory, "_headers"));
  const fetcher = createBuildFetcher({
    directory,
    headerRules: headersFile ? parseHeadersFile(headersFile) : [],
    origin,
  });
  const authorizeUrl = (url) => {
    if (url.origin !== origin)
      throw new Error(`${url.href} is outside ${origin}. The offline check reads only the build.`);
  };
  const site = await inspector.inspectSite(home, { authorizeUrl, fetcher, limit, sitemap: true });

  // Every route that the sitemaps list, read the same way the inspector found them.
  const listed = new Set();
  if (site.sitemaps.length === 0) {
    add(
      "error",
      "sitemap-missing",
      home,
      "No sitemap was found through robots.txt, /sitemap-index.xml or /sitemap.xml.",
    );
  }
  const sitemaps = await Promise.all(
    site.sitemaps.map(async (sitemap) => {
      const response = await fetcher(new URL(sitemap));
      return { sitemap, ...sitemapLocations(await response.text()) };
    }),
  );
  for (const { index, locations, sitemap } of sitemaps) {
    for (const location of locations) {
      const url = URL.parse(location);
      if (url?.origin !== origin) {
        add("error", "sitemap-off-origin", sitemap, `${location} is not on the production origin ${origin}.`);
      } else if (!index) {
        listed.add(url.href);
      }
    }
  }
  const robots = (await readOptional(join(directory, "robots.txt"))) ?? "";
  for (const [, value] of robots.matchAll(/^\s*sitemap\s*:\s*(\S+)/gim)) {
    if (URL.parse(value, home)?.origin !== origin) {
      add("error", "robots-sitemap-off-origin", `${origin}/robots.txt`, `Sitemap ${value} is not on ${origin}.`);
    }
  }
  if (listed.size > limit) {
    add("error", "sitemap-truncated", home, `The sitemaps list ${listed.size} pages, more than the limit of ${limit}.`);
  }

  // The inspector's own findings. Warnings fail, as with --fail-on-warnings in the live job.
  for (const failure of site.failures) {
    const code = listed.has(failure.url) ? "missing-sitemap-route" : "page-unavailable";
    add("error", code, failure.url, failure.error);
  }
  for (const check of site.checks) {
    if (check.status !== "pass") add(check.status, check.code, home, check.message);
  }
  for (const page of site.pages) {
    for (const check of page.checks) {
      if (check.status !== "pass") add(check.status, check.code, page.finalUrl, check.message);
    }
  }

  const inspected = new Set([...site.pages.map((page) => page.requestedUrl), ...site.failures.map(({ url }) => url)]);
  for (const url of listed) {
    if (!inspected.has(url))
      add("error", "sitemap-route-not-inspected", url, "The inspector did not reach this route.");
  }

  const images = new Map();
  for (const page of site.pages) {
    if (listed.has(page.requestedUrl) && page.redirects.length > 0) {
      add("error", "sitemap-route-redirects", page.requestedUrl, `The sitemap route redirects to ${page.finalUrl}.`);
    }
    for (const [name, read] of ORIGIN_BOUND_METADATA) {
      const value = read(page.metadata);
      if (value && URL.parse(value, page.finalUrl)?.origin !== origin) {
        add(
          "error",
          "off-origin-metadata",
          page.finalUrl,
          `${name} ${value} is not on the production origin ${origin}.`,
        );
      }
    }
    // The inspector compares full image URLs, so a changed ?v= hash would hide one shared file.
    const declared = page.metadata.openGraph["og:image"];
    const image = declared ? URL.parse(declared, page.finalUrl) : null;
    if (image && !blocksIndexing(page.metadata.robots)) {
      const file = `${image.origin}${image.pathname}`;
      images.set(file, [...(images.get(file) ?? []), page.finalUrl]);
    }
  }
  for (const [file, pages] of images) {
    if (pages.length > 1) {
      add(
        "error",
        "duplicate-og-image-file",
        file,
        `${pages.length} pages share this social image: ${pages.join(", ")}`,
      );
    }
  }

  // Indexable pages that the build contains but no sitemap lists stay out of the live inspection.
  const unlisted = (await builtPages(directory))
    .map((file) => ({ file, url: new URL(routeFor(file), home).href }))
    .filter(({ file, url }) => file !== "404.html" && !listed.has(url));
  const contents = await Promise.all(unlisted.map(({ file }) => readFile(join(directory, file), "utf8")));
  for (const [position, { file, url }] of unlisted.entries()) {
    if (!blocksIndexing(inspector.inspectHtml(contents[position], url).metadata.robots)) {
      add("error", "page-missing-from-sitemap", url, `${file} is indexable but no sitemap lists it.`);
    }
  }

  problems.sort(
    (left, right) =>
      left.url.localeCompare(right.url) ||
      left.code.localeCompare(right.code) ||
      left.message.localeCompare(right.message),
  );
  return {
    pages: site.pages.length,
    problems,
    score: site.score,
    sitemaps: site.sitemaps,
    summary: {
      errors: problems.filter(({ severity }) => severity === "error").length,
      warnings: problems.filter(({ severity }) => severity === "warning").length,
    },
  };
}

async function readJson(path) {
  try {
    const value = JSON.parse(await readFile(path, "utf8"));
    if (!value || typeof value !== "object" || Array.isArray(value)) return null;
    return {
      name: value.name,
      version: value.version,
      dependencies: value.dependencies,
      devDependencies: value.devDependencies,
    };
  } catch {
    return null;
  }
}

/** Loads the inspector that the site package pins, and refuses any other version. */
export async function loadInspector({ siteDirectory = DEFAULTS.site, expectedVersion = DEFAULTS.ogVersion } = {}) {
  const manifestPath = join(resolve(siteDirectory), "package.json");
  const manifest = await readJson(manifestPath);
  if (!manifest) throw new Error(`Cannot read ${manifestPath}.`);
  const declared = manifest.dependencies?.["@santi020k/og"] ?? manifest.devDependencies?.["@santi020k/og"];
  if (declared !== expectedVersion) {
    throw new Error(
      `${manifestPath} must pin @santi020k/og to exactly ${expectedVersion}, not ${declared ?? "nothing"}.`,
    );
  }

  let entry;
  try {
    entry = createRequire(manifestPath).resolve("@santi020k/og/inspect");
  } catch (error) {
    throw new Error(`@santi020k/og is not installed for ${siteDirectory}. Install the workspace first.`, {
      cause: error,
    });
  }
  // The nearest package.json named @santi020k/og above the entry point describes the installed copy.
  const ancestors = [dirname(entry)];
  while (dirname(ancestors.at(-1)) !== ancestors.at(-1)) ancestors.push(dirname(ancestors.at(-1)));
  const manifests = await Promise.all(ancestors.map((directory) => readJson(join(directory, "package.json"))));
  const installed = manifests.find((candidate) => candidate?.name === "@santi020k/og");
  if (installed?.version !== expectedVersion) {
    throw new Error(`The installed @santi020k/og is ${installed?.version ?? "unknown"}, not ${expectedVersion}.`);
  }

  const inspector = await import(pathToFileURL(entry).href);
  if (typeof inspector.inspectSite !== "function" || typeof inspector.inspectHtml !== "function") {
    throw new Error(`@santi020k/og ${expectedVersion} does not export inspectSite and inspectHtml from ./inspect.`);
  }
  return { inspector, version: installed.version };
}

const annotation = (text) => text.replaceAll("%", "%25").replaceAll("\r", "%0D").replaceAll("\n", "%0A");

export function formatText(report, { github = false } = {}) {
  const lines = report.problems.map(({ code, message, severity, url }) =>
    github
      ? `::${severity} title=${annotation(code)}::${annotation(`${url}: ${message}`)}`
      : `${severity} ${code} ${url}: ${message}`,
  );
  const { errors, warnings } = report.summary;
  lines.push(
    `Inspected ${report.pages} page(s) from ${report.sitemaps.length} sitemap(s) of ${report.origin} offline with @santi020k/og ${report.ogVersion}: ${errors} error(s), ${warnings} warning(s).`,
  );
  return `${lines.join("\n")}\n`;
}

export function parseArguments(argv) {
  const options = { ...DEFAULTS, json: false };
  const keys = {
    "--dist": "dist",
    "--limit": "limit",
    "--og-version": "ogVersion",
    "--origin": "origin",
    "--site": "site",
  };
  for (let index = 0; index < argv.length; index += 1) {
    const argument = argv[index];
    if (argument === "--help") return { help: true };
    if (argument === "--json") {
      options.json = true;
      continue;
    }
    const [flag, inline] = argument.split(/=(.*)/s);
    const key = keys[flag];
    const value = inline ?? argv[index + 1];
    if (!key || value === undefined || value === "") return { error: `Unknown or incomplete argument: ${argument}` };
    if (inline === undefined) index += 1;
    options[key] = value;
  }
  const limit = Number(options.limit);
  if (!Number.isSafeInteger(limit) || limit < 1)
    return { error: `--limit must be a positive integer, not ${options.limit}.` };
  const origin = URL.parse(options.origin);
  if (origin?.protocol !== "https:" || origin.origin !== options.origin.replace(/\/$/, "")) {
    return { error: `--origin must be an HTTPS origin without a path, such as ${DEFAULTS.origin}.` };
  }
  return { options: { ...options, limit, origin: origin.origin } };
}

/** Runs the CLI. Returns the exit code and output instead of writing, so tests can call it directly. */
export async function main(argv, { cwd = process.cwd(), env = process.env } = {}) {
  const parsed = parseArguments(argv);
  if (parsed.help) return { code: 0, stderr: "", stdout: USAGE };
  if (parsed.error) return { code: 2, stderr: `${parsed.error}\n\n${USAGE}`, stdout: "" };
  const { options } = parsed;
  const directory = resolve(cwd, options.dist);
  if (!(await isFile(join(directory, "index.html")))) {
    return { code: 2, stderr: `${directory} has no index.html. Build the site first.\n`, stdout: "" };
  }
  let loaded;
  try {
    loaded = await loadInspector({ expectedVersion: options.ogVersion, siteDirectory: resolve(cwd, options.site) });
  } catch (error) {
    return { code: 2, stderr: `${error instanceof Error ? error.message : String(error)}\n`, stdout: "" };
  }
  const result = await inspectBuild({
    directory,
    inspector: loaded.inspector,
    limit: options.limit,
    origin: options.origin,
  });
  const report = { schemaVersion: 1, ...result, ogVersion: loaded.version, origin: options.origin };
  return {
    code: report.problems.length > 0 ? 1 : 0,
    stderr: "",
    stdout: options.json
      ? `${JSON.stringify(report, null, 2)}\n`
      : formatText(report, { github: env.GITHUB_ACTIONS === "true" }),
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const result = await main(process.argv.slice(2));
  process.stdout.write(result.stdout);
  process.stderr.write(result.stderr);
  process.exitCode = result.code;
}
