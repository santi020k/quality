# Deploy performance

## Long-running phases

`quality deploy run` can report a phase that is taking longer than expected:

```sh
quality deploy run --warn-after 120
```

With `--warn-after <SECONDS>`, Quality prints a notice on standard error when the shared
build, a publish step, or a production check is still running after that many seconds. It
repeats the notice at the same interval until the phase ends:

```text
[api, web] Still running the build after 120s. Publication continues.
[web] Still running publish step 1 after 240s. Publication continues.
[docs] Still running the check after 120s. Publication continues.
```

- The notice is information only. It never stops, retries, or fails a build, step, or
  check, and the exit code is unchanged.
- It names only the phase, the step number, and target IDs from `quality.yml`. It never
  includes a command, its arguments, output, URLs, or environment values.
- It always goes to standard error, so `--format json` keeps standard output for the report.
- The timer stops as soon as its phase finishes, so no notice follows a finished phase.
- Without the option, or when a phase finishes in time, nothing is printed. The value must
  be at least 1.

Each phase is still recorded once, with its full duration, in `QUALITY_DEPLOY_TIMINGS` and
the GitHub step summary.
