import { items, object, string } from "./data.js";

// The most bytes of file names, about 10,000 tokens. A repository of a few hundred files fits
// whole.
export const fileListLimit = 32 * 1024;

// A file list takes about a tenth of the input budget: file names run at about three bytes a
// token. The default budget of 12,000 tokens gets 4,000 bytes, and 98,304 tokens or more get the
// whole limit.
export function fileListBudget(maxInputTokens: number): number {
  return Math.min(fileListLimit, Math.floor(maxInputTokens / 3));
}

export interface FileList {
  // False when directories were left out, so a file that is not listed may still exist.
  complete: boolean;
  // Every file of each listed directory, by directory. "." is the repository root.
  directories: Record<string, string[]>;
}

function parent(path: string): string {
  const slash = path.lastIndexOf("/");
  return slash === -1 ? "." : path.slice(0, slash);
}

// The files of a commit, from GitHub's recursive tree, so the model can tell that a file the diff
// does not show still exists. The directories of the changed files and their parents come first,
// because the diff refers to them most. A directory is listed whole or not at all, so a file that
// is missing from a listed directory is missing from the commit.
export function listFiles(tree: unknown, changed: readonly string[], limit = fileListLimit): FileList {
  const response = object(tree);
  if (!Array.isArray(response.tree)) throw new Error("GitHub tree has no entries.");
  const directories = new Map<string, string[]>();
  for (const entry of items(response.tree).map(object)) {
    const path = string(entry.path);
    if (entry.type !== "blob" || !path) continue;
    const directory = parent(path);
    const names = directories.get(directory) ?? [];
    names.push(path.slice(path.lastIndexOf("/") + 1));
    directories.set(directory, names);
  }
  const first = new Set<string>();
  for (const path of changed) {
    for (let directory = parent(path); !first.has(directory); directory = parent(directory)) {
      first.add(directory);
      if (directory === ".") break;
    }
  }
  const rest = [...directories.keys()].filter((directory) => !first.has(directory)).sort();
  const listed: Record<string, string[]> = {};
  let complete = response.truncated !== true;
  let size = 2;
  for (const directory of [...first, ...rest]) {
    const names = directories.get(directory);
    if (!names) continue;
    // The entry's bytes in the JSON object, with the comma before it.
    const entry = Buffer.byteLength(JSON.stringify({ [directory]: names })) - 1;
    if (size + entry > limit) {
      complete = false;
      continue;
    }
    listed[directory] = names;
    size += entry;
  }
  return { complete, directories: listed };
}
