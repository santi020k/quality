---
"quality": minor
---

`quality stack check` lists every tool it considered. A tool's own source repository, a package built in the workspace (`workspace:*`), and Commitprompt covered by `quality commit check` show as ready with a note that says why, instead of disappearing from the list and the counts. A task or hook that runs Commitprompt, Pawl, `santi-og`, or Astro Doctor without a package counts as a use with an unknown version, instead of "not used". A repository without a `package.json`, such as a Homebrew tap, no longer gets Pawl, Commitprompt, OG, and Lumen UI recommended.
