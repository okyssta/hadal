# Contributing

Thanks for helping with Hadal. The project is a Rust workspace with three
crates (`hadal-core`, `hadal-store`, `hadal-cli`) that build one `hadal`
binary: a terminal UI and CLI.

## Before opening a pull request

```bash
cargo test --workspace
./scripts/package.sh
./scripts/smoke-release.sh
```

Keep provider keys and auth tokens out of the repository, issues and
screenshots. Use `api_key_env` or `api_key_file`; never commit a `config.toml`
or `auth.json` containing a secret.

## Pull requests

- Keep the change focused and describe what was verified, not only what changed.
- Add or update a test for behavior changes; state explicitly what remains
  unverified (real providers, macOS/Windows).
- Update the relevant document under `docs/` when behavior or limits change.
- Do not claim a surface works because it compiles. Include the command or
  screenshot that demonstrates it.

## Commit style

Use an imperative subject, for example `tools: add exact-match edit_file` or
`tui: keep the status bar compact`. Avoid squashing unrelated work into one
commit.
