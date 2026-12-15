// cspell:ignore ammount
/**
 * The agent session the homepage replays: an agent changes Rust and TypeScript code, runs
 * `quality check --changed`, fixes what Clippy, CSpell, and Pawl report, and runs it again.
 *
 * Every tool, finding, report line, and timing comes from a real run of this branch's CLI on a
 * demo repository with a Cargo crate and a web app that uses Pawl. Re-run it when the report
 * format changes.
 */

export type ReplayStatus = "passed" | "failed";

export interface ReplayFinding {
  readonly location: string;
  readonly rule: string;
  readonly severity: "error" | "warning";
}

export interface ReplayTool {
  readonly id: string;
  readonly name: string;
  /** What the tool covers in this repository. */
  readonly covers: string;
  /** Milliseconds, as each run reported them. */
  readonly first: { readonly ms: number; readonly status: ReplayStatus; readonly finding?: ReplayFinding };
  readonly second: { readonly ms: number; readonly status: ReplayStatus };
}

export interface ReplayDiffLine {
  readonly kind: "+" | "-" | " ";
  readonly text: string;
}

export const runReplay = {
  path: "~/acme/ledger",
  prompt: "Add a refunds total to the ledger crate and the web app",
  edits: [
    { file: "src/lib.rs", summary: "Added 5 lines" },
    { file: "web/src/refunds.ts", summary: "Added 6 lines" },
  ],
  command: "quality check --changed",
  tools: [
    {
      id: "cargo-clippy",
      name: "Clippy",
      covers: "Rust",
      first: {
        ms: 181,
        status: "failed",
        finding: { location: "src/lib.rs:7:5", rule: "clippy::needless_return", severity: "error" },
      },
      second: { ms: 136, status: "passed" },
    },
    {
      id: "cargo-fmt",
      name: "Cargo fmt",
      covers: "Rust",
      first: { ms: 168, status: "passed" },
      second: { ms: 160, status: "passed" },
    },
    {
      id: "cspell",
      name: "CSpell",
      covers: "Spelling",
      first: {
        ms: 1862,
        status: "failed",
        finding: { location: "web/src/refunds.ts:6:15", rule: "Unknown word (ammount)", severity: "warning" },
      },
      second: { ms: 1681, status: "passed" },
    },
    {
      id: "pawl",
      name: "Pawl",
      covers: "TypeScript",
      first: {
        ms: 244,
        status: "failed",
        finding: { location: "web/src/refunds.ts:8:3", rule: "biome:suspicious/noDebugger", severity: "error" },
      },
      second: { ms: 333, status: "passed" },
    },
  ] satisfies readonly ReplayTool[],
  firstMs: 2032,
  secondMs: 1819,
  /** The findings section of the first run's agent report, as the agent reads it. */
  report: [
    "# Quality report",
    "- Status: **failed**",
    "- Summary: 4 tools; 1 passed; 3 failed; 0 missing; 3 visible diagnostics",
    "- `7:5` **error** `clippy::needless_return`: unneeded `return` statement _(via Clippy)_",
    "- `6:15` **warning**: Unknown word (ammount) fix: amount _(via CSpell)_",
    "- `8:3` **error** `biome:suspicious/noDebugger`: This is an unexpected use of the debugger statement. _(via Pawl)_",
  ],
  plan: "Three findings in two languages: Clippy flags a needless return, CSpell a typo, and Pawl a debugger statement. Fixing all three.",
  diffs: [
    {
      file: "src/lib.rs",
      lines: [
        { kind: "-", text: "    return total(amounts) - refunded;" },
        { kind: "+", text: "    total(amounts) - refunded" },
      ],
    },
    {
      file: "web/src/refunds.ts",
      lines: [
        { kind: "-", text: "// Refund the ammount that is left after fees." },
        { kind: "+", text: "// Refund the amount that is left after fees." },
        { kind: "-", text: "  debugger" },
      ],
    },
  ] satisfies readonly { readonly file: string; readonly lines: readonly ReplayDiffLine[] }[],
  passed: "- Status: **passed**",
  done: "Done. Both apps have the refunds total, and the changed files pass every check.",
} as const;
