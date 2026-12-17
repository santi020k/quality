// Generated files a code review cannot judge. CI checks them in other ways, such as rebuilding
// bundles and comparing them, or auditing dependency changes.
export const generatedFiles: readonly string[] = [
  "**/dist/**",
  "**/build/**",
  "**/out/**",
  "**/target/**",
  "**/coverage/**",
  "**/node_modules/**",
  "*.map",
  "*.min.js",
  "*.min.css",
  "*.log",
  "pnpm-lock.yaml",
  "package-lock.json",
  "npm-shrinkwrap.json",
  "yarn.lock",
  "bun.lock",
  "bun.lockb",
  "Cargo.lock",
  "Gemfile.lock",
  "composer.lock",
  "poetry.lock",
  "uv.lock",
  "Pipfile.lock",
  "go.sum",
  "Package.resolved",
  "pubspec.lock",
  "flake.lock",
  "*.png",
  "*.jpg",
  "*.jpeg",
  "*.gif",
  "*.webp",
  "*.avif",
  "*.ico",
  "*.bmp",
  "*.pdf",
  "*.woff",
  "*.woff2",
  "*.ttf",
  "*.otf",
  "*.eot",
  "*.zip",
  "*.gz",
  "*.tgz",
  "*.jar",
  "*.wasm",
];

interface Rule {
  exclude: boolean;
  basename: boolean;
  pattern: RegExp;
}

// Patterns follow .gitignore: one without a slash matches a file name in any folder, one with a
// slash matches the path from the repository root, `**` spans folders, a trailing slash names a
// folder, and a leading `!` reviews a file that an earlier pattern left out.
function rule(line: string): Rule | undefined {
  const exclude = !line.startsWith("!");
  let glob = (exclude ? line : line.slice(1)).trim().replace(/^\.?\//u, "");
  if (!glob || glob.startsWith("#")) return undefined;
  if (glob.endsWith("/")) glob = glob.slice(0, -1).includes("/") ? `${glob}**` : `**/${glob}**`;
  let source = "";
  for (let index = 0; index < glob.length; index += 1) {
    const char = glob.charAt(index);
    if (glob.startsWith("**/", index)) {
      source += "(?:.*/)?";
      index += 2;
    } else if (glob.startsWith("**", index)) {
      source += ".*";
      index += 1;
    } else if (char === "*") source += "[^/]*";
    else if (char === "?") source += "[^/]";
    else source += char.replace(/[.+^${}()|[\]\\]/gu, "\\$&");
  }
  return { exclude, basename: !glob.includes("/"), pattern: new RegExp(`^${source}$`, "u") };
}

const escapes: Record<string, string> = { a: "\x07", b: "\b", f: "\f", n: "\n", r: "\r", t: "\t", v: "\v" };

// Git quotes unusual paths C-style, writing each byte outside printable ASCII as an octal escape.
function unquote(value: string): string {
  if (value.length < 2 || !value.startsWith('"') || !value.endsWith('"')) return value;
  let octal = false;
  const text = value.slice(1, -1).replace(/\\([0-7]{3}|.)/gu, (_, sequence: string) => {
    if (sequence.length === 1) return escapes[sequence] ?? sequence;
    octal = true;
    return String.fromCharCode(Number.parseInt(sequence, 8));
  });
  return octal ? Buffer.from(text, "latin1").toString("utf8") : text;
}

function withoutPrefix(path: string, prefix: string): string {
  return path.startsWith(prefix) ? path.slice(prefix.length) : path;
}

// The changed file's path. Git names it on the ---, +++ and rename lines, which handle renames,
// deletions and quoting. Binary and mode-only changes name it only in the first line, where the
// old and new paths are the same.
function changedPath(section: string): string | undefined {
  const hunk = section.indexOf("\n@@");
  const lines = (hunk === -1 ? section : section.slice(0, hunk)).split("\n");
  const header = (prefix: string) => {
    const value = lines.find((line) => line.startsWith(prefix))?.slice(prefix.length);
    return value === undefined || value === "/dev/null" ? undefined : unquote(value);
  };
  const added = header("+++ ");
  if (added !== undefined) return withoutPrefix(added, "b/");
  const removed = header("--- ");
  if (removed !== undefined) return withoutPrefix(removed, "a/");
  const renamed = header("rename to ");
  if (renamed !== undefined) return renamed;
  const names = (lines[0] ?? "").slice("diff --git ".length);
  if (names.startsWith('"')) {
    const end = names.indexOf('" ');
    return end === -1 ? undefined : withoutPrefix(unquote(names.slice(0, end + 1)), "a/");
  }
  const length = (names.length - 1) / 2;
  return Number.isInteger(length) && length > 2 ? names.slice(2, length) : undefined;
}

// The diff without the files that the patterns leave out, the paths it left out, and the paths it
// kept for review.
export function filterDiff(
  diff: string,
  patterns: readonly string[],
): { diff: string; excluded: string[]; reviewed: string[] } {
  const rules = patterns.map(rule).filter((item) => item !== undefined);
  const kept: string[] = [];
  const excluded: string[] = [];
  const reviewed: string[] = [];
  for (const section of diff.split(/^(?=diff --git )/mu)) {
    const path = section.startsWith("diff --git ") ? changedPath(section) : undefined;
    const name = path?.slice(path.lastIndexOf("/") + 1);
    let leave = false;
    for (const item of rules) {
      if (path !== undefined && name !== undefined && item.pattern.test(item.basename ? name : path)) {
        leave = item.exclude;
      }
    }
    if (leave && path !== undefined) excluded.push(path);
    else {
      kept.push(section);
      if (path !== undefined) reviewed.push(path);
    }
  }
  return { diff: kept.join(""), excluded, reviewed };
}

// The bytes a diff section takes once it is a JSON string in the model's input.
function inputBytes(text: string): number {
  return Buffer.byteLength(JSON.stringify(text)) - 2;
}

// The diff cut to at most `limit` bytes of input by leaving out whole files, the largest first, so
// as many files as possible are reviewed. The files keep their order, and `omitted` names the files
// that were left out, in the diff's order.
export function fitDiff(diff: string, limit: number): { diff: string; omitted: string[] } {
  const sections = diff
    .split(/^(?=diff --git )/mu)
    .filter(Boolean)
    .map((text, index) => ({
      index,
      text,
      path: text.startsWith("diff --git ") ? changedPath(text) : undefined,
      size: inputBytes(text),
    }));
  const kept = new Set<number>();
  let size = 0;
  for (const section of [...sections].sort((a, b) => a.size - b.size || a.index - b.index)) {
    if (size + section.size > limit) break;
    kept.add(section.index);
    size += section.size;
  }
  return {
    diff: sections
      .filter((section) => kept.has(section.index))
      .map((section) => section.text)
      .join(""),
    omitted: sections
      .filter((section) => !kept.has(section.index))
      .map((section) => section.path ?? "(unnamed diff section)"),
  };
}
