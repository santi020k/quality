// @ts-check

import { satteri } from "@astrojs/markdown-satteri";
import { santiSite, scrollableTables } from "@santi020k/site/astro";
import { defineConfig } from "astro/config";
import diagrams from "./scripts/diagrams.mjs";
import externalLinks from "./scripts/external-links.mjs";
import headingAnchors from "./scripts/heading-anchors.mjs";

export default defineConfig({
  site: "https://quality.santi020k.com",
  outDir: "./.astro-dist",
  integrations: [
    santiSite(),
    {
      name: "quality-site:sync-cache",
      hooks: {
        // Parallel astro check and astro build would rename the same data-store.json.tmp file.
        "astro:config:setup": ({ command, config, updateConfig }) => {
          if (command === "sync") updateConfig({ cacheDir: new URL("./node_modules/.astro-sync/", config.root) });
        },
      },
    },
  ],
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
