# CI and release builds

## Workflows

- `.github/workflows/ci.yml` runs on pushes to `main`, pull requests and manual
  dispatch. It installs the Linux windowing libraries needed by eframe and runs
  `cargo test --workspace` plus the native desktop test.
- `.github/workflows/build.yml` runs on pushes to `main`, tags matching `v*`,
  and manual dispatch. It builds the signed Android APK and the Linux x86_64 and
  aarch64 server/desktop tarballs, and uploads all as workflow artifacts. On a `v*` tag
  it publishes a GitHub release with the tarball, APK, desktop binary and
  SHA-256 files.

## One-line install from a private release

The repository is private, so the installer needs a token with repository read
access. Export one locally, then pipe the installer through `sudo`:

```bash
export GH_TOKEN="$(gh auth token)"
curl -fsSL -H "Authorization: Bearer $GH_TOKEN" \
  https://raw.githubusercontent.com/okyssta/hadal-agent/main/scripts/install-remote.sh \
  | sudo -E bash
```

The script selects `hadal-*-<uname -m>-unknown-linux-gnu.tar.gz` from the latest
release, verifies its published SHA-256, and runs the packaged `install.sh`.

## Manual build

```bash
# Android (requires JDK 17, Android SDK 35, build-tools 35.0.0)
ANDROID_SDK_ROOT="$ANDROID_HOME" ./apps/android/build.sh

# Linux server + desktop + tarball
./scripts/package.sh
./scripts/smoke-release.sh
```

The Android build script uses a local debug keystore for a sideload APK; it is
not a Play Store signing setup. Desktop binaries are built for Linux x86_64 and aarch64; macOS/Windows
packaging is not configured yet.
