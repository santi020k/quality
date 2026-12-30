import path from "node:path";
import { describe, expect, it, it as test } from "vitest";
import {
  actionFailureMessage,
  cacheToolName,
  checkArguments,
  checksumFromFile,
  explicitReleaseVersion,
  legacyReleaseWarning,
  parseSarifReport,
  releaseBaseUrl,
  releaseRepository,
  releaseTarget,
  resolveReleaseVersion,
  sarifOption,
  summarizeSarifReport,
  verifyBinaryVersion,
  versionFromFile,
} from "./lib.js";

const max = "18446744073709551615";
const bytes = (text: string): Uint8Array => new TextEncoder().encode(text);
// Code points keep invisible characters reviewable in the source.
const bom = String.fromCodePoint(0xfeff);
// Rust's trim removes Unicode White_Space, including U+0085, which JavaScript's trim keeps.
const leadingSpace = String.fromCodePoint(0x20, 0x09, 0x0b, 0x0c, 0x85, 0xa0);
const trailingSpace = String.fromCodePoint(0x1680, 0x2000, 0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000, 0x0a);

describe("explicitReleaseVersion", () => {
  it.each(["2.0.0", "v2.0.0", "2.0.0-rc.1+build.123", `v${max}.0.0`, "5.0.0-rc.99999999999999999999"])(
    "accepts an exact version %s",
    (version) => {
      expect(explicitReleaseVersion(version)).toBe(version.startsWith("v") ? version : `v${version}`);
    },
  );

  it("refuses latest with migration guidance", () => {
    expect(() => explicitReleaseVersion("latest")).toThrow("no longer accepts latest");
  });

  it.each([
    "v2",
    "main",
    "v2.0",
    "^2.0.0",
    "../v2.0.0",
    "--version",
    "1.02.3",
    "1.2.3-01",
    "1.2.3\n",
    " 1.2.3",
    "vv1.2.3",
    "V1.2.3",
    "1.2.3/other",
  ])("rejects unsupported version %j", (version) =>
    expect(() => explicitReleaseVersion(version)).toThrow("exact semantic version"),
  );

  it("rejects core numbers beyond 64 bits", () => {
    expect(() => explicitReleaseVersion("v18446744073709551616.0.0")).toThrow(`no larger than ${max}`);
    expect(() => explicitReleaseVersion("5.0.99999999999999999999")).toThrow(`no larger than ${max}`);
  });
});

describe("versionFromFile", () => {
  it.each([
    ["4.2.0", "v4.2.0"],
    [`${bom}2.0.0\r\n`, "v2.0.0"],
    ["1.3.0-beta.1+build.01\n", "v1.3.0-beta.1+build.01"],
    // Rust's trim removes Unicode whitespace from both ends.
    [`${leadingSpace}5.0.0${trailingSpace}`, "v5.0.0"],
    [`${max}.${max}.${max}`, `v${max}.${max}.${max}`],
  ])("reads %j like the CLI", (text, tag) => {
    expect(versionFromFile(bytes(text), ".quality-version")).toBe(tag);
  });

  it.each([
    ["v5.0.0", "without a v prefix"],
    ["V5.0.0", "without a v prefix"],
    ["04.0.0", "without a v prefix"],
    ["5.0.0-rc.01", "without a v prefix"],
    ["5.0", "without a v prefix"],
    ["5.0.0 5.0.1\n", "without a v prefix"],
    [`${bom}${bom}5.0.0`, "without a v prefix"],
    // Neither is whitespace to Rust, although JavaScript's trim removes U+FEFF.
    [`5.0.0${String.fromCodePoint(0x200b)}`, "without a v prefix"],
    [`5.0.0${bom}`, "without a v prefix"],
    ["5.0.0\0", "without a v prefix"],
    ["4.18446744073709551616.0", `no larger than ${max}`],
    ["", "is empty"],
    [" \n", "is empty"],
    [bom, "is empty"],
  ])("refuses %j", (text, reason) => {
    expect(() => versionFromFile(bytes(text), ".quality-version")).toThrow(reason);
  });

  it("refuses bytes that are not UTF-8", () => {
    expect(() => versionFromFile(new Uint8Array([0x35, 0x2e, 0x30, 0x2e, 0x30, 0xff]), "pin")).toThrow(
      "pin is not UTF-8 text",
    );
  });
});

