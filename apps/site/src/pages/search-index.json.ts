import { getCollection, render } from "astro:content";

import { sortDocs } from "../lib/llms";
import { buildSearchIndex } from "../lib/search-index";

export const prerender = true;

export async function GET() {
  const entries = await getCollection("docs");
  const records = await buildSearchIndex(sortDocs(entries), async (entry) => (await render(entry)).headings);

  return new Response(JSON.stringify(records), {
    headers: { "Content-Type": "application/json; charset=utf-8" },
  });
}
