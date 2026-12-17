import { readdir, readFile } from "node:fs/promises";
import path from "node:path";

import { createCards, pathnameOutput } from "@santi020k/og";
import { definePageMetadata } from "@santi020k/og/metadata";
import { definePresetConfig } from "@santi020k/og/presets";

const root = path.resolve(import.meta.dirname, "..");
const logo = "public/favicon.svg";
const wordmarkPath = "public/logo.svg";
const wordmark = (await readFile(path.join(root, wordmarkPath), "utf8")).replace(
  "<svg ",
  '<svg x="804" y="257" width="324" height="92" ',
);
const docsDirectory = path.join(root, "src", "content", "docs");

const readFrontmatterField = (source, field) => {
  const match = source.match(new RegExp(`^${field}:\\s*(.+?)\\s*$`, "m"));
  const value = match?.[1]?.trim();

  if (!value) throw new Error(`Missing ${field} in documentation frontmatter.`);

  const quote = value.at(0);

  return quote && quote === value.at(-1) && (quote === '"' || quote === "'") ? value.slice(1, -1) : value;
};

const docs = await Promise.all(
  (await readdir(docsDirectory))
    .filter((fileName) => fileName.endsWith(".md") || fileName.endsWith(".mdx"))
    .sort()
    .map(async (fileName) => {
      const source = await readFile(path.join(docsDirectory, fileName), "utf8");
      const slug = fileName.replace(/\.mdx?$/, "");
      const title = readFrontmatterField(source, "title");

      return definePageMetadata({
        badge: "Documentation",
        description: readFrontmatterField(source, "description"),
        image: { alt: `${title} — Quality by santi020k`, output: pathnameOutput(`/${slug}/`) },
        pathname: `/${slug}/`,
        schemaTypes: ["TechArticle"],
        title,
      });
    }),
);

const pages = [
  definePageMetadata({
    badge: "Code quality, orchestrated",
    description: "Run trusted code-quality tools across programming ecosystems through one deterministic workflow.",
    image: { alt: "One command. Every tool. — Quality by santi020k", output: "index.webp" },
    pathname: "/",
    schemaTypes: ["SoftwareApplication"],
    title: "One command. Every tool.",
  }),
  ...docs,
];

export default definePresetConfig({
  cache: { sources: [logo, wordmarkPath] },
  cards: createCards(
    pages,
    (page) => ({
      badge: page.badge,
      description: page.description,
      domain: "quality.santi020k.com",
      layout: "copy",
      title: page.title,
    }),
    {
      output: (page) => page.image.output,
      route: (page) => ({
        alt: page.image.alt,
        description: page.description,
        pathname: page.pathname,
        schemaTypes: page.schemaTypes,
        title: page.title,
      }),
    },
  ),
  clean: true,
  outputDirectory: "public/og/pages",
  preset: {
    brand: { domain: "quality.santi020k.com", logo, name: "Quality by santi020k" },
    // The built-in layouts shorten descriptions to two lines, and page descriptions need up to four. A
    // project layout draws no decoration, so it places the wordmark panel beside the copy itself.
    layouts: {
      copy: ({ copy, height }) =>
        copy({ bottom: height - 98, maximumDescriptionLines: 4, top: 136, width: 640, x: 72 }) +
        `<rect x="784" y="181" width="364" height="244" rx="24" fill="#e0baf7"/>${wordmark}`,
    },
    theme: { accent: "#e0baf7", background: "#291027", foreground: "#faf3eb", muted: "#decbda", panel: "#452a41" },
  },
  root,
  routeManifest: { cacheBust: true, file: "public/og/manifest.json", publicPath: "/og/pages" },
});
