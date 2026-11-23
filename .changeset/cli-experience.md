---
"@quality/cli": minor
"@quality/action": minor
"@quality/site": minor
---

Output made for whoever runs Quality, and Pawl's findings in its report.

- **People.** In a terminal, `quality check`, `format`, and `fix` show a live list of the tools while they run, then each tool with a mark and its time, each diagnostic with the line of code it points at, and a pass or fail badge with the counts and the time. `quality doctor` marks each tool, puts the tools a repository does not use on one line, and says when Pawl runs the JavaScript engines. `--help` and errors have colors. Pipes and logs keep the plain report.
- **Coding agents.** Quality recognizes Claude Code, Cursor, Codex, Gemini CLI, Amp, Qwen Code, Augment, Cline, OpenCode, and Antigravity by the variables they set, and the shared `AGENT` and `AI_AGENT`, the same way Pawl does. An agent gets `--format agent` from `check`, `format`, `fix`, and `doctor` unless `--format` says otherwise, and `--help` without colors. `QUALITY_AGENT=0` or `1` settles it.
- **Editors.** `--format editor` prints `path:line:column: severity: message [rule]` lines, the shape Pawl prints, so one problem matcher reads both. `output: editor` is accepted in `quality.yml`.
- **Pawl.** Quality sets `PAWL_FORMAT=editor` for the tasks and adapters it runs, unless it is already set, and the generic parser reads a `[rule]` after a severity, so each Pawl finding reaches the report with its file, position, and engine rule.
- **Rust and CSpell output.** The generic parser pairs a Rust `warning:` or `error[E0308]:` heading with its `-->` location and takes Clippy's lint name from its help link, so Clippy findings carry a position and a rule. A `path:line:column - message` line, as CSpell prints it, keeps its column, and CSpell's suggested spelling stays in the message.
- **Site.** The homepage replays a real run: a coding agent changes Rust and TypeScript, runs `quality check --changed`, and fixes what Clippy, CSpell, and Pawl report, with a panel of the tools and their times beside it.
