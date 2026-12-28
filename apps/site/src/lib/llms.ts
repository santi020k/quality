import type { CollectionEntry } from "astro:content";
import { docsItems } from "./docs-navigation";

type DocEntry = CollectionEntry<"docs">;

const orderById = new Map<string, number>(docsItems.map((item, index) => [item.slug, index]));

export const sortDocs = (entries: DocEntry[]) =>
  entries.toSorted((left, right) => {
    const leftIndex = orderById.get(left.id) ?? Number.MAX_SAFE_INTEGER;
    const rightIndex = orderById.get(right.id) ?? Number.MAX_SAFE_INTEGER;

    return leftIndex - rightIndex || left.id.localeCompare(right.id);
  });

export const renderLlmsIndex = (site: URL, entries: DocEntry[]) => {
  const documentation = sortDocs(entries)
    .map((entry) => `- [${entry.data.title}](${new URL(`/${entry.id}.md`, site)}): ${entry.data.description}`)
    .join("\n");

  return `# Quality by santi020k

> One fast, predictable code-quality workflow for Rust, Python, Swift, Android/Kotlin, JavaScript, TypeScript, Astro, content, and GitHub Actions repositories.

quality is a deterministic local CLI. It detects and runs established ecosystem analyzers; its checking path does not call an AI service.

Optional AI pull request reviews run separately through the \`santi020k/quality/actions/review\` GitHub Action with your own provider API key. They never decide whether deterministic checks pass or fail.

## Documentation

${documentation}

## Machine-readable resources

- [Complete documentation](${new URL("/llms-full.txt", site)}): All documentation in one Markdown document.
- [quality.yml JSON Schema](${new URL("/quality.schema.json", site)}): Configuration schema for validation and editor assistance.

## Source

- [GitHub repository](https://github.com/santi020k/quality): Source, releases, contributing guidance, and security policy.
`;
};

export const renderLlmsFull = (entries: DocEntry[]) => {
  const documentation = sortDocs(entries)
    .map((entry) => `# ${entry.data.title}\n\n> ${entry.data.description}\n\n${entry.body?.trim() ?? ""}`)
    .join("\n\n---\n\n");

  return `# Quality by santi020k documentation

> Complete documentation for the quality CLI, optimized for coding agents and other language-model tools.

quality is deterministic: it runs repository-local analyzers and never calls an AI service as part of the checking path. Optional AI pull request reviews are a separate, opt-in GitHub Action and do not affect check results.

${documentation}
`;
};
