import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { loadConfig } from "../crates/quality-cli/templates/incremental-ci.mjs";
import {
  FixtureError,
  formatResult,
  jobPages,
  loadScenarios,
  main,
  parseArguments,
  readConfig,
  runFixtures,
  runScenario,
} from "../crates/quality-cli/templates/test-incremental-ci.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const configPath = ".github/incremental-ci.json";
const fixturesPath = "scripts/fixtures/quality-incremental-ci.json";
const withContracts = ["security", "versions", "analyzers", "release"];
const withoutContracts = ["security", "analyzers", "release"];

function sink() {
  const output = { text: "", write: (chunk) => (output.text += chunk) };
  return output;
}

async function withFixtures(content, callback) {
  const directory = await mkdtemp(join(tmpdir(), "incremental-ci-fixtures-"));
  try {
    const path = join(directory, "fixtures.json");
    await writeFile(path, typeof content === "string" ? content : JSON.stringify(content));
    return await callback(path);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
}

test("the real Quality fixtures pass against the real configuration", async () => {
  const results = await runFixtures({ config: configPath, fixtures: fixturesPath, root });
  assert.ok(results.length >= 5);
  for (const result of results) assert.ok(result.passed, formatResult(result));
  const byName = Object.fromEntries(results.map((result) => [result.name, result.actual]));
  assert.deepEqual(byName["site source reuses version contracts"], ["site", ...withoutContracts]);
  assert.deepEqual(byName["documentation reuses builds and version contracts"], withoutContracts);
  assert.deepEqual(byName["rust source reruns rust and version contracts"], ["rust", ...withContracts]);
  assert.deepEqual(byName["failed action job reruns despite a documentation change"], ["action", ...withoutContracts]);
  assert.deepEqual(byName["lockfile change reruns every job"], ["site", "action", "rust", ...withContracts]);
});

test("the command line reports success with exit code 0", async () => {
  const stdout = sink();
  assert.equal(await main(["--config", configPath, "--fixtures", fixturesPath], { root, stdout }), 0);
  assert.match(stdout.text, /^ok - site source reuses version contracts$/mu);
  assert.match(stdout.text, / 0 failed\n$/u);
});

test("a wrong expectation fails with exit code 1 and explains the difference", async () => {
  const fixtures = {
    scenarios: [{ name: "rust claimed for docs", changed: ["docs/x.md"], run: ["rust", ...withoutContracts] }],
  };
  await withFixtures(fixtures, async (path) => {
    const stdout = sink();
    assert.equal(await main(["--config", configPath, "--fixtures", path], { root, stdout }), 1);
    assert.match(stdout.text, /not ok - rust claimed for docs: the selected jobs differ/u);
    assert.match(stdout.text, /expected run: rust, security/u);
    assert.match(stdout.text, /rust: Reusing the success of c{7} in run 1/u);
  });
});

test("invalid fixtures, typos and drift exit with code 2", async () => {
  const cases = [
    ["{", /Cannot read fixtures/u],
    [{ scenario: [] }, /Fixtures has unknown field scenario/u],
    [{ scenarios: [] }, /at least one scenario/u],
    [{ scenarios: [{ name: "a", modified: ["x"], run: [] }] }, /Scenario "a" has unknown field modified/u],
    [{ scenarios: [{ name: "a", changed: ["x"], run: ["docs"] }] }, /unknown job docs; the fixture has drifted/u],
    [{ scenarios: [{ name: "a", changed: ["x"], failed: ["sites"], run: [] }] }, /failed names unknown job sites/u],
    [{ scenarios: [{ name: "a", changed: ["../x"], run: [] }] }, /must be relative/u],
    [{ scenarios: [{ name: "a", changed: [], run: [] }] }, /at least one path/u],
    [{ scenarios: [{ name: "a", changed: ["x"], run: ["site", "site"] }] }, /duplicate entries/u],
    ...[-1, 1.5, "6", null, 337].map((ageHours) => [
      { scenarios: [{ name: "a", changed: ["x"], run: [], ageHours }] },
      /Scenario "a" ageHours must be a whole number of hours from 0 to 336/u,
    ]),
    [
      {
        scenarios: [
          { name: "a", changed: ["x"], run: [] },
          { name: "a", changed: ["y"], run: [] },
        ],
      },
      /defined twice/u,
    ],
  ];
  await Promise.all(
    cases.map(([content, message]) =>
      withFixtures(content, async (path) => {
        const stderr = sink();
        assert.equal(await main(["--config", configPath, "--fixtures", path], { root, stderr }), 2);
        assert.match(stderr.text, message);
      }),
    ),
  );
});

test("invalid arguments and configuration exit with code 2", async () => {
  assert.throws(() => parseArguments([]), /--fixtures is required/u);
  assert.throws(() => parseArguments(["--fixture", "x"]), /Unknown argument --fixture/u);
  assert.throws(() => parseArguments(["--fixtures"]), /--fixtures needs a path/u);
  assert.deepEqual(parseArguments(["--fixtures", "f.json"]), { config: configPath, fixtures: "f.json" });
  const stderr = sink();
  assert.equal(await main(["--config", "missing.json", "--fixtures", fixturesPath], { root, stderr }), 2);
  assert.match(stderr.text, /Cannot read configuration/u);
  await withFixtures({ workflow: "ci.yml", jobs: { plan: {} } }, async (path) => {
    await assert.rejects(readConfig(path, root), /Invalid configuration .*"plan" is not a selectable job id/u);
  });
});

test("a planner fallback to a full run fails even when every job was expected", async () => {
  const { config } = await readConfig(configPath, root);
  const run = Object.keys(config.jobs);
  const result = await runScenario({ config, scenario: { name: "broken", changed: ["a\nb"], failed: [], run } });
  assert.equal(result.passed, false);
  assert.match(formatResult(result), /fell back to a full run: .*invalid comparison path/u);
  assert.throws(
    () => loadScenarios({ scenarios: [{ name: "a", changed: ["a\nb"], run }] }, config),
    (error) => error instanceof FixtureError && /must be relative/u.test(error.message),
  );
});

test("ageHours simulates an old run against the configured maxAgeHours window", async () => {
  const raw = {
    workflow: "ci.yml",
    ignore: ["docs/**"],
    jobs: {
      accessibility: {
        paths: ["apps/site/**"],
        lanes: { one: { name: "Accessibility (1/2)" }, two: { name: "Accessibility (2/2)" } },
      },
    },
  };
  const scenario = {
    name: "six-hour-old shard failure",
    changed: ["docs/guide.md"],
    failedUnits: ["accessibility.one"],
    run: ["accessibility"],
    ageHours: 6,
  };
  const check = async (config, runUnits, reason) => {
    const [loaded] = loadScenarios({ scenarios: [{ ...scenario, runUnits }] }, config);
    assert.equal(loaded.ageHours, 6);
    const result = await runScenario({ config, scenario: loaded });
    assert.ok(result.passed, formatResult(result));
    assert.match(result.reasons.accessibility, reason);
  };
  await check(loadConfig(raw), ["accessibility.one", "accessibility.two"], /in the last 4 hours/u);
  await check(
    loadConfig({ ...raw, maxAgeHours: 6 }),
    ["accessibility.one", "accessibility.two"],
    /in the last 6 hours/u,
  );
  await check(loadConfig({ ...raw, maxAgeHours: 12 }), ["accessibility.one"], /^Runs /u);
  const [current] = loadScenarios({ scenarios: [{ ...scenario, ageHours: undefined }] }, loadConfig(raw));
  assert.equal(current.ageHours, 0);
});

test("scenario branches and draft state drive release qualification against a matching baseline", async () => {
  const config = loadConfig({
    workflow: "ci.yml",
    ignore: ["docs/**"],
    releaseBranches: ["release/"],
    jobs: { lint: { paths: ["src/**"] }, build: { paths: ["app/**"] } },
  });
  const check = async (fields, run, release, reason) => {
    const fixture = { name: "a", changed: ["docs/guide.md"], run, ...fields };
    const [scenario] = loadScenarios({ scenarios: [fixture] }, config);
    const result = await runScenario({ config, scenario });
    assert.ok(result.passed, formatResult(result));
    assert.equal(result.release, release);
    assert.match(result.reasons.lint, reason);
  };
  await check({}, [], "not-release", /^Reusing the success of c{7} in run 1/u);
  await check({ headRef: "feat/x", baseRef: "release/6.1", draft: true }, [], "draft", /^Reusing the success/u);
  const every = ["lint", "build"];
  await check({ headRef: "release/6.1", baseRef: "main" }, every, "ready", /release branch prefix release\//u);
  await check({ baseRef: "release/6.1", draft: false }, every, "ready", /requires every job to run/u);
  const [defaults] = loadScenarios({ scenarios: [{ name: "a", changed: ["x"], run: [] }] }, config);
  assert.deepEqual([defaults.headRef, defaults.baseRef, defaults.draft], ["offline-fixture", "main", false]);
  const wrong = await runScenario({ config, scenario: { ...defaults, baseRef: "release/6.1", run: [] } });
  assert.equal(wrong.passed, false);
  assert.match(wrong.problem, /the selected jobs differ/u);
});

test("invalid scenario branches and draft state exit with code 2", async () => {
  const cases = [
    ...["", " release", "release/", "a..b", "a b", "a:b", "a~1", "-x", "x.lock", "a//b", "@", "a@{1}", 7, null].map(
      (headRef) => [{ headRef }, /Scenario "a" headRef must be a valid branch name/u],
    ),
    [{ baseRef: "release/.hidden" }, /Scenario "a" baseRef must be a valid branch name/u],
    ...["true", 1, null].map((draft) => [{ draft }, /Scenario "a" draft must be true or false/u]),
  ];
  await Promise.all(
    cases.map(([fields, message]) =>
      withFixtures({ scenarios: [{ name: "a", changed: ["x"], run: [], ...fields }] }, async (path) => {
        const stderr = sink();
        assert.equal(await main(["--config", configPath, "--fixtures", path], { root, stderr }), 2);
        assert.match(stderr.text, message);
      }),
    ),
  );
});

test("offline job pages hold 100 records each with unique ids and a shared count", () => {
  assert.deepEqual(jobPages("/jobs", [{ name: "a" }]), [["/jobs", { total_count: 1, jobs: [{ id: 1, name: "a" }] }]]);
  const records = Array.from({ length: 205 }, (_, index) => ({ name: `Job ${index}` }));
  const pages = jobPages("/jobs", records);
  assert.deepEqual(
    pages.map(([path, body]) => [path, body.total_count, body.jobs.length]),
    [
      ["/jobs", 205, 100],
      ["/jobs&page=2", 205, 100],
      ["/jobs&page=3", 205, 5],
    ],
  );
  const ids = pages.flatMap(([, body]) => body.jobs.map((job) => job.id));
  assert.equal(new Set(ids).size, 205);
});

test("large matrices are simulated over several job pages", async () => {
  const lanes = Object.fromEntries(
    Array.from({ length: 150 }, (_, index) => [`shard${index + 1}`, { name: `Shard (${index + 1}/150)` }]),
  );
  const config = loadConfig({
    workflow: "ci.yml",
    ignore: ["docs/**"],
    jobs: { lint: { paths: ["src/**"] }, shards: { paths: ["tests/**"], lanes } },
  });
  const [scenario] = loadScenarios(
    {
      scenarios: [
        {
          name: "a failed shard on the second page",
          changed: ["docs/guide.md"],
          failedUnits: ["shards.shard140"],
          run: ["shards"],
          runUnits: ["shards.shard140"],
        },
      ],
    },
    config,
  );
  const result = await runScenario({ config, scenario });
  assert.ok(result.passed, formatResult(result));
});

test("platform fixtures verify individual steps in individual matrix lanes", async () => {
  const { config, inputs } = await readConfig(".github/platform-compatibility-ci.json", root);
  const cases = [
    {
      name: "only one failed launcher step",
      changed: ["docs/guide.md"],
      failedUnits: ["test.windows.launcher"],
      run: ["test"],
      runUnits: ["test.windows.launcher"],
    },
    {
      name: "all launchers",
      changed: ["install.ps1"],
      run: ["test"],
      runUnits: ["test.windows.launcher", "test.mac.launcher", "test.linux.launcher"],
    },
  ];
  await Promise.all(
    loadScenarios({ scenarios: cases }, config).map(async (scenario) => {
      const result = await runScenario({ config, inputs, scenario });
      assert.ok(result.passed, formatResult(result));
      const wrong = await runScenario({ config, inputs, scenario: { ...scenario, runUnits: [] } });
      assert.equal(wrong.passed, false);
      assert.match(wrong.problem, /expected units/u);
    }),
  );
  assert.throws(
    () => loadScenarios({ scenarios: [{ ...cases[0], runUnits: ["test.windows.missing"] }] }, config),
    /unknown lane or step/u,
  );
});
