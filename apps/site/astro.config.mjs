// @ts-check

import { satteri } from "@astrojs/markdown-satteri";
import { defineConfig } from "astro/config";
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
    processor: satteri({ hastPlugins: [externalLinks(), headingAnchors()] }),
    shikiConfig: { themes: { light: "github-light", dark: "github-dark-default" } },
  },
});
