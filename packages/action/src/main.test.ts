import { createHash } from "node:crypto";
import path from "node:path";
import type { getExecOutput } from "@actions/exec";
import { afterEach, beforeEach, expect, it as test, vi } from "vitest";
import actionPackage from "../package.json" with { type: "json" };
import { cacheToolName, releaseBaseUrl, releaseTarget } from "./lib.js";

const mocks = vi.hoisted(() => ({
  /** This Action's own release, so the tests do not depend on the version being released. */
  actionVersion: "5.4.0",
  getExecOutput: vi.fn<typeof getExecOutput>(),
  checkResult: { exitCode: 0, stdout: "", stderr: "" },
  binaryVersion: "quality 1.0.0\n",
  inputs: new Map<string, string>(),
  changedOnly: false,
  enabled: new Set<string>(),
  readFile: vi.fn<(file: string, encoding?: string) => Promise<string | Buffer>>(),
  chmod: vi.fn<() => Promise<void>>(),
  mkdtemp: vi.fn<(prefix: string) => Promise<string>>(),
  rm: vi.fn<(directory: string, options: { recursive: boolean; force: boolean }) => Promise<void>>(),
  warning: vi.fn<(message: string) => void>(),
  setFailed: vi.fn<(message: string | Error) => void>(),
  setOutput: vi.fn<(name: string, value: unknown) => void>(),
  find: vi.fn<(tool: string, version: string, arch?: string) => string>(),
  downloadTool: vi.fn<(url: string) => Promise<string>>(),
  extractTar: vi.fn<(file: string) => Promise<string>>(),
  extractZip: vi.fn<(file: string) => Promise<string>>(),
  cacheFile: vi.fn<(source: string, target: string, tool: string, version: string, arch?: string) => Promise<string>>(),
}));

vi.mock("@actions/core", () => ({
  getInput: (name: string): string => {
    const inputs: Record<string, string> = {
      version: "v1.0.0",
      "working-directory": ".",
      "report-level": "warning",
      "fail-level": "warning",
      sarif: "quality.sarif",
    };
    return mocks.inputs.get(name) ?? inputs[name] ?? "";
  },
  getBooleanInput: (name: string): boolean =>
    name === "require-checks" || (name === "changed-only" && mocks.changedOnly) || mocks.enabled.has(name),
  info: vi.fn<(message: string) => void>(),
  warning: mocks.warning,
  setFailed: mocks.setFailed,
  setOutput: mocks.setOutput,
}));
vi.mock("@actions/exec", () => ({ getExecOutput: mocks.getExecOutput }));
vi.mock("../package.json", () => ({
  default: {
    get version(): string {
      return mocks.actionVersion;
    },
  },
}));
vi.mock("@actions/tool-cache", () => ({
  find: mocks.find,
  downloadTool: mocks.downloadTool,
  extractTar: mocks.extractTar,
  extractZip: mocks.extractZip,
  cacheFile: mocks.cacheFile,
}));
vi.mock("node:fs/promises", () => ({
  chmod: mocks.chmod,
  mkdtemp: mocks.mkdtemp,
  readFile: mocks.readFile,
  rm: mocks.rm,
}));

const tool = { driver: { name: "lint" } };
const finding = { message: { text: "example warning" } };
const sarif = (runs: unknown): string => JSON.stringify({ version: "2.1.0", runs });
const emptyReport = sarif([]);

/** Serves `files` by absolute path and fails like the file system for any other path. */
function serveFiles(files: Record<string, string | Buffer>): void {
  mocks.readFile.mockImplementation((file: string) => {
    const contents = files[file];
    if (contents !== undefined) return Promise.resolve(contents);
    return Promise.reject(Object.assign(new Error(`ENOENT: ${file}`), { code: "ENOENT" }));
  });
}

