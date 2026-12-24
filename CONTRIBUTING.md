# Contributing

Thanks for helping with Hadal. The project is a three-crate Rust workspace:
`hadal-core` (agent loop, providers, tools), `hadal-store` (SQLite) and
`hadal-cli` (the `hadal` binary: a Ratatui terminal UI and CLI).

## Before opening a pull request

```bash
cargo test --workspace
./scripts/package.sh && ./scripts/smoke-release.sh   # when packaging changed
```

For TUI changes, include a TestBackend check and, for layout work, a real
terminal screenshot at 80×24 and a wide size. State what remains unverified.

Keep provider keys, tokens and pairing codes out of the repository, issues and
screenshots. Use `api_key_env` or `api_key_file`; never commit a `config.toml`
or `auth.json` containing a secret.

## Pull requests

- Keep the change focused and describe what was verified, not only what changed.
- Add or update a test for behavior changes; state explicitly what remains
  unverified (real providers, terminals, platforms).
- Update the relevant document under `docs/` when behavior or limits change.
- Do not claim a surface works because it compiles. Include the command or
  screenshot that demonstrates it.

## Commit style

Use an imperative subject, for example `tui: keep the splash centred on resize`
or `tools: add exact-match edit_file`. Avoid squashing unrelated work into one
commit.
