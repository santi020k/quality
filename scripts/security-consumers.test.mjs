import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { createRequire } from "node:module";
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
