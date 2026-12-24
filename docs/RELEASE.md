# Release artifact

`scripts/package.sh` builds the CLI and stages a tarball:

```
dist/hadal-0.1.0-aarch64-unknown-linux-gnu/
  hadal                 TUI/CLI binary
  LICENSE
  README.md
  docs/
    ARCHITECTURE.md
    PROVIDERS.md
    TESTING.md
    ...
dist/hadal-0.1.0-aarch64-unknown-linux-gnu.tar.gz
dist/hadal-0.1.0-aarch64-unknown-linux-gnu.tar.gz.sha256
```

The target triple comes from `rustc -vV`; building on x86_64 produces an
`x86_64-unknown-linux-gnu` artifact. Everything is compiled into the single
`hadal` binary; there is no separate asset directory or runtime.

## Build and verify

```bash
./scripts/package.sh
sha256sum -c dist/hadal-*.tar.gz.sha256
./scripts/smoke-release.sh
```

The smoke test extracts the tarball into a fresh temporary directory, runs
`hadal init`, `version`, `providers --filter deepseek`, `doctor` and `--help`,
and checks that the removed `serve` command is not advertised.

## Install

The release workflow publishes per-platform archives to GitHub Releases. The
one-line installers (`scripts/install.sh` for Linux/macOS, `scripts/install.ps1`
for Windows) download the matching asset, verify its SHA-256 and install
`hadal` for the current user. No root or background service is required.

```bash
curl -fsSL https://www.hadal.run/install.sh | sh
```

To run a local tarball directly:

```bash
tar -xzf hadal-0.1.0-*.tar.gz
./hadal-0.1.0-*/hadal
```

## Updating

`hadal update` (or `/update` in the TUI) reads the latest GitHub release, and if
its version is higher than the running one, downloads the asset for this
platform, checks its SHA-256 and replaces the running binary. Restart to use it.
`hadal update --check` and `/update check` only look; `--force` reinstalls.

## Publishing a release

A change reaches `hadal update` only through a release with a higher version:

1. In a PR, raise `version` in `Cargo.toml` and move the changelog's Unreleased
   entries under that version.
2. After it is merged, run `./scripts/release.ps1`. It tags `origin/main` with
   that version and pushes the tag; the release workflow builds and publishes
   every platform.

## What was verified for this artifact

- `cargo test --workspace`: all workspace tests pass.
- The packaged tarball passes `scripts/smoke-release.sh`.
- `hadal doctor` reads the packaged config and reports unconfigured provider
  keys rather than failing.

## What it is not

- No desktop, web, mobile or gateway server. Hadal ships only the TUI and CLI.
- No code signing.
- No bundled model, provider key or OAuth login. Subscription presets still need
  a token supplied by the operator.
- The artifact is built for the host that runs `package.sh`; cross-compilation
  for local packaging is not configured (CI builds the other platforms).