describe("resolveReleaseVersion", () => {
  const inputs = {
    version: "",
    versionFile: ".quality-version",
    workingDirectory: "/work/app",
    actionVersion: "5.1.0",
  };

  it("prefers the explicit version without reading the file", async () => {
    const read = (): Promise<Uint8Array | undefined> => Promise.reject(new Error("unexpected read"));
    await expect(resolveReleaseVersion({ ...inputs, version: "v5.0.1" }, read)).resolves.toBe("v5.0.1");
  });

  it("reads the version file relative to the working directory", async () => {
    // Resolved by the platform, so Windows reads `<drive>:\work\app\config\pin`.
    const pin = path.resolve("/work/app", "config", "pin");
    const read = (file: string): Promise<Uint8Array | undefined> =>
      Promise.resolve(file === pin ? bytes("5.0.2\n") : undefined);
    await expect(resolveReleaseVersion({ ...inputs, versionFile: "config/pin" }, read)).resolves.toBe("v5.0.2");
  });

  it("uses the Action release only when the default file is absent", async () => {
    const absent = (): Promise<Uint8Array | undefined> => Promise.resolve(undefined);
    await expect(resolveReleaseVersion(inputs, absent)).resolves.toBe("v5.1.0");
    await expect(resolveReleaseVersion({ ...inputs, versionFile: "" }, absent)).resolves.toBe("v5.1.0");
    await expect(resolveReleaseVersion({ ...inputs, versionFile: "config/pin" }, absent)).rejects.toThrow(
      "config/pin does not exist",
    );
  });

  it("refuses an invalid default file instead of falling back", async () => {
    const read = (): Promise<Uint8Array | undefined> => Promise.resolve(bytes("v5.0.0\n"));
    await expect(resolveReleaseVersion(inputs, read)).rejects.toThrow(".quality-version must name one release");
  });

  it("refuses latest even when a version file exists", async () => {
    const read = (): Promise<Uint8Array | undefined> => Promise.resolve(bytes("5.0.0\n"));
    await expect(resolveReleaseVersion({ ...inputs, version: "latest" }, read)).rejects.toThrow("latest");
  });
});

describe("verifyBinaryVersion", () => {
  it("checks exact binaries", () => {
    expect(verifyBinaryVersion("quality 2.0.0\n", "v2.0.0")).toBe("2.0.0");
    expect(verifyBinaryVersion("quality 3.0.1-rc.1+build.123\r\n", "v3.0.1-rc.1+build.123")).toBe(
      "3.0.1-rc.1+build.123",
    );
  });

  it("rejects mismatched and malformed binary versions", () => {
    expect(() => verifyBinaryVersion("quality 1.9.0", "v2.0.0")).toThrow("does not match requested");
    expect(() => verifyBinaryVersion("quality 2.0.0", "latest")).toThrow("does not match requested");
    expect(() => verifyBinaryVersion("another 2.0.0", "v2.0.0")).toThrow("did not report a valid version");
    expect(() => verifyBinaryVersion("quality 2.0.0\nextra", "v2.0.0")).toThrow("did not report a valid version");
  });
});

test("passes --sarif to Quality 5 and --report to an explicitly requested older release", () => {
  expect(sarifOption("v5.0.0")).toBe("--sarif");
  expect(sarifOption("v5.0.0-rc.1")).toBe("--sarif");
  expect(sarifOption(`v${max}.0.0`)).toBe("--sarif");
  expect(sarifOption("v4.9.9")).toBe("--report");
  expect(sarifOption("v0.1.0")).toBe("--report");
});

describe("legacyReleaseWarning", () => {
  it.each(["5.4.0", "5.0.0-rc.1", "6.0.0", "7.1.0"])("accepts Quality 5 and later under Action %s", (action) => {
    for (const tag of ["v5.0.0", "v5.0.0-rc.1", "v6.0.0", `v${max}.0.0`]) {
      expect(legacyReleaseWarning(tag, action)).toBeUndefined();
    }
  });

  it.each(["5.0.0", "5.4.0", "5.99.0-rc.1"])("warns about a release before Quality 5 under Action %s", (action) => {
    for (const tag of ["v4.9.9", "v0.1.0", "v4.3.0-rc.1+build.1"]) {
      expect(legacyReleaseWarning(tag, action)).toMatch(/^Quality .+ predates Quality 5; Quality 6 Actions refuse it/u);
    }
  });

  it.each(["6.0.0", "6.0.0-rc.1", "7.2.1"])("refuses a release before Quality 5 under Action %s", (action) => {
    expect(() => legacyReleaseWarning("v4.9.9", action)).toThrow(
      `Quality 4.9.9 predates Quality 5, which this Action (Quality ${action}) requires`,
    );
    expect(() => legacyReleaseWarning("v4.9.9", action)).toThrow("santi020k/quality@v5");
  });
});

