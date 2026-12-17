// @ts-check

import { satteri } from "@astrojs/markdown-satteri";
import { defineConfig } from "astro/config";
import diagrams from "./scripts/diagrams.mjs";
import externalLinks from "./scripts/external-links.mjs";
import headingAnchors from "./scripts/heading-anchors.mjs";

export default defineConfig({
  site: "https://quality.santi020k.com",
  outDir: "./.astro-dist",
  // Keep Lumen's optional phone assets lazy and independently cacheable.
  vite: {
    build: {
      rolldownOptions: {
        output: { codeSplitting: { groups: [{ name: "lumen-phone-flags", test: /phone-flags\.generated\.js/ }] } },
      },
    },
  },
  markdown: {
    processor: satteri({
      // `:::flow` and `:::history` draw the guides' diagrams. Astro restores other `:name` text as written.
      features: { directive: true },
      mdastPlugins: [diagrams()],
      hastPlugins: [externalLinks(), headingAnchors()],
    }),
    shikiConfig: { themes: { light: "github-light", dark: "github-dark-default" } },
  },
});
