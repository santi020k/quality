import assert from "node:assert/strict";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import test from "node:test";

import {
  applyHeaderRules,
  createBuildFetcher,
  inspectBuild,
  loadInspector,
  main,
  parseArguments,
  parseHeadersFile,
  sitemapLocations,
} from "./inspect-built-metadata.mjs";

const ORIGIN = "https://quality.santi020k.com";

/** The pinned inspector that the site package installs. Every inspection below runs it offline. */
const { inspector } = await loadInspector({ expectedVersion: "2.0.1", siteDirectory: "apps/site" });

/** A PNG header: the inspector reads only the signature and the IHDR size. */
function png(width, height) {
  const bytes = Buffer.alloc(33);
  Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]).copy(bytes, 0);
  bytes.writeUInt32BE(13, 8);
  bytes.write("IHDR", 12, "ascii");
  bytes.writeUInt32BE(width, 16);
  bytes.writeUInt32BE(height, 20);
  return bytes;
}

const imageFor = (path) => `/og/${path === "/" ? "home" : path.replaceAll("/", "")}.png?v=1`;

function page({
  path,
  title,
  description,
  canonical = `${ORIGIN}${path}`,
  image = imageFor(path),
  type = "website",
  robots = "index, follow",
  head = "",
}) {
  const imageUrl = new URL(image, ORIGIN).href;
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width">
<title>${title}</title>
<meta name="description" content="${description}">
<meta name="robots" content="${robots}">
<link rel="canonical" href="${canonical}">
<link rel="icon" type="image/svg+xml" href="/favicon.svg">
<link rel="apple-touch-icon" href="/apple-touch-icon.png">
<meta name="theme-color" content="#faf9fc">
<meta property="og:type" content="${type}">
<meta property="og:site_name" content="Quality fixture">
<meta property="og:locale" content="en_US">
<meta property="og:title" content="${title}">
<meta property="og:description" content="${description}">
<meta property="og:url" content="${canonical}">
<meta property="og:image" content="${imageUrl}">
<meta property="og:image:type" content="image/png">
<meta property="og:image:width" content="1200">
<meta property="og:image:height" content="630">
<meta property="og:image:alt" content="${title} social card">
<meta name="twitter:card" content="summary_large_image">
<meta name="twitter:url" content="${canonical}">
<meta name="twitter:title" content="${title}">
<meta name="twitter:description" content="${description}">
<meta name="twitter:image" content="${imageUrl}">
<meta name="twitter:image:alt" content="${title} social card">
${head}
<script type="application/ld+json">{"@context":"https://schema.org","@type":"WebPage","name":"${title}"}</script>
</head>
<body><h1>${title}</h1></body>
</html>
`;
}

const sitemap = (paths) =>
  `<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
${paths.map((path) => `  <url><loc>${path.startsWith("http") ? path : `${ORIGIN}${path}`}</loc></url>`).join("\n")}
</urlset>
`;

const PAGES = {
  "/": {
    description: "Run trusted code-quality tools through one deterministic workflow.",
    title: "Quality fixture home",
  },
  "/guide/": {
    description: "Learn how the fixture guide explains every step of the workflow.",
    title: "Quality fixture guide",
  },
};

/** Writes a build that passes every check, then applies the test's changes. */
async function fixture(t, change = {}) {
  const directory = await mkdtemp(join(tmpdir(), "inspect-built-metadata-"));
  t.after(() => rm(directory, { force: true, recursive: true }));
  const files = {
    "404.html": page({ ...PAGES["/"], path: "/404", robots: "noindex, follow", title: "Page not found" }),
    "apple-touch-icon.png": png(180, 180),
    "favicon.svg": '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"></svg>',
    "guide/index.html": page({ ...PAGES["/guide/"], path: "/guide/" }),
    "index.html": page({ ...PAGES["/"], path: "/" }),
    "og/guide.png": png(1200, 630),
    "og/home.png": png(1200, 630),
    "robots.txt": `User-agent: *\nAllow: /\n\nSitemap: ${ORIGIN}/sitemap.xml\n`,
    "sitemap.xml": sitemap(Object.keys(PAGES)),
    _headers: "/*\n  X-Content-Type-Options: nosniff\n\n/release.json\n  X-Robots-Tag: noindex\n",
    ...change,
  };
  await Promise.all(
    Object.entries(files)
      .filter(([, contents]) => contents !== null)
      .map(async ([name, contents]) => {
        await mkdir(dirname(join(directory, name)), { recursive: true });
        await writeFile(join(directory, name), contents);
      }),
  );
  return directory;
}

const inspect = (directory, options = {}) => inspectBuild({ directory, inspector, origin: ORIGIN, ...options });
const codes = (report) => [...new Set(report.problems.map(({ code }) => code))].sort();

test("a build whose pages would pass the live inspection passes offline", async (t) => {
  const report = await inspect(await fixture(t));
  assert.deepEqual(report.problems, []);
  assert.equal(report.pages, 2);
  assert.deepEqual(report.sitemaps, [`${ORIGIN}/sitemap.xml`]);
  assert.equal(report.score, 100);
});

test("sitemap routes must exist, stay on the production origin and not redirect", async (t) => {
  const missing = await inspect(await fixture(t, { "sitemap.xml": sitemap(["/", "/guide/", "/gone/"]) }));
  assert.ok(codes(missing).includes("missing-sitemap-route"), JSON.stringify(missing.problems));
  assert.match(missing.problems.find(({ code }) => code === "missing-sitemap-route").message, /HTTP 404/);

  const redirected = await inspect(await fixture(t, { "sitemap.xml": sitemap(["/", "/guide"]) }));
  assert.ok(codes(redirected).includes("sitemap-route-redirects"), JSON.stringify(redirected.problems));

  const foreign = await inspect(
    await fixture(t, { "sitemap.xml": sitemap(["/", "/guide/", "https://preview.example.com/guide/"]) }),
  );
  assert.ok(codes(foreign).includes("sitemap-off-origin"), JSON.stringify(foreign.problems));

  const none = await inspect(await fixture(t, { "robots.txt": "User-agent: *\nAllow: /\n", "sitemap.xml": null }));
  assert.ok(codes(none).includes("sitemap-missing"), JSON.stringify(none.problems));

  const robots = await inspect(
    await fixture(t, { "robots.txt": "User-agent: *\nAllow: /\nSitemap: https://preview.example.com/sitemap.xml\n" }),
  );
  assert.ok(codes(robots).includes("robots-sitemap-off-origin"), JSON.stringify(robots.problems));

  const truncated = await inspect(await fixture(t), { limit: 1 });
  assert.ok(codes(truncated).includes("sitemap-truncated"), JSON.stringify(truncated.problems));
});

test("an indexable built page that no sitemap lists fails, while noindex pages may stay out", async (t) => {
  const report = await inspect(await fixture(t, { "sitemap.xml": sitemap(["/"]) }));
  assert.deepEqual(
    report.problems.filter(({ code }) => code === "page-missing-from-sitemap").map(({ url }) => url),
    [`${ORIGIN}/guide/`],
  );

  const hidden = page({ ...PAGES["/guide/"], path: "/guide/", robots: "noindex, follow" });
  const allowed = await inspect(await fixture(t, { "guide/index.html": hidden, "sitemap.xml": sitemap(["/"]) }));
  assert.deepEqual(allowed.problems, []);
});

test("metadata must point at the canonical production origin", async (t) => {
  const local = page({ ...PAGES["/guide/"], canonical: "http://localhost:4321/guide/", path: "/guide/" });
  const report = await inspect(await fixture(t, { "guide/index.html": local }));
  const offOrigin = report.problems.filter(({ code }) => code === "off-origin-metadata").map(({ message }) => message);
  assert.ok(
    offOrigin.some((message) => message.startsWith("canonical http://localhost:4321/guide/")),
    offOrigin.join("\n"),
  );
  assert.ok(
    offOrigin.some((message) => message.startsWith("og:url ")),
    offOrigin.join("\n"),
  );
  assert.ok(codes(report).includes("canonical-match"), JSON.stringify(report.problems));

  const image = page({ ...PAGES["/guide/"], image: "https://cdn.example.com/guide.png", path: "/guide/" });
  const foreignImage = await inspect(await fixture(t, { "guide/index.html": image }));
  assert.ok(codes(foreignImage).includes("off-origin-metadata"), JSON.stringify(foreignImage.problems));
  // The image is never fetched: the inspector reports the refused request as an error.
  assert.ok(codes(foreignImage).includes("image-fetch"), JSON.stringify(foreignImage.problems));
});

test("inspector warnings fail, including duplicate images and article dates", async (t) => {
  const shared = page({ ...PAGES["/guide/"], image: "/og/home.png?v=1", path: "/guide/" });
  const duplicate = await inspect(await fixture(t, { "guide/index.html": shared }));
  assert.ok(codes(duplicate).includes("duplicate-og-image"), JSON.stringify(duplicate.problems));
  assert.equal(duplicate.problems.find(({ code }) => code === "duplicate-og-image").severity, "warning");

  // A new ?v= hash on one shared file hides it from the inspector's comparison, but not from this check.
  const rehashed = page({ ...PAGES["/guide/"], image: "/og/home.png?v=2", path: "/guide/" });
  const sameFile = await inspect(await fixture(t, { "guide/index.html": rehashed }));
  assert.deepEqual(codes(sameFile), ["duplicate-og-image-file"]);

  const undated = page({ ...PAGES["/guide/"], path: "/guide/", type: "article" });
  assert.deepEqual(codes(await inspect(await fixture(t, { "guide/index.html": undated }))), [
    "missing-article-published-time",
  ]);

  const reversed = page({
    ...PAGES["/guide/"],
    head: [
      '<meta property="article:published_time" content="2026-06-01T09:00:00Z">',
      '<meta property="article:modified_time" content="2026-05-01T09:00:00Z">',
    ].join("\n"),
    path: "/guide/",
    type: "article",
  });
  assert.deepEqual(codes(await inspect(await fixture(t, { "guide/index.html": reversed }))), [
    "article-modified-before-published",
  ]);

  const invalid = page({
    ...PAGES["/guide/"],
    head: '<meta property="article:published_time" content="June 1, 2026">',
    path: "/guide/",
    type: "article",
  });
  assert.deepEqual(codes(await inspect(await fixture(t, { "guide/index.html": invalid }))), [
    "invalid-article-published-time",
  ]);

  // 78 characters: the inspector warns above 60.
  const title = "A fixture guide title that is much too long to show in full in a search result";
  const long = page({ ...PAGES["/guide/"], path: "/guide/", title });
  const titled = await inspect(await fixture(t, { "guide/index.html": long }));
  assert.deepEqual(codes(titled), ["title-length"]);
  assert.equal(titled.summary.warnings, 1);
});

test("response headers from _headers reach the inspector", async (t) => {
  const directory = await fixture(t, { _headers: "/guide/*\n  X-Robots-Tag: noindex\n" });
  assert.ok(codes(await inspect(directory)).includes("x-robots-noindex"));
});

test("the build fetcher serves like Cloudflare static assets and never leaves the build", async (t) => {
  const directory = await fixture(t);
  // A file next to the build, which an encoded ../ must not reach.
  const outside = `${directory}-secret.txt`;
  await writeFile(outside, "outside");
  t.after(() => rm(outside, { force: true }));
  const headerRules = parseHeadersFile("/*\n  X-Content-Type-Options: nosniff\n/og/*\n  Cache-Control: immutable\n");
  const fetcher = createBuildFetcher({ directory, headerRules, origin: ORIGIN });
  const request = (path) => fetcher(new URL(path, ORIGIN));

  const home = await request("/");
  assert.equal(home.status, 200);
  assert.equal(home.headers.get("content-type"), "text/html; charset=utf-8");
  assert.equal(home.headers.get("x-content-type-options"), "nosniff");

  const image = await request("/og/home.png?v=1");
  assert.equal(image.headers.get("content-type"), "image/png");
  assert.equal(image.headers.get("cache-control"), "immutable");

  const redirects = await Promise.all(["/guide", "/guide/index.html", "/index.html"].map(request));
  assert.deepEqual(
    redirects.map((response) => [response.status, response.headers.get("location")]),
    [
      [307, "/guide/"],
      [307, "/guide/"],
      [307, "/"],
    ],
  );

  const missing = await request("/missing/");
  assert.equal(missing.status, 404);
  assert.match(await missing.text(), /Page not found/);

  const escaped = await request(`/%2E%2E%2F${basename(outside)}`);
  assert.equal(escaped.status, 400);
  await assert.rejects(fetcher(new URL("https://example.com/")), /outside https:\/\/quality\.santi020k\.com/);
});

test("header rules replace defaults, add to earlier rules and fill placeholders", () => {
  const rules = parseHeadersFile(
    '# comment\n/*.md\n  Link: <https://quality.santi020k.com/:splat/>; rel="canonical"\n/install.sh\n  Content-Type: text/plain\n/*\n  ! X-Remove\n',
  );
  const headers = applyHeaderRules(rules, "/guide.md", new Headers({ "x-remove": "1" }));
  assert.equal(headers.get("link"), '<https://quality.santi020k.com/guide/>; rel="canonical"');
  assert.equal(headers.get("x-remove"), null);
  const script = applyHeaderRules(rules, "/install.sh", new Headers({ "content-type": "application/octet-stream" }));
  assert.equal(script.get("content-type"), "text/plain");
});

test("sitemap locations follow the inspector's parser", () => {
  assert.deepEqual(
    sitemapLocations(
      `<urlset><!-- <url><loc>${ORIGIN}/retired/</loc></url> --><url><loc> ${ORIGIN}/a/?x=1&amp;y=2 </loc></url><url><loc><![CDATA[${ORIGIN}/b/]]></loc></url></urlset>`,
    ),
    { index: false, locations: [`${ORIGIN}/a/?x=1&y=2`, `${ORIGIN}/b/`] },
  );
  assert.equal(
    sitemapLocations(`<sitemapindex><sitemap><loc>${ORIGIN}/s.xml</loc></sitemap></sitemapindex>`).index,
    true,
  );
});

test("the inspector must be the exact version the site pins", async (t) => {
  const site = await mkdtemp(join(tmpdir(), "inspect-built-metadata-site-"));
  t.after(() => rm(site, { force: true, recursive: true }));
  await writeFile(join(site, "package.json"), JSON.stringify({ devDependencies: { "@santi020k/og": "^2.0.1" } }));
  await assert.rejects(
    loadInspector({ expectedVersion: "2.0.1", siteDirectory: site }),
    /must pin @santi020k\/og to exactly 2\.0\.1/,
  );
  await assert.rejects(
    loadInspector({ expectedVersion: "2.0.2", siteDirectory: "apps/site" }),
    /exactly 2\.0\.2, not 2\.0\.1/,
  );

  const loaded = await loadInspector({ expectedVersion: "2.0.1", siteDirectory: "apps/site" });
  assert.equal(loaded.version, "2.0.1");
});

test("the command reports problems, exits by result and rejects unsafe options", async (t) => {
  const clean = await main(["--dist", await fixture(t), "--json"]);
  assert.equal(clean.code, 0, clean.stderr);
  const report = JSON.parse(clean.stdout);
  assert.equal(report.ogVersion, "2.0.1");
  assert.equal(report.origin, ORIGIN);
  assert.deepEqual(report.summary, { errors: 0, warnings: 0 });

  const broken = await fixture(t, { "sitemap.xml": sitemap(["/", "/guide/", "/gone/"]) });
  const text = await main([`--dist=${broken}`], { env: {} });
  assert.equal(text.code, 1);
  assert.match(text.stdout, /^error missing-sitemap-route https:\/\/quality\.santi020k\.com\/gone\/: /m);
  const annotated = await main(["--dist", broken], { env: { GITHUB_ACTIONS: "true" } });
  assert.match(annotated.stdout, /^::error title=missing-sitemap-route::https:\/\/quality\.santi020k\.com\/gone\/: /m);

  assert.equal((await main(["--dist", join(tmpdir(), "no-such-build")])).code, 2);
  assert.equal((await main(["--help"])).code, 0);
  for (const argv of [
    ["--origin", "http://quality.santi020k.com"],
    ["--origin", `${ORIGIN}/docs/`],
    ["--limit", "0"],
    ["--dist"],
    ["--unknown", "x"],
  ]) {
    assert.ok(parseArguments(argv).error, argv.join(" "));
  }
});

test("the site build is inspected offline before its artifact is handed off, and the live check stays", async () => {
  const workflow = await readFile(".github/workflows/deploy-site.yml", "utf8");
  const jobs = Object.fromEntries(
    workflow
      .slice(workflow.indexOf("\njobs:\n") + 7)
      .split(/(?=^ {2}[a-z][a-z-]*:\n)/m)
      .map((section) => [section.slice(2, section.indexOf(":")), section]),
  );
  const build = jobs.build;
  const command =
    "node scripts/inspect-built-metadata.mjs --dist apps/site/.astro-dist --site apps/site --origin https://quality.santi020k.com --og-version 2.0.1";
  assert.ok(build.includes(`run: ${command}\n`), build);
  const order = ["pnpm --filter @quality/site build", command, "deploy artifact create", "actions/upload-artifact@"];
  const positions = order.map((text) => build.indexOf(text));
  assert.ok(
    positions.every((position, index) => position > (positions[index - 1] ?? -1)),
    positions.join(),
  );

  assert.match(jobs.inspect, /uses: \.\/actions\/inspect-metadata\n/);
  assert.match(jobs.inspect, /urls: https:\/\/quality\.santi020k\.com\/\n/);
  assert.match(jobs.inspect, /sitemap: true\n/);
  // The live inspection runs the same inspector version as the prepublication check.
  assert.match(jobs.inspect, /og-version: "2\.0\.1"\n/);
  assert.doesNotMatch(jobs.inspect, /fail-on-warnings: "?false/);
});
