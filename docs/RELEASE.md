# Release artifact

`scripts/package.sh` builds the CLI and stages a tarball:

```
dist/hadal-0.1.0-aarch64-unknown-linux-gnu/
  hadal
  LICENSE
  README.md
  docs/
    PROVIDERS.md
    TESTING.md
    ...
dist/hadal-0.1.0-aarch64-unknown-linux-gnu.tar.gz
dist/hadal-0.1.0-aarch64-unknown-linux-gnu.tar.gz.sha256
```

The target triple comes from `rustc -vV`. The published GitHub release attaches
the same archive per platform, plus a Windows zip.

## Build and verify

```bash
./scripts/package.sh
sha256sum -c dist/hadal-*.tar.gz.sha256
./scripts/smoke-release.sh
```

## Install

```bash
tar -xzf hadal-0.1.0-*.tar.gz
install -m 0755 hadal-0.1.0-*/hadal ~/.local/bin/hadal
hadal
```

The TUI creates `~/.hadal` on first run, or uses `HADAL_HOME` when set. Add a
provider key with `/connect`; keys live in `HADAL_HOME/auth.json` (0600).

## What was verified for this artifact

- `cargo test --workspace --locked` passes.
- `cargo build --release --locked -p hadal-cli` produces the single `hadal`
  binary.
- The packaged tarball unpacks, `hadal --version` reports the workspace version,
  and the TUI splash is checked at 80×24 and 120×40 in Windows Terminal.
- `scripts/smoke-release.sh` checks the unpacked binary and version.

## What it is not

- No server, web app, desktop client, mobile app or container image ships in the
  TUI-only cut.
- No auto-updater, code signing or notarization.
- No bundled model, provider key or OAuth login. Subscription presets need a
  token supplied by the operator.
- The artifact is built for the host that runs `package.sh`; cross-compilation is
  handled by the release workflow, not locally.
