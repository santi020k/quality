import { readFile } from "node:fs/promises";
import * as core from "@actions/core";
import { object, parseJson, ReviewSkipped, readBody, readFindings, request, string } from "./data.js";
import { generateReview } from "./providers.js";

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
function literal(text: string): string {
  return `<pre>${text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;")}</pre>`;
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
  const diff = await readBody(diffResponse, 256 * 1024, "GitHub diff");
  if (!diff.trim()) throw new ReviewSkipped("The pull request diff is empty.");
  const answer = await generateReview({
    provider,
    model,
    key,
    input: JSON.stringify({ diff, quality }),
    maxInput,
    maxOutput,
  });
  core.setOutput("input-tokens", answer.input);
  core.setOutput("output-tokens", answer.output);
  const usage = `${provider} / ${model} · ${count.format(answer.input)} input tokens · ${count.format(answer.output)} output tokens`;
  if (!answer.complete || !answer.text.trim()) {
    throw new ReviewSkipped(`The provider did not return a complete text review. ${usage}.`);
  }
  const context = quality ? `${quality.findings} Quality findings` : "Diff only";
  const heading = `## Quality AI review\n\n${pr.headSha.slice(0, 12)} · ${context}\n\n`;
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