beforeEach(() => {
  vi.resetModules();
  vi.resetAllMocks();
  mocks.find.mockReturnValue("/cached-quality");
  mocks.actionVersion = "5.4.0";
  mocks.inputs.clear();
  mocks.changedOnly = false;
  mocks.enabled.clear();
  mocks.binaryVersion = "quality 1.0.0\n";
  mocks.checkResult = { exitCode: 0, stdout: "", stderr: "" };
  mocks.getExecOutput.mockImplementation(async (_binary, args) =>
    args?.[0] === "--version" ? { exitCode: 0, stdout: mocks.binaryVersion, stderr: "" } : mocks.checkResult,
  );
  mocks.mkdtemp.mockResolvedValue("/runner-temp/quality-action-unique");
  mocks.rm.mockResolvedValue();
  mocks.readFile.mockResolvedValue(emptyReport);
  vi.stubEnv("GITHUB_WORKSPACE", "/workspace");
  vi.stubEnv("GITHUB_BASE_REF", "");
  vi.stubEnv("GITHUB_ACTION_REPOSITORY", "acme/quality");
  vi.stubEnv("QUALITY_ACTION_REPOSITORY", "");
  vi.stubEnv("QUALITY_RELEASE_BASE_URL", "");
  vi.stubEnv("RUNNER_TEMP", "/runner-temp");
});

afterEach(() => {
  vi.unstubAllEnvs();
});

test.each([2, 127])("preserves an operational CLI failure (exit %i) without reading SARIF", async (exitCode) => {
  mocks.checkResult = {
    exitCode,
    stdout: "",
    stderr: "quality: invalid configuration\n",
  };
  mocks.readFile.mockRejectedValue(new Error("ENOENT: quality.sarif"));

  await import("./main.js");

  await vi.waitFor(() => {
    expect(mocks.setFailed).toHaveBeenCalledWith(
      `quality could not complete (exit ${exitCode}): quality: invalid configuration`,
    );
  });
  expect(mocks.readFile).not.toHaveBeenCalled();
  expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number));
  expect(mocks.setOutput).not.toHaveBeenCalledWith("sarif", expect.anything());
  expect(mocks.setOutput).not.toHaveBeenCalledWith("findings", expect.anything());
  expect(mocks.setOutput).not.toHaveBeenCalledWith("tools", expect.anything());
});

test.each([0, 1])("publishes SARIF outputs for a completed check (exit %i)", async (exitCode) => {
  mocks.checkResult = { exitCode, stdout: "", stderr: "" };
  mocks.readFile.mockResolvedValue(
    sarif([
      { tool, results: [{ message: { text: "Example diagnostic" } }] },
      { tool, results: [] },
    ]),
  );

  await import("./main.js");

  await vi.waitFor(() => {
    expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number));
  });
  expect(mocks.readFile).toHaveBeenCalledWith(path.resolve("/workspace", "quality.sarif"), "utf8");
  expect(mocks.setOutput).toHaveBeenCalledWith("sarif", path.resolve("/workspace", "quality.sarif"));
  expect(mocks.setOutput).toHaveBeenCalledWith("findings", 1);
  expect(mocks.setOutput).toHaveBeenCalledWith("tools", 2);
  if (exitCode === 1) {
    expect(mocks.setFailed).toHaveBeenCalledWith(
      "quality checks failed; inspect the reported diagnostics and tool failures",
    );
  } else {
    expect(mocks.setFailed).not.toHaveBeenCalled();
  }
});

test("never shares a tool-cache namespace between different release repositories or base URLs", async () => {
  mocks.readFile.mockResolvedValue(emptyReport);

  vi.stubEnv("GITHUB_ACTION_REPOSITORY", "acme/repo-a");
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  const toolNameForRepoA = mocks.find.mock.calls[0]?.[0];

  vi.resetModules();
  mocks.find.mockClear();
  mocks.setOutput.mockClear();
  vi.stubEnv("GITHUB_ACTION_REPOSITORY", "acme/repo-b");
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  const toolNameForRepoB = mocks.find.mock.calls[0]?.[0];

  vi.resetModules();
  mocks.find.mockClear();
  mocks.setOutput.mockClear();
  vi.stubEnv("GITHUB_ACTION_REPOSITORY", "acme/repo-a");
  vi.stubEnv("QUALITY_RELEASE_BASE_URL", "https://fixtures.example.com");
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  const toolNameForOverrideBaseUrl = mocks.find.mock.calls[0]?.[0];

  expect(toolNameForRepoA).toBe(cacheToolName(releaseBaseUrl("acme/repo-a", undefined)));
  expect(toolNameForRepoB).toBe(cacheToolName(releaseBaseUrl("acme/repo-b", undefined)));
  expect(toolNameForOverrideBaseUrl).toBe(cacheToolName("https://fixtures.example.com"));
  expect(new Set([toolNameForRepoA, toolNameForRepoB, toolNameForOverrideBaseUrl]).size).toBe(3);
});

