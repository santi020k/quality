---
quality: minor
---

The reusable pnpm workflow protects the Pawl policy on pull requests. With Pawl 2 it runs the full `pawl check --ci` and then compares the policy and baseline with the base commit using `--since <base> --protect-policy`. A weaker policy or a larger baseline fails unless a reviewer other than the author approves the latest commit. Generated workflows now rerun on `pull_request_review` so that the approval counts. The step fails when the base commit or its history is missing, or when a pull request removes Pawl or moves it back to Pawl 1. Pawl 1 repositories pass with a warning. Set `pawl-policy-protection: required` to require Pawl 2. `docs/pawl-policy-protection.md` describes the contract that Pawl 2 must meet.
