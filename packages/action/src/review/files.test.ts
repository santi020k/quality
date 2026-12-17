import { expect, it as test } from "vitest";
import { fileListBudget, fileListLimit, listFiles } from "./files.js";

function tree(paths: readonly string[], extra: Record<string, unknown> = {}) {
  return { sha: "a".repeat(40), truncated: false, tree: paths.map((path) => ({ path, type: "blob" })), ...extra };
}

test("lists the directories of changed files and their parents first", () => {
  const files = listFiles(
    tree(["LICENSE", "docs/guide.md", "src/cli/main.rs", "src/cli/README.md", "src/lib.rs", "tests/cli.rs"]),
    ["src/cli/main.rs"],
  );
  expect(Object.keys(files.directories)).toEqual(["src/cli", "src", ".", "docs", "tests"]);
  expect(files).toMatchObject({
    complete: true,
    directories: { "src/cli": ["main.rs", "README.md"], ".": ["LICENSE"] },
  });
});

test("lists only files, not folders or submodules", () => {
  const files = listFiles(
    {
      tree: [
        { path: "src", type: "tree" },
        { path: "src/main.ts", type: "blob" },
        { path: "vendor/lib", type: "commit" },
      ],
    },
    [],
  );
  expect(files.directories).toEqual({ src: ["main.ts"] });
});

test("leaves out whole directories past the limit and says the list is incomplete", () => {
  const many = Array.from({ length: 40 }, (_, index) => `generated/file-${index}.json`);
  const files = listFiles(tree(["README.md", "src/main.ts", ...many, "tests/main.ts"]), ["src/main.ts"], 120);
  expect(files.complete).toBe(false);
  expect(files.directories).toEqual({ src: ["main.ts"], ".": ["README.md"], tests: ["main.ts"] });
  expect(Buffer.byteLength(JSON.stringify(files.directories))).toBeLessThanOrEqual(120);
});

test("says the list is incomplete when GitHub truncated the tree", () => {
  expect(listFiles(tree(["README.md"], { truncated: true }), []).complete).toBe(false);
});

test("rejects a response without a tree", () => {
  expect(() => listFiles({ message: "Not Found" }, [])).toThrow("GitHub tree has no entries.");
});

test("takes about a tenth of the input budget, up to the limit", () => {
  expect(fileListBudget(12_000)).toBe(4_000);
  expect(fileListBudget(100_000)).toBe(fileListLimit);
});
