import { readFile } from "node:fs/promises";
import * as core from "@actions/core";
import { object, parseJson, ReviewSkipped, readBody, readFindings, request, string } from "./data.js";
import { filterDiff, fitDiff, generatedFiles } from "./diff.js";
import { fileListBudget, listFiles } from "./files.js";
import { countTokens, generateReview } from "./providers.js";

function positiveInteger(name: string): number {
  const value = core.getInput(name, { required: true });
  if (!/^[1-9][0-9]*$/u.test(value) || !Number.isSafeInteger(Number(value))) {
    throw new Error(`${name} must be a positive integer.`);
  }
  return Number(value);
}

function githubContext(event: unknown, repository: string | undefined) {
  const pr = object(object(event).pull_request);
  const base = object(pr.base);
  const head = object(pr.head);
  if (!repository || !/^[\w.-]+\/[\w.-]+$/u.test(repository) || object(base.repo).full_name !== repository) {
    throw new Error("Missing or inconsistent pull request repository.");
  }
  if (object(head.repo).full_name !== repository)
    throw new ReviewSkipped("Reviews run only on same-repository pull requests.");
  const baseSha = string(base.sha) ?? "";
  const headSha = string(head.sha) ?? "";
  if (
    ![baseSha, headSha].every((sha) => /^[a-f0-9]{40}$/u.test(sha)) ||
    typeof pr.number !== "number" ||
    !Number.isSafeInteger(pr.number) ||
    pr.number <= 0
  ) {
    throw new Error("Invalid pull request revisions or number.");
  }
  return { repository, baseSha, headSha, number: pr.number };
}

// Keep model output literal in both GitHub surfaces, including Markdown links, HTML and mentions.
function escapeHtml(text: string): string {
  return text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");
}

function literal(text: string): string {
  return `<pre>${escapeHtml(text)}</pre>`;
}

const wrapWidth = 100;

// GitHub shows <pre> without wrapping, so long review lines would scroll sideways. Break them at
// spaces, continue list items under their text, and keep a word longer than a line whole.
function wrap(text: string): string {
  return text
    .split(/\r?\n/u)
    .flatMap((line) => {
      if (line.length <= wrapWidth) return [line];
      const prefix = /^\s*(?:(?:[-*+]|\d+[.)])\s+)?/u.exec(line)?.[0] ?? "";
      const indent = " ".repeat(Math.min(prefix.length, 8));
      const lines: string[] = [];
      let current = prefix;
      let started = false;
      for (const word of line.slice(prefix.length).split(/\s+/u).filter(Boolean)) {
        if (!started) current += word;
        else if (current.length + 1 + word.length <= wrapWidth) current += ` ${word}`;
        else {
          lines.push(current);
          current = indent + word;
        }
        started = true;
      }
      lines.push(current);
      return lines;
    })
    .join("\n");
}

const count = new Intl.NumberFormat("en-US");

function listInput(name: string): string[] {
  return core
    .getInput(name)
    .split(/\r?\n/u)
    .map((line) => line.trim())
    .filter(Boolean);
}

// A release can change several megabytes, mostly in generated files that the review leaves out.
const diffLimit = 32 * 1024 * 1024;
// Below the request size limits of the providers.
const inputLimit = 16 * 1024 * 1024;
// GitHub stops a recursive tree at 100,000 entries, about 25 MiB of JSON.
const treeLimit = 32 * 1024 * 1024;
// Token counts before the review gives up on fitting the diff to max-input-tokens.
const fitAttempts = 4;

interface Fitted {
  diff: string;
  omitted: string[];
}

interface Fit {
  // The reviewed diff, before any file is left out.
  diff: string;
  // The model's input for a part of the diff.
  build: (part: Fitted) => string;
  count: (input: string) => Promise<number>;
  maxInput: number;
  // The bytes of the input around the diff, with every file named as left out.
  overhead: number;
}

// Counts the input and, while the provider counts more than max-input-tokens, leaves out more of
// the largest files and counts again. Each count sets the next cut, so the counts run in turn.
async function fitInput(fit: Fit, part: Fitted, attempt = 1): Promise<{ part: Fitted; input: string }> {
  if (!part.diff.trim()) {
    throw new ReviewSkipped(
      `No changed file fits max-input-tokens (${fit.maxInput}) next to the Quality findings and the file list.`,
    );
  }
  const input = fit.build(part);
  const counted = await fit.count(input);
  if (counted <= fit.maxInput) return { part, input };
  if (attempt === fitAttempts) {
    throw new ReviewSkipped(
      `The provider counted ${counted} input tokens, above the limit of ${fit.maxInput}, after ${fitAttempts} attempts to leave out files.`,
    );
  }
  // Aim a tenth below the limit, at the bytes per token of this input.
  const target = Math.floor((Buffer.byteLength(input) * fit.maxInput * 0.9) / counted) - fit.overhead;
  return fitInput(fit, fitDiff(fit.diff, Math.max(0, target)), attempt + 1);
}

