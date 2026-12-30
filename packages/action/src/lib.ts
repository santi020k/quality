import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import path from "node:path";

export type Platform =
  | "aarch64-apple-darwin"
  | "aarch64-unknown-linux-gnu"
  | "x86_64-apple-darwin"
  | "x86_64-pc-windows-msvc"
  | "x86_64-unknown-linux-gnu";

const numericIdentifier = "(?:0|[1-9][0-9]*)";
const prereleaseIdentifier = `(?:${numericIdentifier}|[0-9A-Za-z-]*[A-Za-z-][0-9A-Za-z-]*)`;
const semanticVersion = new RegExp(
  `^${numericIdentifier}\\.${numericIdentifier}\\.${numericIdentifier}` +
    `(?:-${prereleaseIdentifier}(?:\\.${prereleaseIdentifier})*)?` +
    "(?:\\+[0-9A-Za-z-]+(?:\\.[0-9A-Za-z-]+)*)?$(?![\\s\\S])",
  "u",
);

const u64Max = 18446744073709551615n;

/** The file the root Action reads when neither input names another release. */
export const defaultVersionFile = ".quality-version";

/**
 * The characters Rust's `str::trim` removes: Unicode `White_Space`. JavaScript's own `trim`
 * differs by keeping U+0085 and removing U+FEFF, so it would accept pins the CLI refuses.
 */
const leadingWhitespace = /^\p{White_Space}+/u;
const trailingWhitespace = /\p{White_Space}+$/u;

type VersionProblem = "format" | "range";

/** Why a version without a `v` prefix is not one exact Quality release, if it is not. */
function versionProblem(version: string): VersionProblem | undefined {
  if (!semanticVersion.test(version)) return "format";
  // The CLI parses major, minor and patch as unsigned 64-bit integers.
  const core = version.split(/[-+]/u, 1)[0] ?? "";
  return core.split(".").every((number) => BigInt(number) <= u64Max) ? undefined : "range";
}

function versionError(subject: string, problem: VersionProblem, expectation: string): Error {
  const reason =
    problem === "range" ? `with major, minor and patch numbers no larger than ${u64Max.toString()}` : expectation;
  return new Error(`${subject} must name one release ${reason}, such as 5.0.0 or 5.0.0-rc.1`);
}

/**
 * Validates the `version` input: one exact release, which may keep one leading `v`. Returns the
 * release tag. Quality 5 removed `latest`, because a moving release cannot be reproduced.
 */
export function explicitReleaseVersion(input: string): string {
  if (input === "latest") {
    throw new Error(
      "version no longer accepts latest; name one exact release, such as 5.0.0, or remove the input to read .quality-version",
    );
  }
  const version = input.startsWith("v") ? input.slice(1) : input;
  const problem = versionProblem(version);
  if (problem) throw versionError("version", problem, "as an exact semantic version without leading zeros");
  return `v${version}`;
}

/**
 * Reads a version file the way the CLI reads `.quality-version`: the bytes must be UTF-8, one
 * leading byte order mark is removed, Rust's whitespace is trimmed from both ends, and the rest
 * must be one release without a `v` prefix whose core numbers fit in 64 bits. Returns the tag.
 */