function prepareDownload(checksumMatches = true): {
  target: string;
  binaryName: string;
  asset: string;
  extractedDirectory: string;
} {
  mocks.find.mockReturnValue("");
  const target = releaseTarget(process.platform, process.arch);
  const windows = process.platform === "win32";
  const binaryName = windows ? "quality.exe" : "quality";
  const archivePath = "/downloads/archive";
  const checksumPath = "/downloads/archive.sha256";
  const extractedDirectory = "/extracted";
  const archiveBytes = Buffer.from("fake quality release archive");
  const expectedChecksum = checksumMatches ? createHash("sha256").update(archiveBytes).digest("hex") : "0".repeat(64);
  const asset = `quality-${target}.${windows ? "zip" : "tar.gz"}`;
  const sarifPath = path.resolve("/workspace", "quality.sarif");

  mocks.downloadTool.mockImplementation((url: string) =>
    Promise.resolve(url.endsWith(".sha256") ? checksumPath : archivePath),
  );
  mocks.readFile.mockImplementation((file: string) =>
    Promise.resolve().then(() => {
      if (file === checksumPath) return `${expectedChecksum}  ${asset}\n`;
      if (file === archivePath) return archiveBytes;
      if (file === sarifPath) return emptyReport;
      throw new Error(`unexpected readFile(${file})`);
    }),
  );
  mocks.extractTar.mockResolvedValue(extractedDirectory);
  mocks.extractZip.mockResolvedValue(extractedDirectory);
  mocks.cacheFile.mockResolvedValue("/cached-after-install");
  return { target, binaryName, asset, extractedDirectory };
}

test("resolves the release repository before the cache lookup, and inserts under the same key it looked up", async () => {
  const { target, binaryName, extractedDirectory } = prepareDownload();

  await import("./main.js");

  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));

  const toolNameUsedToFind = mocks.find.mock.calls[0]?.[0];
  const toolNameUsedToCache = mocks.cacheFile.mock.calls[0]?.[2];
  expect(toolNameUsedToFind).toBe(cacheToolName(releaseBaseUrl("acme/quality", undefined)));
  expect(toolNameUsedToCache).toBe(toolNameUsedToFind);
  expect(mocks.cacheFile).toHaveBeenCalledWith(
    path.join(extractedDirectory, binaryName),
    binaryName,
    toolNameUsedToFind,
    "v1.0.0",
    target,
  );
  expect(mocks.getExecOutput).toHaveBeenNthCalledWith(1, path.join(extractedDirectory, binaryName), ["--version"], {
    silent: true,
    ignoreReturnCode: true,
  });
  expect(mocks.setFailed).not.toHaveBeenCalled();
});

test("defaults to the version bundled with the pinned Action when .quality-version is absent", async () => {
  mocks.inputs.set("version", "");
  mocks.inputs.set("version-file", ".quality-version");
  serveFiles({ [path.resolve("/workspace", "quality.sarif")]: emptyReport });
  mocks.binaryVersion = `quality ${actionPackage.version}\n`;
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  expect(mocks.readFile).toHaveBeenCalledWith(path.resolve("/workspace", ".quality-version"));
  expect(mocks.find).toHaveBeenCalledWith(
    expect.any(String),
    `v${actionPackage.version}`,
    releaseTarget(process.platform, process.arch),
  );
  expect(mocks.setFailed).not.toHaveBeenCalled();
});

