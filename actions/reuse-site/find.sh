#!/usr/bin/env bash
set -euo pipefail
# Only the successful producer on the same repository's main branch can supply
# build evidence. A later docs commit, a manual run or an expired upload rebuilds.
[[ "$GITHUB_EVENT_NAME" == workflow_run && "$GITHUB_REF" == refs/heads/main ]] || exit 0
[[ "$TARGET" =~ ^[a-z0-9_-]+$ && "$DIRECTORY" =~ ^[a-zA-Z0-9_./-]+$ && "$DIRECTORY" != /* && "$DIRECTORY" != *..* ]]
[[ ! -e "$DIRECTORY" && ! -L "$DIRECTORY" && "$(git rev-parse HEAD)" == "$GITHUB_SHA" ]] || exit 0
if ! jq -e --arg repo "$GITHUB_REPOSITORY" --arg sha "$GITHUB_SHA" --arg path "$PRODUCER" '
  .workflow_run | .head_repository.full_name == $repo and .head_branch == "main" and
  .head_sha == $sha and .path == $path and .conclusion == "success" and
  (.event == "push" or .event == "workflow_dispatch")
' "$GITHUB_EVENT_PATH" >/dev/null; then exit 0; fi
run=$(jq -r .workflow_run.id "$GITHUB_EVENT_PATH")
attempt=$(jq -r .workflow_run.run_attempt "$GITHUB_EVENT_PATH")
[[ "$run" =~ ^[1-9][0-9]*$ && "$attempt" =~ ^[1-9][0-9]*$ ]]
if ! list=$(gh api "repos/$GITHUB_REPOSITORY/actions/runs/$run/artifacts?per_page=100"); then
  echo "Artifact lookup unavailable. Building locally."
  exit 0
fi
jq -r --arg prefix "quality-$TARGET-$attempt-" '
  select(.total_count == (.artifacts | length)) |
  [.artifacts[] | select(.expired == false and (.name[:($prefix | length)] == $prefix)) |
    {id, digest: .name[($prefix | length):]}] |
  select(length == 1) | .[0] |
  select((.id | type == "number" and . > 0 and . == floor) and
         (.digest | length == 64 and test("^[0-9a-f]+$"))) |
  "id=\(.id)\ndigest=\(.digest)"
' <<< "$list" >> "$GITHUB_OUTPUT"
