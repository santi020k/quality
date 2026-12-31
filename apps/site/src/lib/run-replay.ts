// tilde: ignore ammount
/**
 * The agent session the homepage replays: an agent changes Rust and TypeScript code, runs
 * `quality check --changed`, fixes what Clippy, Tilde, and Pawl report, and runs it again.
 *
 * Every tool, finding, report line, and timing comes from real runs of this branch's CLI with
 * Tilde 0.6.0 on a demo repository with a Cargo crate and a web app that uses Pawl. The times are
 * those of the JSON report with the median total of five runs; the report lines are the agent
 * report of the same files. Re-run it when the report format changes.
 */

export type ReplayStatus = "passed" | "failed";

export interface ReplayFinding {
  readonly location: string;
  readonly rule: string;
  readonly severity: "error" | "warning";
}

interface ReplayResult {
  readonly ms: number;
  readonly status: ReplayStatus;
  readonly finding?: ReplayFinding;
}

export interface ReplayTool {
  readonly id: string;
  readonly name: string;
  /** What the tool covers in this repository. */
  readonly covers: string;
  /** Milliseconds, as each run reported them. */
  readonly first: ReplayResult;
  readonly second: ReplayResult;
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
    { file: "web/src/refunds.ts", summary: "Added 8 lines" },
  ],
  command: "quality check --changed",
  tools: [
    {
      id: "cargo-clippy",
      name: "Clippy",
      covers: "Rust",
      first: {
        ms: 63,
        status: "failed",
        finding: { location: "src/lib.rs:7:5", rule: "clippy::needless_return", severity: "error" },
      },
      second: { ms: 38, status: "passed" },
    },
    {
      id: "cargo-fmt",
      name: "Cargo fmt",
      covers: "Rust",
      first: { ms: 50, status: "passed" },
      second: { ms: 50, status: "passed" },
    },
    {
      id: "pawl",
      name: "Pawl",
      covers: "TypeScript",
      first: {
        ms: 273,
        status: "failed",
        finding: { location: "web/src/refunds.ts:9:3", rule: "no-debugger", severity: "error" },
      },
      second: { ms: 276, status: "passed" },
    },
    {
      id: "tilde",
      name: "Tilde",
      covers: "Spelling",
      first: {
        ms: 13,
        status: "failed",
        finding: { location: "web/src/refunds.ts:7:15", rule: "unknown-word", severity: "warning" },
      },
      second: { ms: 13, status: "passed" },
    },
  ] satisfies readonly ReplayTool[],
  firstMs: 273,
  secondMs: 276,
  /** The findings section of the first run's agent report, as the agent reads it. */
  report: [
    "# Quality report",
    "- Status: **failed**",
    "- Summary: 4 tools; 1 passed; 3 failed; 0 missing; 3 visible diagnostics",
    "- `7:5` **error** `clippy::needless_return`: unneeded `return` statement _(via Clippy)_",
    "- `9:3` **error** `no-debugger`: This is an unexpected use of the debugger statement. (biome/suspicious/noDebugger) _(via Pawl)_",
    "- `7:15` **warning** `unknown-word`: Unknown word `ammount`; fix it, or add it to `words` in tilde.toml _(via Tilde)_",
  ],
  plan: "Three findings in two languages: Clippy flags a needless return, Tilde a typo, and Pawl a debugger statement. Fixing all three.",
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
