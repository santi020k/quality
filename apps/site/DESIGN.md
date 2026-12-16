# Quality documentation design

The header names the product with the `{*}` icon tile, “Quality”, and a quieter
“by santi020k”. The homepage opens with its message as the headline, so the
lowercase Wildcard wordmark appears only in the footer. Serif headings pair with
Lumen’s self-hosted Inter for interface text. In the wordmark, curved
braces enclose the name. The asterisk above the `i` stands for every tool in one
command. The braces close around that asterisk to form the `{*}` icon.

The site sets `color-scheme` on the logo image so `public/logo.svg` follows the
selected theme. Plum (`#291027`) and violet (`#773dc3`) switch to ivory
(`#faf3eb`) and lilac (`#d9afff`) in dark mode. Keep the fixed light and dark
SVGs in `docs/assets/readme/` in sync. The wordmark hides its byline at 260px
and below. The favicon uses simplified paths at 20px and below. The Apple
touch icon uses the full mark on an opaque lilac square (`#e0baf7`).

## Shared contracts

- `src/styles/global.css` owns Quality's public Lumen semantic token overrides,
  shared gutters, reading styles, header, and footer. It imports the Lumen foundation. Each Astro component brings its own styles.
- `src/components/SiteHeader.astro` uses Lumen navigation, theme, button, and
  dialog primitives. Its sticky header keeps the identity, centered desktop links, and
  grouped utilities together while scrolling. The mobile dialog owns focus and
  dismissal through Lumen.
- `src/lib/docs-navigation.ts` is the source of guide order for the sidebar,
  mobile menus, previous/next links, and language-model documentation endpoints.
- `src/pages/index.astro` owns homepage composition and its scoped styles.
  CodeTabs provides keyboard navigation, clipboard recovery, and a scroll cue
  when commands overflow.
- `src/components/ExampleRun.astro` is the terminal in the homepage opening. Its
  tools, times, and summary are the output of one real run; record it again
  instead of editing a number. It uses Lumen CopyButton.
- `src/pages/[slug].astro` applies one reading template to every guide.
  Tables of contents come from rendered headings; every guide exposes its
  Markdown source and neighboring pages. Article content is never hidden behind
  reveal animation.
- `SiteLayout.astro` mounts Lumen's runtime once and Astro's ClientRouter.
  Page content uses a short fade; the selected theme is applied before page
  swaps. Reduced motion removes animation and smooth scrolling.
- `src/scripts/site.ts` owns only consumer lifecycle behavior: preserve theme
  during swaps, dismiss navigation before routing, and make overflowing reading
  examples keyboard reachable. Lumen owns primitive interaction behavior.
- Header search uses Lumen SearchDialog. `src/pages/search-index.json.ts` builds
  one record per guide and per `##`/`###` section at build time, and
  `src/scripts/search.ts` loads it on the first query and ranks matches in the
  browser. Without script, the trigger opens the documentation overview.
- `scripts/heading-anchors.mjs` renders Lumen HeadingAnchor markup around guide
  `##` and `###` headings. Satteri runs it before Astro assigns heading ids, so
  it assigns them with Astro's slugger; the ids, the page outline, and search
  links stay identical.
- The existing Satteri Markdown processor applies protected external links at
  build time. Internal routes, fragments, and downloads keep native navigation.

## Verification

Run `pnpm --filter @quality/site build` then `pnpm test:site`. The browser suite
checks the homepage and every guide in light/dark themes at desktop/mobile sizes,
with accessibility scans, overflow checks, keyboard navigation, theme changes,
page swaps, history, protected external links, and narrow enlarged-text layouts.

For local Chrome, use `PW_CHROMIUM_CHANNEL=chrome pnpm test:site`. Otherwise
install Chromium with `pnpm --filter @quality/site exec playwright install
chromium`. CI installs browser system dependencies and runs the same suite.
Before/after screenshots are temporary verification evidence outside the repo.

No public documentation route, CLI contract, report format, or machine-readable
Markdown endpoint changes as part of this redesign.
