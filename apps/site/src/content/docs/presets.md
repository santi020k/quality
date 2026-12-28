---

title: Language-aware presets
description: Generate, inspect, upgrade, and safely merge analyzer configuration across supported ecosystems.
---

Presets configure the ecosystem tools that `quality` orchestrates. They remain
outside the checking path: applying a preset writes ordinary, reviewable config
files and pinned dependency declarations, while `quality check` continues to
run deterministic repository-local tools.

## Profiles

- `minimal` enables essential analyzers with low-ceremony defaults.
- `recommended` adds balanced formatting, spelling, unused-code, and complexity
  policy.
- `strict` tightens size and complexity limits and promotes warnings where the
  analyzer supports it.

JavaScript and TypeScript use [Pawl](https://pawl.santi020k.com) in every profile.

Preview and apply a profile:

```bash
quality preset apply recommended --dry-run
quality preset apply recommended --install
```

Detection covers JavaScript/TypeScript/Astro, Python, Rust, Swift, Kotlin/Android, and
GitHub Actions. Limit generation when needed:

```bash
quality preset apply strict --only javascript,rust
```

Scripts can read the catalog and drift as JSON with `schema_version: 1`:

```bash
quality preset list --format json
quality preset show recommended --format json
quality preset diff --format json
```

## Ownership and merging

Every application writes `.quality-preset.json` against the published
`quality-preset.schema.json`. It records the schema and catalog versions,
profile, ecosystems, dependency pins, and a fingerprint for each generated
file.

The ownership rules are deliberately conservative:

- `quality.yml` is parsed and merged. Existing tasks, hooks,
  output selection, and baseline path survive preset updates.
- `.editorconfig` receives a section between `quality-preset:start` and
  `quality-preset:end` markers. Settings outside those markers remain owned by
  the repository.
- Whole-file configs such as `pawl.config.json`, `.swiftlint.yml`, and
  `rustfmt.toml` are replaceable only while their fingerprint matches the last
  generated version. User edits block an update unless `--force` is supplied.
- `tilde.toml` is written only when it is missing and has no fingerprint, so
  the repository owns it from the start.

Changing profiles removes obsolete generated files only when their recorded
fingerprints prove that they remain untouched.

## Upgrades and compatibility

Inspect the applied state without writing:

```bash
quality preset diff
quality preset update --dry-run
```

`preset diff` exits successfully when the preset is current and with status 1
when it finds file, dependency, or catalog drift. After review, update it:

```bash
quality preset update
quality preset update --install
```

`quality doctor` reports the profile and catalog state. Metadata from a newer,
unsupported schema or catalog is marked incompatible rather than changed
automatically.

## JavaScript and TypeScript

Pawl lints and formats with one standard and finds the frameworks in each
workspace package itself. Presets add three things:

- `pawl.config.json`, your policy. `minimal` and `recommended` use Pawl's standard,
  and `strict` extends `@santi020k/pawl-policy`. A repository that already has a
  `pawl.config.ts` or another module keeps it, and no second policy is written.
- A required `pawl` task in `quality.yml`, unless a repository script already runs
  every check.
- A `pre-commit` hook that checks changed files, unless you have one.

`--install` also runs `pawl sync`, which writes `biome.json` for the stack it finds.
Without `--install`, the command to run is printed. Commit what it writes.

In a repository with existing findings, run `pawl baseline` once to record them. To
carry rules over from an ESLint configuration, including ESLint Config Basic, run
`pawl migrate` ([guide](https://pawl.santi020k.com/guide/migrate/)). See the
[Pawl integration](/adapters/#pawl-integration) for how the two tools divide the work.

## Spelling policy

Presets enable one spell checker, so a word is never reported twice. They choose
[Tilde](/adapters/#tilde), which is one binary with its dictionaries built in and
checks a large repository in under a second. JavaScript and the native languages
check spelling in `recommended` and `strict`; Python checks it in every profile.

A preset writes a starting `tilde.toml` when the repository has none:

```toml
languages = ["en"]
words = ["santi"]

[files]
exclude = ["coverage/", "dist/", "target/"]
```

`santi` is there only in JavaScript repositories, whose generated files name the
`@santi020k` packages. From then on the file belongs to the repository. Add the
project's own words with `tilde ignore <words>`, and preset updates leave the file
alone. JavaScript repositories also get `@santi020k/tilde` with the other pinned
development dependencies, and Quality runs it from `node_modules/.bin`.

A repository keeps the spell checker it already runs: a `tilde.toml`, a CSpell
configuration or package, a Codespell configuration, or a Typos configuration.
Presets never write a second configuration next to one that the repository wrote.
A spelling file that an earlier preset generated stays managed until you move to
Tilde. To move, import a CSpell configuration, or add a `tilde.toml` for Codespell
or Typos, and update the preset:

```bash
tilde import cspell.config.yaml
quality preset update
```

With a `tilde.toml` in place, the update removes the generated `cspell.config.yaml`,
`.codespellrc`, or `_typos.toml` if it was not edited, and turns that adapter off in
`quality.yml`. Then remove the old package and its scripts. Knip reports a leftover
`cspell` dependency. Repositories can override that choice explicitly in
`quality.yml`.

## Native setup

Print setup guidance for the ecosystems recorded in the preset:

```bash
quality preset setup
```

The report includes pinned JavaScript dependencies, Rust toolchain components,
SwiftLint/SwiftFormat, detekt/ktlint, Android's Gradle and Java requirements,
the selected spell checker when it is not on `PATH` yet, and Actionlint. In a
JavaScript repository, Tilde comes with the development dependencies. To run supported platform
commands explicitly:

```bash
quality preset setup --install
```

Gradle and SwiftPM integration remains guidance-only when modifying a build
manifest would require project-specific decisions.
