# Change files

Every change that users notice gets a file here. Create one with:

```sh
quality release add minor --package quality --message "What changed for the user."
```

Use `quality` for the CLI and the GitHub Action, and `site` for the website. For a
pull request that needs no release, run `quality release add --empty`.
`quality release version` consumes these files and writes the changelog.
See the [release guide](../RELEASING.md).