test("uses GitHub releases by default and normalizes a release base override", () => {
  expect(releaseBaseUrl("acme/quality", undefined)).toBe("https://github.com/acme/quality");
  expect(releaseBaseUrl("acme/quality", "http://127.0.0.1:8080///")).toBe("http://127.0.0.1:8080");
});

describe("releaseTarget", () => {
  it("maps supported runners", () => {
    expect(releaseTarget("darwin", "arm64")).toBe("aarch64-apple-darwin");
    expect(releaseTarget("linux", "x64")).toBe("x86_64-unknown-linux-gnu");
    expect(releaseTarget("linux", "arm64")).toBe("aarch64-unknown-linux-gnu");
    expect(releaseTarget("win32", "x64")).toBe("x86_64-pc-windows-msvc");
  });

  it("rejects unsupported runners", () => {
    expect(() => releaseTarget("freebsd", "x64")).toThrow("does not publish");
  });
});

describe("releaseRepository", () => {
  it("prefers the Action repository and supports local workflow checks", () => {
    expect(releaseRepository("owner/action", "owner/workflow")).toBe("owner/action");
    expect(releaseRepository(undefined, "owner/workflow")).toBe("owner/workflow");
  });

  it("rejects missing repository context", () => {
    expect(() => releaseRepository(undefined, undefined)).toThrow("repository is unavailable");
  });
});

test("extracts the checksum for the requested asset", () => {
  const hash = "a".repeat(64);
  expect(checksumFromFile(`${hash}  quality-linux.tar.gz\n`, "quality-linux.tar.gz")).toBe(hash);
});

test("builds a changed-file check without shell interpolation", () => {
  expect(
    checkArguments({
      base: "origin/main",
      changedOnly: true,
      reportLevel: "warning",
      failLevel: "error",
      sarif: "/tmp/quality.sarif",
      requireChecks: true,
      failFast: true,
      jobs: "2",
      timeoutSeconds: "30",
      maxOutputBytes: "4096",
    }),
  ).toEqual([
    "check",
    "--format",
    "github",
    "--report-level",
    "warning",
    "--fail-level",
    "error",
    "--require-checks",
    "--fail-fast",
    "--jobs",
    "2",
    "--timeout-seconds",
    "30",
    "--max-output-bytes",
    "4096",
    "--sarif",
    "/tmp/quality.sarif",
    "--changed=origin/main",
  ]);
});

test("keeps the older SARIF option for a release that predates Quality 5", () => {
  const inputs = {
    base: "",
    changedOnly: false,
    reportLevel: "warning",
    failLevel: "warning",
    sarif: "/tmp/quality.sarif",
    requireChecks: false,
    jobs: "",
    timeoutSeconds: "",
    maxOutputBytes: "",
  };
  const legacy = checkArguments({ ...inputs, sarifFlag: "--report" });
  expect(legacy.slice(-2)).toEqual(["--report", "/tmp/quality.sarif"]);
  expect(legacy).not.toContain("--sarif");
  expect(checkArguments({ ...inputs, sarif: "" })).not.toContain("--sarif");
});

test("distinguishes unsuccessful checks from operational CLI failures", () => {
  expect(actionFailureMessage(1, "")).toContain("checks failed");
  expect(actionFailureMessage(2, "quality: invalid configuration\n")).toBe(
    "quality could not complete (exit 2): quality: invalid configuration",
  );
});

test("rejects option-like base inputs without restricting Git revision expressions", () => {
  const inputs = {
    base: "--dry-run",
    changedOnly: true,
    reportLevel: "warning",
    failLevel: "error",
    sarif: "",
    requireChecks: false,
    jobs: "",
    timeoutSeconds: "",
    maxOutputBytes: "",
  };
  expect(() => checkArguments(inputs)).toThrow("base must be a Git revision");
  expect(() => checkArguments({ ...inputs, base: "HEAD\n--dry-run" })).toThrow("base must be a Git revision");
  for (const base of ["HEAD~1", "origin/main^{commit}", "HEAD@{1}"]) {
    expect(checkArguments({ ...inputs, base })).toContain(`--changed=${base}`);
  }
});

describe("cacheToolName", () => {
  it("is deterministic, fixed-length, and path-safe", () => {
    const name = cacheToolName("https://github.com/acme/quality");
    expect(name).toBe(cacheToolName("https://github.com/acme/quality"));
    expect(name).toMatch(/^quality-[0-9a-f]{64}$/u);
  });

  it("never shares a cache namespace between different release sources", () => {
    expect(cacheToolName("https://github.com/acme/quality")).not.toBe(
      cacheToolName("https://github.com/acme/quality-fork"),
    );
    expect(cacheToolName("https://github.com/acme/quality")).not.toBe(cacheToolName("http://127.0.0.1:8080"));
  });
});

