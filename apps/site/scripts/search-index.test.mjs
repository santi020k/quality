import assert from "node:assert/strict";
import test from "node:test";

import { plainText, searchRecordsFor } from "../src/lib/search-index.ts";

const guide = (body) => ({ id: "guide", body, data: { title: "Guide", description: "About the guide." } });

test("sections link to the ids Astro rendered and ignore headings inside code", () => {
  const body = [
    "Intro with [a link](https://example.com) and `depends_on`.",
    "",
    "## Install it",
    "Run the installer.",
    "```bash",
    "## not a heading",
    "```",
    "### Verify",
    "Run `quality doctor`.",
  ].join("\n");
  const records = searchRecordsFor(guide(body), [
    { depth: 2, slug: "install-it", text: "Install it" },
    { depth: 3, slug: "verify", text: "Verify" },
  ]);

  assert.deepEqual(
    records.map(({ href, section }) => [href, section]),
    [
      ["/guide/", undefined],
      ["/guide/#install-it", "Install it"],
      ["/guide/#verify", "Verify"],
    ],
  );
  assert.equal(records[0].text, "Intro with a link and depends_on.");
  assert.equal(records[1].text, "Run the installer. not a heading");
});

test("a heading Astro did not render fails the build instead of linking nowhere", () => {
  assert.throws(() => searchRecordsFor(guide("## One\ntext\n## Two\ntext"), [{ depth: 2, slug: "one", text: "One" }]));
});

test("plain text keeps identifiers and drops Markdown syntax", () => {
  assert.equal(plainText("**Use** [`quality.yml`](/configuration/) | `fail_level` |"), "Use quality.yml fail_level");
});

test("plain text keeps placeholders in inline code and drops real HTML", () => {
  assert.equal(
    plainText("Runs are named `run-<timestamp>-<sequence>` under <code>.quality</code>."),
    "Runs are named run-<timestamp>-<sequence> under .quality .",
  );
  assert.equal(
    plainText("Jobs: `<caller job> / <called job>` <details><summary>More</summary>hidden</details>"),
    "Jobs: <caller job> / <called job> More hidden",
  );
  assert.equal(plainText("See [`<run id>`](/runs/) for **details**."), "See <run id> for details .");
});

test("sections keep inline code placeholders without indexing tags", () => {
  const body = '## Runs\nUse `run-<timestamp>-<sequence>`.<br/>\n<div class="note">Kept</div>';
  const records = searchRecordsFor(guide(body), [{ depth: 2, slug: "runs", text: "Runs" }]);
  assert.equal(records[1].text, "Use run-<timestamp>-<sequence>. Kept");
  assert.doesNotMatch(records[1].text, /<br|<div|class=/);
});

test("plain text keeps a diagram's caption and its content, without the directive", () => {
  assert.equal(
    plainText(":::flow[From a change file to a release]\n1. **Change file** in a pull request\n:::"),
    "From a change file to a release 1. Change file in a pull request",
  );
});
