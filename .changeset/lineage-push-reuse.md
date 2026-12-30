---
"quality": minor
"site": patch
---

The parallel hook helper can reuse a passing whole-tree check on the next verified push to the same branch when only declared independent files changed (`pushKey({lineage: true})`). `verifiedPushBranch(cwd, env, record)` returns the destination branch of that verified fast-forward update so captures can be shared across local branch names, but it is not proof of clean inputs by itself. With `explain: true`, `cachedCheck` states why each check ran live or was reused. `passTime` dates a fresh pass from older evidence, such as reused screenshots, so `maxAge` and lineage reuse never make old inputs look newer. An optional `onReuse` callback verifies each reused pass against current references before it counts. Only a status of 0 keeps the original pass time, and only then does lineage evidence move to the new commit. Pass `maxAge: null` to reuse verified evidence without expiry. Numeric windows keep their behavior, and records with a zero, future or out-of-range time are never reused. Failed `quality ci local` and hook runs now end with the stopping step, the number of later steps that did not run and a rerun for that step only. Runs of two or more steps also name the slowest step.

Compare local hook runs with a time budget using `quality ci history --hook pre-push --budget-seconds 900`. Only complete passing runs count. Runs that reach or exceed the limit show the slowest step and its share of elapsed time.
