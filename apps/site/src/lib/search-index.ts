import type { MarkdownHeading } from "astro";

/** The parts of a guide entry the index reads, so this module does not need Astro's virtual modules. */
export interface SearchableGuide {
  id: string;
  body?: string | undefined;
  data: { title: string; description: string };
}

/** One searchable page or section of a guide. */
export interface SearchRecord {
  href: string;
  page: string;
  section?: string;
  description: string;
  text: string;
}

const sectionHeading = /^(#{2,3})\s+(.+?)\s*#*\s*$/;
const fence = /^\s*(```|~~~)/;

// Match code first so placeholders inside it survive HTML and Markdown removal.
const inlineMarkup = /(`+)([^\n]*?)\1(?!`)|<[^>\n]+>|[*|>#]/g;

/**
 * Reduce Markdown to the words a reader would type, keeping identifiers such as `depends_on`.
 * Inline code keeps its text, including placeholders such as `<caller job>`, while HTML elsewhere
 * is dropped.
 */
export const plainText = (markdown: string) =>
  markdown
    .replace(/^\s*(```|~~~).*$/gm, " ")
    .replace(/^\s*:{3,}[\w-]*(?:\[(.*)\])?.*$/gm, " $1 ")
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
    .replace(/^\s*\|?\s*:?-{3,}.*$/gm, " ")
    .replace(inlineMarkup, (_, _ticks: string | undefined, code: string | undefined) => code?.trim() ?? " ")
    .replace(/\s+/g, " ")
    .trim();

interface Section {
  heading?: MarkdownHeading;
  lines: string[];
}

/**
 * Split a guide at its `##` and `###` headings. Headings are paired in order with the ones Astro
 * rendered, so each section links to the id on the page; a mismatch fails the build.
 */
export const searchRecordsFor = (entry: SearchableGuide, headings: readonly MarkdownHeading[]) => {
  const rendered = headings.filter((heading) => heading.depth === 2 || heading.depth === 3);
  const sections: Section[] = [{ lines: [] }];
  let fenced = false;

  for (const line of (entry.body ?? "").split("\n")) {
    if (fence.test(line)) fenced = !fenced;
    if (!fenced && sectionHeading.test(line)) {
      const heading = rendered[sections.length - 1];
      if (!heading) throw new Error(`${entry.id}: Markdown heading "${line}" has no rendered heading.`);
      sections.push({ heading, lines: [] });
      continue;
    }
    sections.at(-1)?.lines.push(line);
  }

  if (sections.length - 1 !== rendered.length) {
    throw new Error(`${entry.id}: found ${sections.length - 1} section headings, Astro rendered ${rendered.length}.`);
  }

  const page = entry.data.title;
  const base = `/${entry.id}/`;

  return sections.flatMap(({ heading, lines }): SearchRecord[] => {
    const text = plainText(lines.join("\n"));
    if (!heading) return [{ href: base, page, description: entry.data.description, text }];
    if (!text) return [];
    return [
      { href: `${base}#${heading.slug}`, page, section: heading.text, description: entry.data.description, text },
    ];
  });
};

export const buildSearchIndex = async <Guide extends SearchableGuide>(
  guides: readonly Guide[],
  headingsFor: (guide: Guide) => Promise<readonly MarkdownHeading[]>,
) => {
  const records = await Promise.all(guides.map(async (guide) => searchRecordsFor(guide, await headingsFor(guide))));
  return records.flat();
};
