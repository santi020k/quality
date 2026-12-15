import { bindLumenSearchDialog, type LumenSearchResult } from "@santi020k/lumen-astro/search-dialog";
import type { SearchRecord } from "../lib/search-index";

export const searchDialogId = "site-search";
const maximumResults = 8;
const snippetRadius = 70;

const isRecord = (value: unknown): value is SearchRecord =>
  typeof value === "object" &&
  value !== null &&
  "href" in value &&
  typeof value.href === "string" &&
  "page" in value &&
  typeof value.page === "string" &&
  "description" in value &&
  typeof value.description === "string" &&
  "text" in value &&
  typeof value.text === "string" &&
  (!("section" in value) || typeof value.section === "string");

let index: Promise<readonly SearchRecord[]> | undefined;

// Load the index once, on the first query. A failed load is retried by the next query.
const loadIndex = () => {
  index ??= fetch("/search-index.json").then(async (response) => {
    if (!response.ok) throw new Error(`The search index returned ${response.status}.`);
    const body: unknown = await response.json();
    if (!Array.isArray(body)) throw new Error("The search index is not a list.");
    return body.filter(isRecord);
  });
  index.catch(() => {
    index = undefined;
  });
  return index;
};

const fold = (value: string) => value.toLocaleLowerCase("en");

const score = (record: SearchRecord, terms: readonly string[], phrase: string) => {
  const page = fold(record.page);
  const section = fold(record.section ?? "");
  const description = fold(record.description);
  const text = fold(record.text);
  let total = 0;
  for (const term of terms) {
    const weight =
      (page.includes(term) ? 6 : 0) +
      (section.includes(term) ? 8 : 0) +
      (description.includes(term) ? 2 : 0) +
      (text.includes(term) ? 1 : 0);
    // Every term has to match somewhere in the page or section.
    if (weight === 0) return 0;
    total += weight;
  }
  // Prefer a guide whose title starts with the query over a section in another guide.
  if (section.includes(phrase)) total += 10;
  else if (!record.section && page.includes(phrase)) total += page.startsWith(phrase) ? 18 : 10;
  if (text.includes(phrase)) total += 2;
  return total;
};

const snippet = (text: string, terms: readonly string[]) => {
  const folded = fold(text);
  const position = Math.min(...terms.map((term) => folded.indexOf(term)).filter((found) => found >= 0));
  if (!Number.isFinite(position)) return text.slice(0, snippetRadius * 2);
  // Widen to the match's surroundings, then trim to whole words.
  let start = Math.max(0, position - snippetRadius);
  let end = Math.min(text.length, position + snippetRadius);
  const firstSpace = text.indexOf(" ", start);
  if (start > 0 && firstSpace !== -1 && firstSpace < position) start = firstSpace + 1;
  const lastSpace = text.lastIndexOf(" ", end);
  if (end < text.length && lastSpace > position) end = lastSpace;
  return `${start > 0 ? "…" : ""}${text.slice(start, end).trim()}${end < text.length ? "…" : ""}`;
};

export const searchDocumentation = async (query: string, signal: AbortSignal): Promise<LumenSearchResult[]> => {
  const phrase = fold(query.trim().replace(/\s+/g, " "));
  const terms = [...new Set(phrase.split(" ").filter(Boolean))];
  if (terms.length === 0) return [];
  const records = await loadIndex();
  signal.throwIfAborted();

  return records
    .map((record) => ({ record, score: score(record, terms, phrase) }))
    .filter((match) => match.score > 0)
    .sort((left, right) => right.score - left.score)
    .slice(0, maximumResults)
    .map(({ record }) => ({
      href: record.href,
      title: record.section ?? record.page,
      description: record.section ? `${record.page} · ${snippet(record.text, terms)}` : record.description,
    }));
};

bindLumenSearchDialog(searchDialogId, searchDocumentation);
