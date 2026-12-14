# Quality documentation design

The site pairs a custom lowercase wordmark and serif headings with Lumen’s
self-hosted Inter for interface text. The checkmark forms the tail of the Q in
both the wordmark and the square icon. Warm ivory (`#faf3eb`), plum (`#291027`),
and lilac (`#e0baf7`) carry through the homepage, guides, and social artwork.

The wordmark hides its byline at widths of 260px and below. Keep the light and
dark SVGs in `docs/assets/readme/` in sync with `public/logo.svg`. The Apple
touch icon uses the favicon artwork on a square, opaque lilac background.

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
  The example terminal uses Lumen CopyButton. CodeTabs provides keyboard navigation,
  clipboard recovery, and a scroll cue when commands overflow.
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
