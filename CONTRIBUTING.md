# Contributing

Thanks for helping with Hadal. The project is a Rust workspace with a native
egui desktop client in `apps/desktop-native` and a WebView Android shell in
`apps/android`.

## Before opening a pull request

```bash
cargo test --workspace
cargo test --manifest-path apps/desktop-native/Cargo.toml
```

For UI or channel changes, also run the browser suites described in
`apps/web/tests/README.md`. For packaging changes, run
`./scripts/smoke-release.sh`.

Keep provider keys, device tokens, pairing codes and channel secrets out of the
repository, issues and screenshots. Use `api_key_env` or `api_key_file`; never
commit a `config.toml` containing a secret.

## Pull requests

- Keep the change focused and describe what was verified, not only what changed.
- Add or update a test for behavior changes; state explicitly what remains
  unverified (real providers, devices, macOS/iOS, public TLS).
- Update the relevant document under `docs/` when behavior or limits change.
- Do not claim a surface works because it compiles. Include the command or
  screenshot that demonstrates it.

## Commit style

Use an imperative subject, for example `gateway: reject duplicate channel
events` or `tools: add exact-match edit_file`. Avoid squashing unrelated work
into one commit.