test("installs the release that .quality-version names in the working directory", async () => {
  mocks.inputs.set("version", "");
  mocks.inputs.set("version-file", ".quality-version");
  mocks.inputs.set("working-directory", "packages/app");
  serveFiles({
    [path.resolve("/workspace", "packages/app", ".quality-version")]: Buffer.from(
      `${String.fromCodePoint(0xfeff)}5.0.1\r\n`,
    ),
    [path.resolve("/workspace", "packages/app", "quality.sarif")]: emptyReport,
  });
  mocks.binaryVersion = "quality 5.0.1\n";
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  expect(mocks.find).toHaveBeenCalledWith(expect.any(String), "v5.0.1", releaseTarget(process.platform, process.arch));
  expect(mocks.getExecOutput.mock.calls[1]?.[1]).toContain("--sarif");
  expect(mocks.setFailed).not.toHaveBeenCalled();
});

test.each([
  ["config/quality-pin", undefined, "config/quality-pin does not exist"],
  [".quality-version", "v5.0.0\n", ".quality-version must name one release without a v prefix"],
  [".quality-version", "5.0.18446744073709551616\n", "no larger than 18446744073709551615"],
])("refuses version file %s with %j before installation", async (versionFile, contents, message) => {
  mocks.inputs.set("version", "");
  mocks.inputs.set("version-file", versionFile);
  serveFiles(contents === undefined ? {} : { [path.resolve("/workspace", versionFile)]: Buffer.from(contents) });
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  expect(mocks.setFailed).toHaveBeenCalledWith(expect.stringContaining(message));
  expect(mocks.find).not.toHaveBeenCalled();
  expect(mocks.downloadTool).not.toHaveBeenCalled();
  expect(mocks.getExecOutput).not.toHaveBeenCalled();
});

test("refuses latest before installation", async () => {
  mocks.inputs.set("version", "latest");
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  expect(mocks.setFailed).toHaveBeenCalledWith(expect.stringContaining("no longer accepts latest"));
  expect(mocks.find).not.toHaveBeenCalled();
  expect(mocks.downloadTool).not.toHaveBeenCalled();
  expect(mocks.getExecOutput).not.toHaveBeenCalled();
});

test("passes the SARIF option that an explicitly requested release accepts, with a warning", async () => {
  mocks.inputs.set("version", "4.7.0");
  mocks.binaryVersion = "quality 4.7.0\n";
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  const args = mocks.getExecOutput.mock.calls[1]?.[1];
  expect(args).toEqual(expect.arrayContaining(["--report", path.resolve("/workspace", "quality.sarif")]));
  expect(args).not.toContain("--sarif");
  expect(mocks.warning).toHaveBeenCalledWith(expect.stringContaining("Quality 4.7.0 predates Quality 5"));
  expect(mocks.setFailed).not.toHaveBeenCalled();
});

test.each([
  ["version", "4.7.0"],
  ["version-file", "4.7.0\n"],
])("a Quality 6 Action refuses a %s pin before Quality 5 before installation", async (input, pin) => {
  mocks.actionVersion = "6.0.0";
  if (input === "version") {
    mocks.inputs.set("version", pin);
  } else {
    mocks.inputs.set("version", "");
    mocks.inputs.set("version-file", ".quality-version");
    serveFiles({ [path.resolve("/workspace", ".quality-version")]: Buffer.from(pin) });
  }
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  expect(mocks.setFailed).toHaveBeenCalledExactlyOnceWith(
    expect.stringContaining("Quality 4.7.0 predates Quality 5, which this Action (Quality 6.0.0) requires"),
  );
  expect(mocks.mkdtemp).not.toHaveBeenCalled();
  expect(mocks.find).not.toHaveBeenCalled();
  expect(mocks.downloadTool).not.toHaveBeenCalled();
  expect(mocks.getExecOutput).not.toHaveBeenCalled();
});

test.each(["5.4.0", "6.0.0"])("Action %s installs a Quality 5 pin without a warning", async (action) => {
  mocks.actionVersion = action;
  mocks.inputs.set("version", "5.0.0");
  mocks.binaryVersion = "quality 5.0.0\n";
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  expect(mocks.getExecOutput.mock.calls[1]?.[1]).toContain("--sarif");
  expect(mocks.warning).not.toHaveBeenCalled();
  expect(mocks.setFailed).not.toHaveBeenCalled();
});

