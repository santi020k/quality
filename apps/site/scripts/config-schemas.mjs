// @ts-check
import { readFile, writeFile } from "node:fs/promises";
import cli from "../../../crates/quality-cli/package.json" with { type: "json" };

/**
 * Publish the strict preview alongside the current schema. The CLI and site can
 * have different versions, so only a CLI major bump promotes the preview.
 * @param {URL} dir
 * @param {string} version
 */
export async function publishConfigSchemas(dir, version) {
  const current = new URL("quality.schema.json", dir);
  const schema = JSON.parse(await readFile(current, "utf8"));
  const { extends: preset } = schema.properties;
  preset.not = preset.if;
  delete preset.if;
  delete preset.then;
  delete schema.properties.custom;
  delete schema.$defs.customTool;
  const serialize = () => `${JSON.stringify(schema, null, 2)}\n`;
  if (Number(version.split(".")[0]) >= 6) await writeFile(current, serialize());
  schema.$id = new URL("quality-v6.schema.json", schema.$id).href;
  await writeFile(new URL("quality-v6.schema.json", dir), serialize());
}

/** @type {import("astro").AstroIntegration} */
const configSchemas = {
  name: "quality-config-schemas",
  hooks: {
    "astro:build:done": ({ dir }) => publishConfigSchemas(dir, cli.version),
  },
};
export default configSchemas;
