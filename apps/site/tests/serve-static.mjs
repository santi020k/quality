import { fileURLToPath } from "node:url";
import { createStaticPreviewServer } from "@santi020k/site/verify";

// Serves the production build like Cloudflare does: with `_headers`, clean URLs, and the 404 page.
const build = fileURLToPath(new URL("../.astro-dist", import.meta.url));
createStaticPreviewServer(build).listen(Number(process.argv[2]), "127.0.0.1");
