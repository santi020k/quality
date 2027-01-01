import assert from "node:assert/strict";
import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { checkScreenshot } from "../crates/quality-cli/templates/screenshot-helper.mjs";

test("only exact stable captures are reusable and every hit compares the current baseline", async (t) => {
  const root = await mkdtemp(join(tmpdir(), "quality-screen-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const directory = join(root, "cache");
  const baseline = join(root, "expected");
  let live = 0;
  let compared = 0;
  let key = "page:light";
  const check = (extra) =>
    checkScreenshot({
      directory,
      baseline,
      name: "page",
      identity: () => key,
      fresh: () => live++,
      capture: () => readFile(baseline),
      compare: async (bytes) => {
        assert.deepEqual(bytes, await readFile(baseline));
        compared++;
      },
      ...extra,
    });
  assert.equal(await check(), "miss");
  await writeFile(baseline, "pixels");
  assert.equal(await check(), "miss");
  assert.equal(await check(), "hit");
  assert.equal(compared, 1);
  assert.equal(live, 2);
  await assert.rejects(
    check({
      compare: () => {
        throw new Error("failure");
      },
    }),
    /failure/,
  );
  assert.equal(await check(), "miss");
  await writeFile(join(directory, (await readdir(directory))[0]), "corrupt");
  assert.equal(await check(), "miss");
  await writeFile(baseline, "updated");
  assert.equal(await check(), "miss");
  key = "page:dark";
  await assert.rejects(
    check({
      fresh: () => {
        throw new Error("changed");
      },
    }),
    /changed/,
  );
  assert.equal(await check({ capture: () => Buffer.from("different") }), "miss");
  assert.equal(
    await check({
      capture: () => {
        key = "other";
        return readFile(baseline);
      },
    }),
    "miss",
  );
  key = "page:dark";
  assert.equal(await check(), "miss");
  assert.equal(await check({ identity: () => undefined }), "miss");
  assert.equal(
    await check({
      identity: () => {
        throw new Error("unknown");
      },
    }),
    "miss",
  );
  assert.equal(await check({ directory: baseline }), "miss");
});
