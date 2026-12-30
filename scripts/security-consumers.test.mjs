import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

const require = createRequire(import.meta.url);
const workerRequire = createRequire(require.resolve("wrangler"));
const consumerRequire = createRequire(workerRequire.resolve("miniflare"));

test("Worker tooling rejects tampered assets with whitespace-delimited integrity metadata", async () => {
  const { fetch, MockAgent } = consumerRequire("undici");
  const dispatcher = new MockAgent();
  dispatcher.disableNetConnect();
  try {
    const body = "Synthetic downloaded asset";
    const digest = createHash("sha256").update(body).digest("base64");
    const integrity = `\tsha256-${digest}\r\n`;
    const origin = "https://fixture.example.test";
    const server = dispatcher.get(origin);
    server.intercept({ path: "/valid" }).reply(200, body);
    assert.equal(await (await fetch(`${origin}/valid`, { dispatcher, integrity })).text(), body);
    server.intercept({ path: "/modified" }).reply(200, "Modified asset");
    await assert.rejects(
      fetch(`${origin}/modified`, { dispatcher, integrity }),
      (error) =>
        error instanceof TypeError && error.cause instanceof Error && /integrity mismatch/u.test(error.cause.message),
    );
  } finally {
    await dispatcher.close();
  }
});

test("Astro's SVG optimizer selects elements with the patched selector engine", () => {
  const siteRequire = createRequire(new URL("../apps/site/package.json", import.meta.url));
  const astroRequire = createRequire(siteRequire.resolve("astro/package.json"));
  const { optimize } = astroRequire("svgo");
  const image = [
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">',
    '<style>g > .a:not(.b), path[d^="M1"] { fill: red }</style>',
    '<g><path class="a" d="M0 0h5v5z"/><path class="a b" d="M2 2h5v5z"/><path d="M1 1h5v5z"/></g></svg>',
  ].join("");
  const removeSecond = { name: "removeAttributesBySelector", params: { selector: ".b", attributes: ["class"] } };
  const { data } = optimize(image, { plugins: ["inlineStyles", removeSecond] });

  assert.equal(data.match(/style="fill:red"/g)?.length, 2);
  assert.match(data, /<path d="M2 2h5v5z"\/>/);
});

test("Astro Doctor discovers files in escaped directories with the patched glob", async () => {
  const siteRequire = createRequire(new URL("../apps/site/package.json", import.meta.url));
  const { escape: escapeGlob, glob, globSync } = createRequire(siteRequire.resolve("@santi020k/astro-doctor"))("glob");
  const root = await mkdtemp(join(tmpdir(), "quality-glob-"));
  try {
    const project = "[draft] (v1)";
    const fixtures = [
      [project, "page.astro"],
      [join(project, "nested"), "card.astro"],
      [join(project, "dist"), "built.astro"],
      // The unescaped pattern would also match this sibling through the [draft] character class.
      ["d (v1)", "decoy.astro"],
    ];
    await Promise.all(
      fixtures.map(async ([directory, file]) => {
        await mkdir(join(root, directory), { recursive: true });
        await writeFile(join(root, directory, file), "---\n---\n");
      }),
    );
    const options = { cwd: root, ignore: ["**/dist/**"], posix: true };
    const pattern = `${escapeGlob(project)}/**/*.astro`;
    const expected = [`${project}/nested/card.astro`, `${project}/page.astro`];

    assert.deepEqual((await glob(pattern, options)).sort(), expected);
    assert.deepEqual(globSync(pattern, options).sort(), expected);
  } finally {
    await rm(root, { force: true, recursive: true });
  }
});

test("The Solid lint rules still parse nested markup with the patched HTML parser", async () => {
  const policyRequire = createRequire(require.resolve("@santi020k/pawl-policy"));
  const eslintRequire = createRequire(policyRequire.resolve("@santi020k/pawl-eslint"));
  const { Linter } = createRequire(eslintRequire.resolve("eslint-plugin-solid"))("eslint");
  const { default: solid } = await import(eslintRequire.resolve("eslint-plugin-solid"));
  const messages = new Linter().verify("const view = <p><div /></p>;", {
    languageOptions: { parserOptions: { ecmaFeatures: { jsx: true } } },
    plugins: { solid },
    rules: { "solid/validate-jsx-nesting": "error" },
  });

  assert.deepEqual(
    messages.map((message) => message.ruleId),
    ["solid/validate-jsx-nesting"],
  );
});