describe("summarizeSarifReport", () => {
  const tool = { driver: { name: "lint" } };
  const finding = { message: { text: "example warning" } };
  const sarif = (runs: unknown): Record<string, unknown> => ({ version: "2.1.0", runs });

  it("counts findings across every run, including ones excluded from the tool count", () => {
    const summary = summarizeSarifReport(
      sarif([
        { tool, results: [finding, finding], properties: { qualityExecuted: false } },
        { tool, results: [finding] },
      ]),
    );
    expect(summary).toEqual({ tools: 1, findings: 3 });
  });

  it("counts a run without a quality-executed marker, for reports from older CLI versions", () => {
    expect(summarizeSarifReport(sarif([{ tool, results: [] }]))).toEqual({ tools: 1, findings: 0 });
  });

  it("counts a run that executed successfully", () => {
    expect(summarizeSarifReport(sarif([{ tool, results: [], properties: { qualityExecuted: true } }]))).toEqual({
      tools: 1,
      findings: 0,
    });
  });

  it("excludes only a run explicitly marked as not executed, keeping its findings", () => {
    const summary = summarizeSarifReport(
      sarif([
        { tool, results: [finding], properties: { qualityExecuted: false } },
        { tool, results: [finding], properties: { qualityExecuted: true } },
      ]),
    );
    expect(summary).toEqual({ tools: 1, findings: 2 });
  });

  it("accepts an empty runs array when no check ran", () => {
    expect(summarizeSarifReport(sarif([]))).toEqual({ tools: 0, findings: 0 });
  });

  const malformedReports: ReadonlyArray<readonly [unknown, string]> = [
    [null, "top-level value is not an object"],
    [[], "top-level value is not an object"],
    [{}, '"version" is not "2.1.0"'],
    [{ version: "2.0.0", runs: [] }, '"version" is not "2.1.0"'],
    [{ runs: [] }, '"version" is not "2.1.0"'],
    [{ version: "2.1.0" }, '"runs" is missing'],
    [sarif("not-an-array"), '"runs" is not an array'],
    [sarif(null), '"runs" is not an array'],
    [sarif([{}]), "runs[0].tool.driver.name is missing or empty"],
    [sarif([{ tool, results: [{}] }]), "runs[0].results[0] needs a message"],
    [sarif([null]), "runs[0] is not an object"],
    [sarif([[]]), "runs[0] is not an object"],
    [sarif([{ tool, results: {} }]), "runs[0].results is not an array"],
    [sarif([{ tool, results: [finding, "finding"] }]), "runs[0].results[1] is not an object"],
    [sarif([{ tool, properties: "not-an-object" }]), "runs[0].properties is not an object"],
    [sarif([{ tool, properties: [] }]), "runs[0].properties is not an object"],
    [
      sarif([{ tool, properties: { qualityExecuted: "false" } }]),
      "runs[0].properties.qualityExecuted is not a boolean",
    ],
  ];
  it.each(malformedReports)("rejects a malformed report (%#)", (report, detail) => {
    expect(() => summarizeSarifReport(report)).toThrow(detail);
  });

  it("reports text that is not JSON as a malformed report", () => {
    expect(() => parseSarifReport("{")).toThrow("quality SARIF report is malformed: not valid JSON");
    expect(parseSarifReport('{"version":"2.1.0","runs":[]}')).toEqual(sarif([]));
  });
});

test("adds --no-cache only when requested", () => {
  const inputs = {
    base: "",
    changedOnly: false,
    reportLevel: "warning",
    failLevel: "warning",
    sarif: "",
    requireChecks: false,
    jobs: "",
    timeoutSeconds: "",
    maxOutputBytes: "",
  };
  expect(checkArguments(inputs)).not.toContain("--no-cache");
  const strict = checkArguments({ ...inputs, strict: true, jobBudget: "3" });
  expect(strict).toContain("--strict");
  expect(strict).not.toContain("--fail-level");
  expect(strict).not.toContain("--report-level");
  expect(strict.slice(strict.indexOf("--job-budget"), strict.indexOf("--job-budget") + 2)).toEqual([
    "--job-budget",
    "3",
  ]);
  expect(checkArguments({ ...inputs, noCache: false })).not.toContain("--no-cache");
  expect(checkArguments({ ...inputs, noCache: true })).toContain("--no-cache");
});
