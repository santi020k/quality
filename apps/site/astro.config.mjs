// @ts-check

import { satteri } from "@astrojs/markdown-satteri";
import { santiSite, scrollableTables } from "@santi020k/site/astro";
import { defineConfig } from "astro/config";
import configSchemas from "./scripts/config-schemas.mjs";
import diagrams from "./scripts/diagrams.mjs";
import externalLinks from "./scripts/external-links.mjs";
import headingAnchors from "./scripts/heading-anchors.mjs";

export default defineConfig({
  site: "https://quality.santi020k.com",
  outDir: "./.astro-dist",
  integrations: [santiSite(), configSchemas],
  markdown: {
    processor: satteri({
      // `:::flow` and `:::history` draw the guides' diagrams. Astro restores other `:name` text as written.
      features: { directive: true },
      mdastPlugins: [diagrams()],
      hastPlugins: [externalLinks(), () => scrollableTables(), headingAnchors()],
    }),
    shikiConfig: { themes: { light: "github-light", dark: "github-dark-default" } },
  },
});
