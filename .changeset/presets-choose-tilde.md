---
"quality": minor
---

Presets choose the [Tilde](https://github.com/santi020k/tilde) spell checker for JavaScript, Python, Rust, Swift, and Kotlin, in place of CSpell, Codespell, and Typos. They write a starting `tilde.toml` only when it is missing, so it belongs to the repository from the start and `tilde ignore` can add its words. JavaScript repositories get `@santi020k/tilde` as a pinned development dependency, and Quality runs Tilde from `node_modules/.bin`. A repository that already runs CSpell, Codespell, or Typos keeps it, and a preset no longer writes a second configuration next to one the repository wrote.
  Migration: nothing changes until the repository has a `tilde.toml`. Run `tilde import cspell.config.yaml`, or add a `tilde.toml`, then `quality preset update`. It removes the spelling file that a preset generated, if you have not edited it, and turns that adapter off. See the [spelling policy](https://quality.santi020k.com/presets/#spelling-policy).
