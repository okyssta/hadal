# CI and release builds

## Workflows

- `.github/workflows/ci.yml` runs on pushes to `main`, pull requests and manual
  dispatch. It runs `cargo test --workspace`, builds the release binary, stages
  the tarball and runs `scripts/smoke-release.sh`.
- `.github/workflows/release.yml` runs on `v*` tags and manual dispatch. It
  builds the `hadal` CLI for Linux x86_64/ARM64, macOS Intel/Apple Silicon and
  Windows x86_64, writes a SHA-256 file per archive, and publishes them to the
  GitHub release.

## One-line install

The public repository needs no token and no `sudo`:

```bash
curl -fsSL https://raw.githubusercontent.com/okyssta/hadal/main/scripts/install.sh | sh
```

It selects the latest release asset for your OS/architecture, verifies the
published SHA-256, and installs `hadal` into `~/.local/bin` (override with
`HADAL_INSTALL_DIR`). Pin a release with `HADAL_VERSION=v0.1.0`. On Windows,
use `scripts/install.ps1` instead.

## Manual build

```bash
# Release binary (what the release workflow ships)
cargo build --release --locked -p hadal-cli

# Versioned tarball with docs, then a fresh-extraction smoke test
./scripts/package.sh
./scripts/smoke-release.sh
```
