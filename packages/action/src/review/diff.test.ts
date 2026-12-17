import { expect, it as test } from "vitest";
import { filterDiff, generatedFiles } from "./diff.js";

function change(path: string, line = "+changed") {
  return `diff --git a/${path} b/${path}\nindex 1111111..2222222 100644\n--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n${line}\n`;
}

function kept(diff: string) {
  return [...diff.matchAll(/^diff --git a\/(\S+)/gmu)].map((match) => match[1]);
}

test("leaves out build output, lockfiles, source maps, logs and images", () => {
  const files = [
    "src/main.ts",
    "packages/action/dist/index.js",
    "packages/action/dist/index.js.map",
    "apps/site/build/page.html",
    "target/debug/quality",
    "pnpm-lock.yaml",
    "crates/cli/Cargo.lock",
    "vendor/app.min.js",
    "logs/ci.log",
    "docs/guide.md",
    "build.gradle",
    "src/distance.ts",
  ];
  const result = filterDiff(files.map((file) => change(file)).join(""), generatedFiles);
  expect(kept(result.diff)).toEqual(["src/main.ts", "docs/guide.md", "build.gradle", "src/distance.ts"]);
  expect(result.excluded).toEqual([
    "packages/action/dist/index.js",
    "packages/action/dist/index.js.map",
    "apps/site/build/page.html",
    "target/debug/quality",
    "pnpm-lock.yaml",
    "crates/cli/Cargo.lock",
    "vendor/app.min.js",
    "logs/ci.log",
  ]);
});

test("reads paths from binary, renamed, deleted and quoted changes", () => {
  const diff = [
    "diff --git a/public/og.png b/public/og.png\nindex 1..2 100644\nBinary files a/public/og.png and b/public/og.png differ\n",
    "diff --git a/old/name.ts b/assets/logo.webp\nsimilarity index 90%\nrename from old/name.ts\nrename to assets/logo.webp\n",
    "diff --git a/yarn.lock b/yarn.lock\ndeleted file mode 100644\n--- a/yarn.lock\n+++ /dev/null\n@@ -1 +0,0 @@\n-lock\n",
    'diff --git "a/caf\\303\\251.png" "b/caf\\303\\251.png"\nindex 1..2 100644\nBinary files "a/caf\\303\\251.png" and "b/caf\\303\\251.png" differ\n',
    change("src/keep.ts"),
  ].join("");
  const result = filterDiff(diff, generatedFiles);
  expect(result.excluded).toEqual(["public/og.png", "assets/logo.webp", "yarn.lock", "café.png"]);
  expect(kept(result.diff)).toEqual(["src/keep.ts"]);
});

test("adds repository patterns and reviews files a later ! pattern names", () => {
  const files = ["apps/site/public/og/a.json", "fixtures/big.json", "fixtures/small.json", "dist/keep.ts", "src/a.ts"];
  const result = filterDiff(files.map((file) => change(file)).join(""), [
    ...generatedFiles,
    "# Recorded fixtures",
    "apps/site/public/og/",
    "/fixtures/*.json",
    "!fixtures/small.json",
    "!dist/keep.ts",
    "",
  ]);
  expect(kept(result.diff)).toEqual(["fixtures/small.json", "dist/keep.ts", "src/a.ts"]);
  expect(result.excluded).toEqual(["apps/site/public/og/a.json", "fixtures/big.json"]);
});

test("keeps diff lines that look like headers inside a change", () => {
  const diff = change("src/a.ts", "+--- a/dist/x.js\n+++++ b/dist/x.js") + change("dist/b.js");
  const result = filterDiff(diff, generatedFiles);
  expect(kept(result.diff)).toEqual(["src/a.ts"]);
  expect(result.diff).toContain("+++++ b/dist/x.js");
});
