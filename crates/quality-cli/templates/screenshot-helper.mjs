// Only a successful live assertion can seed a capture. Keep the comparison live on every hit.
// A caller must identify all rendering inputs and return no identity when uncertain.
import { createHash, randomUUID } from "node:crypto";
import { mkdir, readFile, rename, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";

const sha = (value) => createHash("sha256").update(value).digest("hex");

async function lookup(directory, name, baseline, identity) {
  try {
    const key = await identity();
    if (!key || typeof key !== "string") return;
    const expected = await readFile(baseline);
    if (!expected.length) return;
    const file = join(directory, sha(name));
    const header = Buffer.from(sha(JSON.stringify([name, key, sha(expected)])));
    const stored = await readFile(file).catch(() => undefined);
    const pixels = stored?.subarray(header.length);
    const hit = stored?.subarray(0, header.length).equals(header) && pixels?.equals(expected);
    return { file, header, expected, pixels: hit ? pixels : undefined };
  } catch {
    // Missing baselines, unreadable evidence or an unavailable runtime require a live assertion.
  }
}

async function save({ file, header }, directory, pixels) {
  const temporary = `${file}.${randomUUID()}`;
  try {
    await mkdir(directory, { recursive: true });
    await writeFile(temporary, Buffer.concat([header, pixels]), { flag: "wx", mode: 0o600 });
    await rename(temporary, file);
  } finally {
    await rm(temporary, { force: true });
  }
}

export async function checkScreenshot({ directory, name, baseline, identity, fresh, capture, compare }) {
  const before = await lookup(directory, name, baseline, identity);
  if (before?.pixels) {
    try {
      await compare(before.pixels);
    } catch (error) {
      await rm(before.file, { force: true }).catch(() => undefined);
      throw error;
    }
    return "hit";
  }

  // Never catch a failing assertion. A tolerated difference may pass but cannot seed reuse.
  await fresh();
  if (!before) return "miss";
  try {
    const pixels = await capture();
    if (!before.expected.equals(pixels)) return "miss";
    const after = await lookup(directory, name, baseline, identity);
    if (after?.header.equals(before.header)) await save(before, directory, pixels);
  } catch {
    // An optional capture or cache write cannot change the result of a completed assertion.
  }
  return "miss";
}
