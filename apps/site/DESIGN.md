# Quality documentation design

The header names the product with the plum-tiled Diamond Check icon, “Quality”,
and a quieter “by santi020k”. The homepage opens with its message as the
headline, so the full horizontal lockup appears only in the footer. Serif
headings pair with Lumen’s self-hosted Inter for interface text. In the icon, an
ivory upper chevron (one command) and a lilac lower checkmark (every tool
verified) lock into a softened geometric diamond on a deep plum tile
(`#291027`), matching the rounded-square tile convention across the santi020k
suite.

The site sets `color-scheme` on both `.brand-icon` and `.brand-lettering` so
`public/favicon.svg` and `public/logo.svg` follow the selected theme. Plum ink
(`#291027`) switches to ivory (`#faf3eb`) in dark mode, and the plum tile gains
a subtle `#563454` rim for separation on dark surfaces. Keep the fixed light and
dark SVGs in `docs/assets/readme/` in sync. The lockup hides its byline and
centers “Quality” at 260px and below. The Apple touch icon uses the full Diamond
Check mark on an opaque plum square (`#291027`).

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
- `src/pages/404.astro` answers every address that has no page, with links to the
  main guides. `noindex` on `SiteLayout.astro` keeps it out of search results.
- `public/_headers` sets the security policy, caching, and the canonical page of each
  Markdown copy. The policy allows only the site's own files, so a new external
  script, font, or image needs a change there.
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
- Satteri applies protected external links at build time. Internal routes,
  fragments, and downloads keep native navigation. Site's `scrollableTables`
  wraps each guide table in a named, focusable region. Keep horizontal scrolling
  on `.table-scroll` so the arrow keys move the table without moving the page.
- `scripts/diagrams.mjs` draws guide diagrams from Markdown directives.
  `:::flow[Caption]` wraps an ordered list of stages, each starting with a bold
  title, with nested steps and a blockquote for a branch. `:::history[Caption]`
  wraps a table of commits and deploy targets. Each becomes a captioned figure
  that `global.css` draws in both themes; the list or table inside stays the
  text alternative and what the Markdown endpoints, search, and language-model
  files read. Leave a blank line before the closing `:::`, so the formatter
  keeps it out of the table or quote. An unknown name or shape fails the build.

## Verification

Run `pnpm --filter @quality/site build` then `pnpm test:site`. The browser suite
checks the homepage and every guide in light/dark themes at desktop/mobile sizes,
with accessibility scans, overflow checks, keyboard navigation, theme changes,
page swaps, history, protected external links, and narrow enlarged-text layouts.
Its server applies `public/_headers` and the 404 page as Cloudflare does, and any
console error fails a page, so a policy that blocks a file is caught before a deploy.
It also checks that every internal link, section link, and image has a target.

For local Chrome, use `PW_CHROMIUM_CHANNEL=chrome pnpm test:site`. Otherwise
install Chromium with `pnpm --filter @quality/site exec playwright install
chromium`. CI installs browser system dependencies and runs the same suite.
Before/after screenshots are temporary verification evidence outside the repo.

No public documentation route, CLI contract, report format, or machine-readable
Markdown endpoint changes as part of this redesign.