export function versionFromFile(bytes: Uint8Array, shown: string): string {
  let text: string;
  try {
    text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch (error) {
    throw new Error(`${shown} is not UTF-8 text; write only the release, such as 5.0.0`, { cause: error });
  }
  const version = (text.startsWith("\uFEFF") ? text.slice(1) : text)
    .replace(leadingWhitespace, "")
    .replace(trailingWhitespace, "");
  if (!version) throw new Error(`${shown} is empty; write a version such as 5.0.0`);
  const problem = versionProblem(version);
  if (problem) throw versionError(shown, problem, "without a v prefix or leading zeros");
  return `v${version}`;
}

export interface ReleaseVersionInputs {
  /** The `version` input. */
  version: string;
  /** The `version-file` input, relative to the working directory. */
  versionFile: string;
  /** The absolute working directory. */
  workingDirectory: string;
  /** This Action's own release, used only when the default version file is absent. */
  actionVersion: string;
}

/**
 * Chooses the release tag the root Action installs: an explicit `version`, else the version file
 * relative to the working directory, else this Action's release. The last applies only when the
 * default `.quality-version` is absent; a version file the workflow names must exist.
 *
 * `read` returns the file's bytes, or `undefined` when it does not exist.
 */
export async function resolveReleaseVersion(
  inputs: ReleaseVersionInputs,
  read: (file: string) => Promise<Uint8Array | undefined>,
): Promise<string> {
  if (inputs.version) return explicitReleaseVersion(inputs.version);
  const versionFile = inputs.versionFile || defaultVersionFile;
  const bytes = await read(path.resolve(inputs.workingDirectory, versionFile));
  if (bytes) return versionFromFile(bytes, versionFile);
  if (versionFile !== defaultVersionFile) {
    throw new Error(
      `${versionFile} does not exist; create it with the release, such as 5.0.0, or set the version input`,
    );
  }
  const problem = versionProblem(inputs.actionVersion);
  if (problem) throw new Error("this Action's own release version is not an exact release");
  return `v${inputs.actionVersion}`;
}

export function verifyBinaryVersion(stdout: string, requested: string): string {
  const version = stdout.trim().match(/^quality ([^\s]+)$/u)?.[1];
  if (!version || !semanticVersion.test(version)) {
    throw new Error("installed quality binary did not report a valid version");
  }
  if (requested !== `v${version}`) {
    throw new Error(`installed quality version ${version} does not match requested ${requested}`);
  }
  return version;
}

/**
 * The `check` option that writes SARIF for a release tag. Quality 5 renamed `--report` to
 * `--sarif`; an explicitly requested older release still receives the option it knows.
 */
export function sarifOption(tag: string): "--report" | "--sarif" {
  const major = releaseMajor(tag);
  return major !== undefined && major < 5n ? "--report" : "--sarif";
}

function releaseMajor(version: string): bigint | undefined {
  const major = /^v?(0|[1-9][0-9]*)\./u.exec(version)?.[1];
  return major === undefined ? undefined : BigInt(major);
}

/**
 * Checks a release tag that predates Quality 5 against this Action's own release. Quality 5
 * Actions still install it and return a deprecation warning; Quality 6 and later Actions refuse
 * it, so the workflow fails before anything is downloaded. Returns the warning, if any.
 */
export function legacyReleaseWarning(tag: string, actionVersion: string): string | undefined {
  const major = releaseMajor(tag);
  if (major === undefined || major >= 5n) return undefined;
  const actionMajor = releaseMajor(actionVersion);
  if (actionMajor === undefined) throw new Error("this Action's own release version is not an exact release");
  const release = tag.slice(1);
  if (actionMajor >= 6n) {
    throw new Error(
      `Quality ${release} predates Quality 5, which this Action (Quality ${actionVersion}) requires; ` +
        "set version or .quality-version to a Quality 5 or later release, or keep the Action at santi020k/quality@v5 until you upgrade",
    );
  }
  return (
    `Quality ${release} predates Quality 5; Quality 6 Actions refuse it. ` +
    "Set version or .quality-version to a Quality 5 or later release before moving the Action to v6"
  );
}

export function releaseRepository(
  actionRepository: string | undefined,
  fallbackRepository: string | undefined,
): string {
  const repository = actionRepository ? actionRepository : fallbackRepository;
  if (!repository) throw new Error("release repository is unavailable");
  return repository;
}

export function releaseBaseUrl(repository: string, override: string | undefined): string {
  return (override ? override : `https://github.com/${repository}`).replace(/\/+$/u, "");
}

export function releaseTarget(platform: NodeJS.Platform, arch: string): Platform {
  if (platform === "darwin" && arch === "arm64") return "aarch64-apple-darwin";
  if (platform === "darwin" && arch === "x64") return "x86_64-apple-darwin";
  if (platform === "linux" && arch === "x64") return "x86_64-unknown-linux-gnu";
  if (platform === "linux" && arch === "arm64") return "aarch64-unknown-linux-gnu";
  if (platform === "win32" && arch === "x64") return "x86_64-pc-windows-msvc";
  throw new Error(`quality does not publish a prebuilt binary for ${platform}/${arch}`);
}

export function checksumFromFile(contents: string, asset: string): string {
  const escaped = asset.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = contents.match(new RegExp(`^([a-fA-F0-9]{64})\\s+[*]?${escaped}$`, "m"));
  if (!match?.[1]) throw new Error(`checksum file does not contain an entry for ${asset}`);
  return match[1].toLowerCase();
}

export async function sha256(file: string): Promise<string> {
  const bytes = await readFile(file);
  return createHash("sha256").update(bytes).digest("hex");
}

/**
 * Tool-cache lookups and insertions are keyed only by tool name, version,
 * and arch, with no notion of which release repository or base URL the
 * binary came from. Two distinct repositories (or a fork publishing a
 * fixture server override) can therefore publish the same version string
 * and silently reuse each other's cached binary. Hashing the fully
 * resolved base URL into the tool name gives each source its own
 * namespace while staying a fixed-length, path-safe cache key.
 */
export function cacheToolName(resolvedBaseUrl: string): string {
  return `quality-${createHash("sha256").update(resolvedBaseUrl).digest("hex")}`;
}

export function checkArguments(inputs: {
  base: string;
  changedOnly: boolean;
  reportLevel: string;
  failLevel: string;
  sarif: string;
  failFast?: boolean;
  requireChecks: boolean;
  jobs: string;
  timeoutSeconds: string;
  maxOutputBytes: string;
  strict?: boolean;
  jobBudget?: string;
  noCache?: boolean;
  /** The SARIF option the installed release accepts; `--sarif` unless it predates Quality 5. */
  sarifFlag?: "--report" | "--sarif";
}): string[] {
  const args = ["check", "--format", "github"];
  if (inputs.strict) args.push("--strict");
  else args.push("--report-level", inputs.reportLevel, "--fail-level", inputs.failLevel);
  if (inputs.jobBudget) args.push("--job-budget", inputs.jobBudget);
  if (inputs.requireChecks) args.push("--require-checks");
  if (inputs.failFast) args.push("--fail-fast");
  if (inputs.jobs) args.push("--jobs", inputs.jobs);
  if (inputs.timeoutSeconds) args.push("--timeout-seconds", inputs.timeoutSeconds);
  if (inputs.maxOutputBytes) args.push("--max-output-bytes", inputs.maxOutputBytes);
  if (inputs.sarif) args.push(inputs.sarifFlag ?? "--sarif", inputs.sarif);
  // Only passed on request, so releases that predate the cache keep working.
  if (inputs.noCache) args.push("--no-cache");
  if (inputs.changedOnly && inputs.base) {
    if (
      inputs.base.startsWith("-") ||
      Array.from(inputs.base).some((character) => {
        const code = character.charCodeAt(0);
        return code < 32 || code === 127;
      })
    ) {
      throw new Error("base must be a Git revision, not a command-line option or control character");
    }
    args.push(`--changed=${inputs.base}`);
  }
  return args;
}

export function actionFailureMessage(exitCode: number, stderr: string): string {
  if (exitCode === 1) return "quality checks failed; inspect the reported diagnostics and tool failures";
  const detail = stderr
    .split(/\r?\n/u)
    .map((line) => line.trim())
    .find((line) => line.length > 0);
  return detail
    ? `quality could not complete (exit ${exitCode}): ${detail}`
    : `quality could not complete (exit ${exitCode})`;
}

export function resolveProjectPath(workspace: string, requested: string): string {
  return path.resolve(workspace, requested);
}

export interface SarifReportSummary {
  tools: number;
  findings: number;
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isUnknownArray(value: unknown): value is readonly unknown[] {
  return Array.isArray(value);
}

function malformedReportError(detail: string): Error {
  return new Error(`quality SARIF report is malformed: ${detail}`);
}

/** Parses the SARIF text the CLI wrote, reporting invalid JSON as a malformed report. */
export function parseSarifReport(text: string): unknown {
  try {
    const report: unknown = JSON.parse(text);
    return report;
  } catch (error) {
    throw new Error("quality SARIF report is malformed: not valid JSON", { cause: error });
  }
}

/**
 * Every Quality release writes a SARIF 2.1.0 log with a `runs` array, even
 * when no check ran, so a log without one is malformed rather than empty.
 *
 * A `quality` CLI from before the `qualityExecuted` marker existed omits
 * that property, so its runs always count toward `tools`. Only an
 * explicit `qualityExecuted: false` (a tool whose process never started)
 * excludes a run from that count; its diagnostics still count toward
 * `findings`, since a required missing tool must stay visible.
 */
export function summarizeSarifReport(report: unknown): SarifReportSummary {
  if (!isRecord(report)) {
    throw malformedReportError("top-level value is not an object");
  }
  if (report["version"] !== "2.1.0") {
    throw malformedReportError('"version" is not "2.1.0"');
  }
  const runs = report["runs"];
  if (runs === undefined) {
    throw malformedReportError('"runs" is missing');
  }
  if (!isUnknownArray(runs)) {
    throw malformedReportError('"runs" is not an array');
  }

  let tools = 0;
  let findings = 0;
  for (const [index, run] of runs.entries()) {
    if (!isRecord(run)) {
      throw malformedReportError(`runs[${index}] is not an object`);
    }
    const tool = run["tool"];
    const driver = isRecord(tool) ? tool["driver"] : undefined;
    if (!isRecord(driver) || typeof driver["name"] !== "string" || !driver["name"].trim()) {
      throw malformedReportError(`runs[${index}].tool.driver.name is missing or empty`);
    }
    const results = run["results"];
    if (results !== undefined) {
      if (!isUnknownArray(results)) {
        throw malformedReportError(`runs[${index}].results is not an array`);
      }
      for (const [position, result] of results.entries()) {
        if (!isRecord(result)) {
          throw malformedReportError(`runs[${index}].results[${position}] is not an object`);
        }
        const message = result["message"];
        if (!isRecord(message) || (typeof message["text"] !== "string" && typeof message["id"] !== "string")) {
          throw malformedReportError(`runs[${index}].results[${position}] needs a message`);
        }
      }
      findings += results.length;
    }
    if (runQualityExecuted(run, index) !== false) tools += 1;
  }
  return { tools, findings };
}

function runQualityExecuted(run: Record<string, unknown>, index: number): boolean | undefined {
  const properties = run["properties"];
  if (properties === undefined) return undefined;
  if (!isRecord(properties)) {
    throw malformedReportError(`runs[${index}].properties is not an object`);
  }
  const executed = properties["qualityExecuted"];
  if (executed === undefined) return undefined;
  if (typeof executed !== "boolean") {
    throw malformedReportError(`runs[${index}].properties.qualityExecuted is not a boolean`);
  }
  return executed;
}
