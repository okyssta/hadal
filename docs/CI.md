# CI and release builds

## Workflows

- `.github/workflows/ci.yml` runs on pushes to `main`, pull requests and manual
  dispatch. It runs `cargo test --workspace --locked` and a release build of
  `hadal-cli`.
- `.github/workflows/release.yml` runs on tags matching `v*` and manual
  dispatch. It builds the CLI matrix (Linux x86_64/ARM64, macOS Intel/Apple
  Silicon, Windows x86_64), stages a tarball or zip with `hadal`, `README.md`
  and `LICENSE`, publishes SHA-256 files, and attaches them to the GitHub
  release.

## One-line install

```bash
curl -fsSL https://raw.githubusercontent.com/okyssta/hadal/main/scripts/install.sh | sh
```

```powershell
irm https://raw.githubusercontent.com/okyssta/hadal/main/scripts/install.ps1 | iex
```

The installers select the asset for the current OS/architecture, verify the
published SHA-256, and put `hadal` on `PATH`. `scripts/install-remote.sh` is the
same flow for a private repository with `GH_TOKEN`.

## Manual build

```bash
./scripts/package.sh
./scripts/smoke-release.sh
```

`package.sh` builds `hadal-cli`, stages the binary with the docs, and writes
`dist/hadal-<version>-<host>.tar.gz` plus its SHA-256. Only the CLI matrix is
packaged; there is no server, desktop or mobile artifact.