test.each(["v2", "../other", "--dry-run"])("rejects invalid version %s before installation", async (version) => {
  mocks.inputs.set("version", version);
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  expect(mocks.setFailed).toHaveBeenCalledWith(expect.stringContaining("exact semantic version"));
  expect(mocks.find).not.toHaveBeenCalled();
  expect(mocks.downloadTool).not.toHaveBeenCalled();
  expect(mocks.getExecOutput).not.toHaveBeenCalled();
});

test("never aliases distinct release build metadata through the tool cache", async () => {
  for (const version of ["2.0.0+build.one", "2.0.0+build.two"]) {
    vi.resetModules();
    mocks.setOutput.mockClear();
    const { asset } = prepareDownload();
    mocks.find.mockReturnValue("/cached-other-build");
    mocks.inputs.set("version", version);
    mocks.binaryVersion = `quality ${version}\n`;
    await import("./main.js");
    await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
    expect(mocks.downloadTool).toHaveBeenCalledWith(
      `https://github.com/acme/quality/releases/download/v${version}/${asset}`,
    );
    expect(mocks.find).not.toHaveBeenCalled();
    expect(mocks.cacheFile).not.toHaveBeenCalled();
    expect(mocks.setFailed).not.toHaveBeenCalled();
  }
});

test.each(["cache", "download"])("rejects a mismatched %s binary before running checks", async (source) => {
  if (source === "download") prepareDownload();
  mocks.binaryVersion = "quality 9.0.0\n";
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  expect(mocks.setFailed).toHaveBeenCalledWith("installed quality version 9.0.0 does not match requested v1.0.0");
  expect(mocks.getExecOutput).toHaveBeenCalledTimes(1);
  expect(mocks.getExecOutput.mock.calls[0]?.[1]).toEqual(["--version"]);
  expect(mocks.cacheFile).not.toHaveBeenCalled();
});

test("rejects a checksum mismatch before extracting or executing a download", async () => {
  prepareDownload(false);
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  expect(mocks.setFailed).toHaveBeenCalledWith(expect.stringContaining("checksum mismatch"));
  expect(mocks.extractTar).not.toHaveBeenCalled();
  expect(mocks.extractZip).not.toHaveBeenCalled();
  expect(mocks.getExecOutput).not.toHaveBeenCalled();
  expect(mocks.cacheFile).not.toHaveBeenCalled();
});

test("rejects option-like base values before running checks", async () => {
  mocks.inputs.set("base", "--dry-run");
  mocks.changedOnly = true;
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  expect(mocks.setFailed).toHaveBeenCalledWith(expect.stringContaining("base must be a Git revision"));
  expect(mocks.getExecOutput).not.toHaveBeenCalled();
});

test.each([0, 1])("reports accurate counts with public SARIF disabled (exit %i)", async (exitCode) => {
  mocks.inputs.set("sarif", "");
  mocks.inputs.set("version", "5.0.0");
  mocks.binaryVersion = "quality 5.0.0\n";
  mocks.checkResult.exitCode = exitCode;
  mocks.readFile.mockResolvedValue(
    sarif([
      { tool, results: [finding], properties: { qualityExecuted: false } },
      { tool, results: [finding], properties: { qualityExecuted: true } },
    ]),
  );
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  const temporaryReport = path.join("/runner-temp/quality-action-unique", "quality.sarif");
  expect(mocks.mkdtemp).toHaveBeenCalledWith(path.join("/runner-temp", "quality-action-"));
  expect(mocks.readFile).toHaveBeenCalledWith(temporaryReport, "utf8");
  expect(mocks.getExecOutput.mock.calls[1]?.[1]).toEqual(expect.arrayContaining(["--sarif", temporaryReport]));
  expect(mocks.setOutput).toHaveBeenCalledWith("findings", 2);
  expect(mocks.setOutput).toHaveBeenCalledWith("tools", 1);
  expect(mocks.setOutput).not.toHaveBeenCalledWith("sarif", expect.anything());
  expect(mocks.rm).toHaveBeenCalledWith("/runner-temp/quality-action-unique", { recursive: true, force: true });
});

