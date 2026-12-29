import assert from "node:assert/strict";
import test from "node:test";
import { checkGitHubPush } from "../crates/quality-cli/templates/parallel-hooks.mjs";

test("HTTPS preflight verifies the target, write access and workflow scope without a push", () => {
  const target = { repository: "owner/project", workflows: true };
  const execute =
    (permission, scopes = "") =>
    (command, args, options) => {
      assert.equal(command, "gh");
      assert.deepEqual(args.slice(0, 5), ["api", "--hostname", "github.com", "--include", "repos/owner/project"]);
      assert.equal(options.timeout, 15000);
      return `HTTP/2.0 200 OK\r\n${scopes}\r\n\r\nOwner/Project\t${permission}\n`;
    };
  checkGitHubPush(target, execute(true, "X-Oauth-Scopes: repo, workflow"));
  checkGitHubPush({ ...target, workflows: false }, execute(true));
  for (const scope of ["", "X-OAuth-Scopes: repo", "X-OAuth-Scopes: workflow-read"]) {
    assert.throws(() => checkGitHubPush(target, execute(true, scope)), /workflow scope/u);
  }
  assert.throws(() => checkGitHubPush(target, execute(false)), /push access/u);
  assert.throws(() => checkGitHubPush(target, () => "other/repo\ttrue"), /push access/u);
  assert.throws(
    () =>
      checkGitHubPush(target, () => {
        throw new Error("private details");
      }),
    {
      message: "Could not verify GitHub push access. Check gh auth status for github.com.",
    },
  );
  assert.throws(() => checkGitHubPush({ ...target, repository: "other/.." }, execute(true)), /owner/u);
  assert.throws(() => checkGitHubPush({ repository: target.repository }, execute(true)), /workflows/u);
});
