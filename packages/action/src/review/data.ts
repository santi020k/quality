import { readFile, realpath, stat } from "node:fs/promises";
import path from "node:path";
import { isRecord, summarizeSarifReport } from "../lib.js";

export class ReviewSkipped extends Error {}

export function object(value: unknown): Record<string, unknown> {
  return isRecord(value) ? value : {};
}

export function items(value: unknown): readonly unknown[] {
  return Array.isArray(value) ? value : [];
}

export function string(value: unknown): string | undefined {
  return typeof value === "string" ? value : undefined;
}

export function parseJson(raw: string, source: string): unknown {
  try {
    return JSON.parse(raw);
  } catch (error) {
    throw new Error(`${source} returned invalid JSON.`, { cause: error });
  }
}

// A short identifier from a provider response, such as an error type or a stop reason. Anything
// else is dropped, so free text from a response never reaches the summary or the review.
export function code(value: unknown): string | undefined {
  const text = string(value);
  return text && /^[A-Za-z0-9_.-]{1,64}$/u.test(text) ? text : undefined;
}

// Error bodies stay private, but their type, such as insufficient_quota or billing_error, says
// whether a retry can help.
async function errorDetails(response: Response): Promise<{ type?: string; hint?: string }> {
  try {
    const error = object(object(parseJson(await readBody(response, 16 * 1024, "Error"), "Error")).error);
    const type = code(error.code) ?? code(error.type) ?? code(error.status);
    // A rejected billing or token limit cannot be fixed by removing optional request fields.
    // Never interpolate the provider's free-form message into an annotation.
    if (response.status === 400 && type === "invalid_request_error") {
      const message = string(error.message) ?? "";
      if (/credit balance is too low|insufficient credits/i.test(message)) {
        return { type, hint: "Check the provider account credit balance." };
      }
      if (/^max_tokens\b/i.test(message)) return { type, hint: "Check the model's output token limit." };
    }
    return { type };
  } catch {
    return {};
  }
}

// An HTTP error response. Its message holds only the source, the status and the error type, so
// callers can decide on a retry without reading the private body.
export class HttpError extends Error {
  readonly status: number;
  readonly type: string | undefined;
  readonly hint: string | undefined;

  constructor(source: string, status: number, { type, hint }: { type?: string; hint?: string }) {
    super(`${source} returned HTTP ${status}${type ? ` (${type})` : ""}.${hint ? ` ${hint}` : ""}`);
    this.hint = hint;
    this.status = status;
    this.type = type;
  }
}

export async function request(url: string, init: RequestInit, source: string, timeout = 90_000): Promise<Response> {
  const response = await fetch(url, { ...init, redirect: "error", signal: AbortSignal.timeout(timeout) }).catch(
    (error: unknown) => {
      throw new Error(`${source} request could not be completed.`, { cause: error });
    },
  );
  if (!response.ok) throw new HttpError(source, response.status, await errorDetails(response));
  return response;
}

export async function readBody(response: Response, limit: number, source: string): Promise<string> {
  if (!response.body) throw new Error(`${source} returned an empty body.`);
  let size = 0;
  const chunks: Uint8Array[] = [];
  await response.body.pipeTo(
    new WritableStream<Uint8Array>({
      write(chunk) {
        size += chunk.byteLength;
        if (size > limit) throw new ReviewSkipped(`${source} exceeds the ${limit} byte limit.`);
        chunks.push(chunk);
      },
    }),
  );
  return Buffer.concat(chunks).toString("utf8");
}

export async function readFindings(workspace: string, file: string) {
  const root = await realpath(workspace);
  const reportPath = await realpath(path.resolve(root, file));
  const relative = path.relative(root, reportPath);
  if (relative === ".." || relative.startsWith(`..${path.sep}`) || path.isAbsolute(relative)) {
    throw new Error("The SARIF report must be inside the workspace.");
  }
  const info = await stat(reportPath);
  if (!info.isFile()) throw new Error("The SARIF report must be a regular file.");
  if (info.size > 4 * 1024 * 1024) throw new ReviewSkipped("The SARIF report exceeds 4 MiB.");
  const report = object(parseJson(await readFile(reportPath, "utf8"), "SARIF"));
  if (report.version !== "2.1.0" || !Array.isArray(report.runs)) throw new Error("Expected a SARIF 2.1.0 report.");
  const summary = summarizeSarifReport(report);
  const runs = items(report.runs).map((item) => {
    const run = object(item);
    const driver = object(object(run.tool).driver);
    const invocation = object(items(run.invocations)[0]);
    const findings = items(run.results).map((result) => {
      const finding = object(result);
      const location = object(object(items(finding.locations)[0]).physicalLocation);
      const line = object(location.region).startLine;
      const message = string(object(finding.message).text);
      if (!message) throw new Error("A SARIF result is missing its message.");
      return {
        rule: string(finding.ruleId),
        severity: string(finding.level),
        message,
        file: string(object(location.artifactLocation).uri),
        line: typeof line === "number" ? line : undefined,
      };
    });
    return {
      tool: string(driver.name),
      completed: typeof invocation.executionSuccessful === "boolean" ? invocation.executionSuccessful : undefined,
      findings,
    };
  });
  return { ...summary, runs };
}