test.each(['{"version":"2.1.0","runs":"invalid"}', '{"version":"2.1.0"}', "{}", "not json"])(
  "cleans its private report and reports duration after malformed report %s",
  async (report) => {
    mocks.inputs.set("sarif", "");
    mocks.readFile.mockResolvedValue(report);
    await import("./main.js");
    await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
    expect(mocks.setFailed).toHaveBeenCalledWith(expect.stringContaining("SARIF report is malformed"));
    expect(mocks.setOutput).not.toHaveBeenCalledWith("findings", expect.anything());
    expect(mocks.rm).toHaveBeenCalledWith("/runner-temp/quality-action-unique", { recursive: true, force: true });
  },
);

test("preserves the original failure if temporary report cleanup also fails", async () => {
  mocks.inputs.set("sarif", "");
  mocks.getExecOutput.mockRejectedValue(new Error("binary cannot start"));
  mocks.rm.mockRejectedValue(new Error("cleanup failed"));
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  expect(mocks.setFailed).toHaveBeenCalledExactlyOnceWith("binary cannot start");
  expect(mocks.warning).toHaveBeenCalledWith(expect.stringContaining("temporary quality report"));
});

test("leaves the result cache to the repository configuration by default", async () => {
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  expect(mocks.getExecOutput).toHaveBeenCalledTimes(2);
  const [, args, options] = mocks.getExecOutput.mock.calls[1] ?? [];
  expect(args).not.toContain("--no-cache");
  expect(options?.env?.QUALITY_CACHE_DIR).toBeUndefined();
  expect(mocks.setOutput).not.toHaveBeenCalledWith("cache-directory", expect.anything());
});

test("points the CLI at the requested cache directory and reports its absolute path", async () => {
  mocks.inputs.set("working-directory", "packages/app");
  mocks.inputs.set("cache-directory", ".cache/quality");
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  const directory = path.resolve("/workspace", "packages/app", ".cache/quality");
  expect(mocks.getExecOutput.mock.calls[1]?.[2]?.env?.QUALITY_CACHE_DIR).toBe(directory);
  expect(mocks.setOutput).toHaveBeenCalledWith("cache-directory", directory);
});

test("disables the result cache only on request", async () => {
  mocks.enabled.add("no-cache");
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  expect(mocks.getExecOutput.mock.calls[1]?.[1]).toContain("--no-cache");
});

test.each([0, 1])("prunes the result cache after checking (check exit %i)", async (exitCode) => {
  mocks.enabled.add("prune-cache");
  mocks.inputs.set("cache-directory", ".quality/cache");
  mocks.checkResult.exitCode = exitCode;
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  expect(mocks.getExecOutput).toHaveBeenCalledTimes(3);
  const [, args, options] = mocks.getExecOutput.mock.calls[2] ?? [];
  expect(args).toEqual(["cache", "prune"]);
  expect(options?.env?.QUALITY_CACHE_DIR).toBe(path.resolve("/workspace", ".quality/cache"));
  expect(options?.ignoreReturnCode).toBe(true);
});

test("warns without failing when an older CLI cannot prune", async () => {
  mocks.enabled.add("prune-cache");
  mocks.getExecOutput.mockImplementation((_binary, args) => {
    if (args?.[0] === "--version") return Promise.resolve({ exitCode: 0, stdout: mocks.binaryVersion, stderr: "" });
    if (args?.[0] === "cache") return Promise.resolve({ exitCode: 2, stdout: "", stderr: "unrecognized subcommand" });
    return Promise.resolve(mocks.checkResult);
  });
  await import("./main.js");
  await vi.waitFor(() => expect(mocks.setOutput).toHaveBeenCalledWith("duration-ms", expect.any(Number)));
  expect(mocks.warning).toHaveBeenCalledWith(expect.stringContaining("Could not prune"));
  expect(mocks.setFailed).not.toHaveBeenCalled();
  expect(mocks.setOutput).toHaveBeenCalledWith("findings", 0);
});