async function review(env: NodeJS.ProcessEnv) {
  if (env.GITHUB_EVENT_NAME !== "pull_request") throw new ReviewSkipped("Reviews run only on pull_request events.");
  const event = parseJson(await readFile(env.GITHUB_EVENT_PATH ?? "", "utf8"), "GitHub event");
  const pr = githubContext(event, env.GITHUB_REPOSITORY);
  const key = core.getInput("api-key");
  if (!key) throw new ReviewSkipped("The provider API key is unavailable.");
  core.setSecret(key);
  const githubToken = core.getInput("github-token", { required: true });
  core.setSecret(githubToken);
  const provider = core.getInput("provider", { required: true });
  const model = core.getInput("model", { required: true });
  const maxInput = positiveInteger("max-input-tokens");
  const maxOutput = positiveInteger("max-output-tokens");
  const publish = core.getBooleanInput("publish-review");
  const repoUrl = `${env.GITHUB_API_URL ?? "https://api.github.com"}/repos/${pr.repository}`;
  const headers = { Authorization: `Bearer ${githubToken}`, "User-Agent": "quality-pr-review" };
  const sarif = core.getInput("sarif");
  const quality = sarif ? await readFindings(env.GITHUB_WORKSPACE ?? process.cwd(), sarif) : null;
  const diffResponse = await request(
    `${repoUrl}/compare/${pr.baseSha}...${pr.headSha}`,
    { headers: { ...headers, Accept: "application/vnd.github.diff" } },
    "GitHub diff",
  );
  const diff = await readBody(diffResponse, diffLimit, "GitHub diff");
  if (!diff.trim()) throw new ReviewSkipped("The pull request diff is empty.");
  const reviewed = filterDiff(diff, [...generatedFiles, ...listInput("exclude")]);
  if (!reviewed.diff.trim()) {
    throw new ReviewSkipped("The pull request changes only generated files, such as builds and lockfiles.");
  }
  // The diff shows only what changed, so the model also gets the files of the head commit. Without
  // them, a file that the diff refers to but does not change looks missing.
  const treeResponse = await request(
    `${repoUrl}/git/trees/${pr.headSha}?recursive=1`,
    { headers: { ...headers, Accept: "application/vnd.github+json" } },
    "GitHub tree",
  );
  const files = listFiles(
    parseJson(await readBody(treeResponse, treeLimit, "GitHub tree"), "GitHub tree"),
    reviewed.reviewed,
    fileListBudget(maxInput),
  );
  // The model gets the names of the files left out, so it neither reviews nor guesses at them.
  const build = (part: Fitted) =>
    JSON.stringify({
      diff: part.diff,
      quality,
      excludedFiles: reviewed.excluded.slice(0, 500),
      omittedFiles: part.omitted.slice(0, 500),
      files,
    });
  // A diff above the limit is not skipped: the largest files are left out until the provider counts
  // no more than max-input-tokens, so a large pull request still gets most of its files reviewed.
  const overhead = Buffer.byteLength(build({ diff: "", omitted: reviewed.reviewed }));
  const { part: fitted, input } = await fitInput(
    {
      diff: reviewed.diff,
      build,
      count: (candidate) => countTokens({ provider, model, key, input: candidate }),
      maxInput,
      overhead,
    },
    fitDiff(reviewed.diff, inputLimit - overhead),
  );
  const answer = await generateReview({ provider, model, key, input, maxOutput });
  core.setOutput("input-tokens", answer.input);
  core.setOutput("output-tokens", answer.output);
  let served = model;
  if (answer.fallback) served = `${model} → ${answer.fallback}`;
  else if (answer.withoutFallback) served = `${model} (without server-side fallback)`;
  const usage = `${provider} / ${served} · ${count.format(answer.input)} input tokens · ${count.format(answer.output)} output tokens`;
  if (!answer.complete || !answer.text.trim()) {
    const stop = answer.stop ? ` It stopped with ${answer.stop}.` : "";
    throw new ReviewSkipped(`The provider did not return a complete text review.${stop} ${usage}.`);
  }
  const left = reviewed.excluded.length;
  const omitted = fitted.omitted.length;
  const context = [
    quality ? `${quality.findings} Quality findings` : "Diff only",
    ...(left ? [`${count.format(left)} generated ${left === 1 ? "file" : "files"} left out`] : []),
    ...(omitted
      ? [`${count.format(omitted)} ${omitted === 1 ? "file" : "files"} not reviewed to fit max-input-tokens`]
      : []),
  ].join(" · ");
  // File names come from the pull request, so they stay literal like the review.
  const names = fitted.omitted.slice(0, 10).map((path) => `<code>${escapeHtml(path)}</code>`);
  const more = omitted > 10 ? ` and ${count.format(omitted - 10)} more` : "";
  const unreviewed = omitted ? `Not reviewed: ${names.join(", ")}${more}.\n\n` : "";
  const heading = `## Quality AI review\n\n${pr.headSha.slice(0, 12)} · ${context}\n\n${unreviewed}`;
  const text = wrap(answer.text.trim());
  const escaped = literal(text);
  // The GitHub review body has a 65,536-character limit.
  const body =
    heading +
    (escaped.length > 60_000 ? `${literal(text.slice(0, 9_000))}\n\nReview text truncated for display.` : escaped) +
    `\n\n<sub>${usage}</sub>`;
  await core.summary.addRaw(body).write();
  if (publish) {
    await request(
      `${repoUrl}/pulls/${pr.number}/reviews`,
      {
        method: "POST",
        headers: { ...headers, "Content-Type": "application/json" },
        body: JSON.stringify({ commit_id: pr.headSha, event: "COMMENT", body }),
      },
      "GitHub review",
    );
  }
}

export async function runReview(env: NodeJS.ProcessEnv): Promise<void> {
  try {
    await review(env);
    core.setOutput("status", "reviewed");
  } catch (error) {
    const skipped = error instanceof ReviewSkipped;
    core.setOutput("status", skipped ? "skipped" : "error");
    const detail = error instanceof Error ? error.message : "Unknown review error.";
    const message = `Quality AI review ${skipped ? "skipped" : "failed"}. ${detail}`;
    core.warning(message);
    await core.summary.addRaw(literal(message)).write();
  }
}
