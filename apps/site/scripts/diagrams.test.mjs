import assert from "node:assert/strict";
import { test } from "node:test";
import { createSatteriMarkdownProcessor } from "@astrojs/markdown-satteri";
import diagrams from "./diagrams.mjs";

const processor = await createSatteriMarkdownProcessor({ features: { directive: true }, mdastPlugins: [diagrams()] });
const render = async (/** @type {string} */ markdown) => (await processor.render(markdown)).code;

const flow = `:::flow[How it **works**]
1. **Plan** with \`quality deploy plan\`

   Compare each target.

2. **Publish** each package
   1. npm
   2. Tag

   > With \`--no-promote\`, test first.
:::`;

const history = `:::history[Compared across]
| Commit | api | web |
| --- | --- | --- |
| \`a1\` First | Deployed | Deployed |
| \`b2\` Site | Skipped | Deployed |
| \`c3\` API | Failed | Skipped |
| \`d4\` README | **Deploy**: changed since \`a1\` | **Skip**: unchanged since \`b2\` |
:::`;

test("a flow becomes a captioned figure of ordered stages with titled steps", async () => {
  const code = await render(flow);
  assert.match(
    code,
    /^<figure class="docs-diagram docs-flow"><figcaption>How it <strong>works<\/strong><\/figcaption>/,
  );
  assert.equal(code.match(/<ol role="list">/g)?.length, 2);
  assert.equal(code.match(/<strong class="docs-flow-title">/g)?.length, 2);
  assert.match(code, /<blockquote>\s*<p>With <code>--no-promote<\/code>, test first.<\/p>/);
});

test("a history marks each target's state and the commits it is compared across", async () => {
  const code = await render(history);
  assert.match(code, /^<figure class="docs-diagram docs-history"><figcaption>Compared across<\/figcaption><table>/);
  assert.match(code, /<tr data-current="">/);
  const cells = [...code.matchAll(/<td([^>]*)>/g)].map(([, attributes]) => attributes.trim());
  // Rows of [commit, api, web]: api is compared from a1, web from b2.
  assert.deepEqual(
    [cells.slice(1, 3), cells.slice(4, 6), cells.slice(7, 9), cells.slice(10, 12)],
    [
      ['data-state="deployed" data-range="base"', 'data-state="deployed"'],
      ['data-state="skipped" data-range="between"', 'data-state="deployed" data-range="base"'],
      ['data-state="failed" data-range="between"', 'data-state="skipped" data-range="between"'],
      ['data-state="deploy" data-range="current"', 'data-state="skip" data-range="current"'],
    ],
  );
});

test("a target that never deployed is compared across every commit", async () => {
  const code = await render(`:::history[First run]
| Commit | api |
| --- | --- |
| \`a1\` First | Skipped |
| \`b2\` Next | Deploy: no deployment yet |
:::`);
  assert.match(code, /data-state="skipped" data-range="base"/);
  assert.match(code, /data-state="deploy" data-range="current"/);
});

test("pages without diagrams keep their directive-like text", async () => {
  const code = await render("Run at 12:30 against ghcr.io/org/app:latest and `:::flow`.");
  assert.equal(code.trim(), "<p>Run at 12:30 against ghcr.io/org/app:latest and <code>:::flow</code>.</p>");
});

test("mistakes stop the build instead of rendering a broken diagram", async () => {
  const mistakes = [
    [":::flows[Caption]\n1. **A**\n:::", /Unknown diagram :::flows/],
    [":::flow\n1. **A**\n:::", /needs a caption/],
    [":::flow[Caption]\n- **A**\n:::", /exactly one ordered list/],
    [":::flow[Caption]\n1. **A**\n\nMore.\n:::", /exactly one ordered list/],
    [":::flow[Caption]\n1. Plain stage\n:::", /starts with a bold title/],
    [":::history[Caption]\n| C | api |\n| --- | --- |\n| a | Deployed |\n:::", /at least two commits/],
    [":::history[Caption]\n| C | api |\n| --- | --- |\n| a | Deployed |\n| b | Shipped |\n:::", /cell starts with/],
    [
      ":::history[Caption]\n| C | api |\n| --- | --- |\n| a | Deploy |\n| b | Deployed |\n:::",
      /ends with the current push/,
    ],
  ];
  await Promise.all(mistakes.map(([markdown, message]) => assert.rejects(render(String(markdown)), message)));
});
