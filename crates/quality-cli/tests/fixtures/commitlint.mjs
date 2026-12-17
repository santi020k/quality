// Records what Commitlint reports, so that the Rust rules can be compared with it.
//
//   node commitlint.mjs <directory with @commitlint/lint and config-conventional> [messages.json] > out.json
//
// Without messages.json, it uses the messages below and writes the committed fixtures.
import { existsSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const [directory, messagesPath] = process.argv.slice(2);
const require = createRequire(pathToFileURL(`${resolve(directory)}/`));
const load = async (name) => {
  const loaded = await import(pathToFileURL(require.resolve(name)).href);
  return loaded.default?.default ?? loaded.default;
};
const lint = await load("@commitlint/lint");
const conventional = await load("@commitlint/config-conventional");
// The preset only has an ESM entry, which `require.resolve` cannot find.
const presetName = "conventional-changelog-conventionalcommits";
const presetDirectory = createRequire(require.resolve("@commitlint/config-conventional"))
  .resolve.paths(presetName)
  .map((path) => `${path}/${presetName}`)
  .find((path) => existsSync(`${path}/package.json`));
const { default: createPreset } = await import(pathToFileURL(`${presetDirectory}/src/index.js`).href);
const { parser } = await createPreset();

const extended = { extends: ["@commitlint/config-conventional"] };
const cases = ["lower", "upper", "camel", "kebab", "pascal", "sentence", "snake", "start"];
const configurations = [
  extended,
  { ...extended, defaultIgnores: false },
  { ...extended, rules: { "header-max-length": [0], "body-max-line-length": [0], "footer-max-line-length": [0] } },
  {
    ...extended,
    rules: {
      "scope-enum": [2, "always", ["cli", "api", "docs"]],
      "scope-empty": [2, "never"],
      "header-max-length": [2, "always", 40],
    },
  },
  {
    ...extended,
    rules: {
      "scope-enum": [1, "never", ["cli"]],
      "scope-empty": [2, "always"],
      "type-enum": [2, "never", ["wip", "chore"]],
    },
  },
  {
    ...extended,
    rules: {
      "scope-enum": [2, "always", { scopes: ["cli", "a b"], delimiters: ["+", ","], scopesByType: { fix: ["api"] } }],
      "scope-case": [2, "always", { cases: ["kebab-case", "camel-case"], delimiters: ["+"] }],
    },
  },
  {
    ...extended,
    rules: {
      "scope-delimiter-style": [2, "always", [",", "/"]],
      "scope-case": [2, "never", ["upper-case", "pascal-case"]],
      "scope-max-length": [2, "always", 5],
      "scope-min-length": [2, "always", 2],
    },
  },
  {
    ...extended,
    rules: {
      "signed-off-by": [2, "always", "Signed-off-by:"],
      "subject-exclamation-mark": [1, "never"],
      "breaking-change-exclamation-mark": [2, "always"],
    },
  },
  {
    ...extended,
    rules: {
      "body-empty": [2, "never"],
      "footer-empty": [2, "never"],
      "body-full-stop": [2, "always", "."],
      "header-full-stop": [1, "always", "."],
      "subject-full-stop": [2, "always", "."],
    },
  },
  {
    ...extended,
    rules: {
      "body-min-length": [2, "always", 12],
      "body-max-length": [2, "always", 60],
      "footer-min-length": [2, "always", 20],
      "footer-max-length": [2, "always", 40],
      "header-min-length": [2, "always", 15],
      "subject-min-length": [2, "always", 8],
      "subject-max-length": [2, "always", 20],
      "type-min-length": [2, "always", 3],
      "type-max-length": [2, "always", 4],
    },
  },
  {
    ...extended,
    rules: {
      "body-leading-blank": [2, "never"],
      "footer-leading-blank": [2, "never"],
      "header-breaking-change": [1, "always"],
      "subject-empty": [2, "always"],
      "type-empty": [1, "always"],
    },
  },
  {
    rules: {
      "type-empty": [2, "never"],
      "subject-empty": [2, "never"],
      "footer-empty": [2, "always"],
      "header-max-length": [1, "always", 50],
      "subject-case": [2, "always", [{ when: "never", case: "upper-case" }, "lower-case"]],
    },
  },
  ...cases.map((name) => ({
    rules: Object.fromEntries(
      ["header", "subject", "body", "type", "scope"].map((part) => [
        `${part}-case`,
        [2, name < "m" ? "always" : "never", `${name}-case`],
      ]),
    ),
  })),
];

const long = "a long line that keeps going well past the limit of one hundred characters, as a pasted log often does";
const subjects = [
  "add a check",
  "Add a check",
  "Add A Check",
  "ADD A CHECK",
  "addACheck",
  "AddACheck",
  "add-a-check",
  "add_a_check",
  "add a check.",
  "add a check...",
  "`ESLint` support",
  "use 'Quoted Name' here",
  "don't Break it's",
  "v2 Support",
  "2nd release of HTTPServer2 for iOS",
  "añadir Validación",
  "добавить проверку",
  "Добавить проверку",
  "新增登录",
  "ship 🚀 rockets",
  "👨‍👩‍👧 family 🇨🇴 flag",
  "Straße ändern",
  "Ǆ digraph",
  " padded",
  "padded ",
  "fix #12 and closes #13",
  "feat: nested: colons",
  long,
];
const prefixes = [
  "feat: ",
  "feat(cli): ",
  "fix(api)!: ",
  "feat!: ",
  "FEAT: ",
  "Feat(CLI): ",
  "wip: ",
  "chore(a b): ",
  "feat(cli,api): ",
  "feat(cli, api): ",
  "feat(cli/web): ",
  "feat(cli+api): ",
  "fix(a+api): ",
  "feat(myScope): ",
  "feat(my-scope❤️x): ",
  "feat(): ",
  "feat()!: ",
  "feat(a)!(b): ",
  "feat (cli): ",
  "功能: ",
  "功能(范围)!: ",
  ": ",
  "",
  "feat:",
];
const endings = [
  "",
  "\n",
  "\nno blank line",
  "\n\nA body.",
  "\n\nA BODY WITHOUT STOP",
  `\n\n${long}`,
  `\n\nhttps://example.com/${"x".repeat(100)}`,
  `\n\nsee(https://example.com/${"x".repeat(100)})`,
  `\n\nCo-authored-by: ${"Name ".repeat(20)}<name@example.com>`,
  "\n\nCloses #12",
  "\n\nCloses: #12",
  "\n\nBody.\nRefs: #3",
  "\n\nBody.\n\nBREAKING CHANGE: it moved\nand grew",
  "\n\nBREAKING-CHANGE: it moved",
  "\n\n* breaking change: listed\n\nMore.",
  "\n\nnote: a colon line\n\nMore body",
  "\n\nBody.\n\nSigned-off-by: A <a@example.com>",
  "\n\nBody.\n\nSigned-off-by: A <a@example.com>\nCo-authored-by: B <b@example.com>\n\n# comment\n",
  "\n\nBody.\n\nSigned-off-by: A <a@example.com>\n(cherry picked from commit 0123456789abcdef)",
  "\r\n\r\nWindows body.\r\n\r\nFixes: #4\r\n",
  "\n\n-field-\nvalue\n-other-\n",
  "\n\ngpg: Signature made\nBody.",
  "\n\n\n\nSpaced body\n\n\n",
  "\n  \nblank with spaces",
];
const standalone = [
  "Merge branch 'main' into next",
  "Merge pull request #1 from a/b\n\nTitle",
  "Merge a into b",
  "Merge it",
  "Merge tag 'v1'",
  "Merge remote-tracking branch 'origin/main'",
  "Merged in a (pull request #1)",
  "Merged PR 12: Title",
  "Merged: nothing",
  'Revert "feat: x"\n\nThis reverts commit abc1234.',
  "revert: feat: x",
  'Reapply "feat: x"',
  "fixup! feat: x",
  "squash! x",
  "amend! x",
  "Automatic merge from CI",
  "Auto-merged a into b",
  "1.2.3",
  "v1.2.3-beta.1+build.5",
  "01.2.3",
  "1.2",
  "chore(release): 1.2.3 [skip ci]",
  "chore: v2.0.0 (ci skip)",
  "chore(release): version 1.2.3",
  "9007199254740992.0.0",
  "BREAKING CHANGE: x",
  "BREAKING-CHANGE: x",
  "\n\nfeat: leading newlines\n\nBody",
  "gpg: only",
  "gpg: first\nfeat: second",
  "feat: x\rcarriage",
  "feat: line separator",
  "feat: x",
  "feat: x ",
  "x",
];
const generated = () => {
  const messages = new Set(standalone);
  prefixes.forEach((prefix, index) => {
    for (const subject of subjects) messages.add(prefix + subject);
    for (const [position, ending] of endings.entries()) {
      messages.add(prefix + subjects[(index + position) % subjects.length] + ending);
    }
  });
  for (const ending of endings)
    for (const subject of ["add a check", "Add A Check."]) messages.add(`feat(cli)!: ${subject}${ending}`);
  return [...messages];
};

const messages = messagesPath ? JSON.parse(readFileSync(messagesPath, "utf8")) : generated();
const describe = (problems) => problems.map((problem) => `${problem.name}: ${problem.message}`).sort();
const record = async (configuration, index) => {
  const isExtended = configuration.extends !== undefined;
  const rules = { ...(isExtended ? conventional.rules : {}), ...configuration.rules };
  // The committed file keeps every message for the main suite and a spread for the others.
  const selected =
    messagesPath || index === 0 ? messages : messages.filter((_, position) => position % 9 === index % 9);
  const results = selected.map(async (message) => {
    const report = await lint(message, rules, {
      defaultIgnores: configuration.defaultIgnores,
      ...(isExtended ? { parserOpts: parser } : {}),
    });
    return { message, errors: describe(report.errors), warnings: describe(report.warnings) };
  });
  return { configuration, results: await Promise.all(results) };
};
const suites = await Promise.all(configurations.map(record));
const { version } = JSON.parse(
  readFileSync(`${resolve(directory)}/node_modules/@commitlint/config-conventional/package.json`, "utf8"),
);
const lines = suites.map(
  ({ configuration, results }) =>
    `{"configuration":${JSON.stringify(configuration)},"results":[\n${results.map((result) => JSON.stringify(result)).join(",\n")}\n]}`,
);
process.stdout.write(`{"commitlint":${JSON.stringify(version)},"suites":[\n${lines.join(",\n")}\n]}\n`);
