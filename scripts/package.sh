#!/usr/bin/env bash
# Build release binaries and stage a versioned, checksummed tarball under dist/.
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
host=$(rustc -vV | awk '/^host:/{print $2}')
stage="dist/hadal-${version}-${host}"

cargo build --release -p hadal-cli
# full workspace build (server+desktop) only when explicitly requested:
if [ "${HADAL_PACKAGE_FULL:-0}" = "1" ]; then
  cargo build --release --workspace
  cargo build --release --manifest-path apps/desktop-native/Cargo.toml
fi

rm -rf "$stage"
mkdir -p "$stage/docs" "$stage/deploy"
install -m 755 target/release/hadal "$stage/hadal"
[ -f apps/desktop-native/target/release/hadal-desktop ] && install -m 755 apps/desktop-native/target/release/hadal-desktop "$stage/hadal-desktop" || true
install -m 755 deploy/install.sh "$stage/install.sh"
install -m 644 README.md LICENSE "$stage/"
install -m 644 deploy/config.example.toml deploy/Caddyfile deploy/hadal.service deploy/env.example "$stage/deploy/"
install -m 644 docs/*.md "$stage/docs/"
if [ -f dist/hadal-android.apk ]; then
  install -m 644 dist/hadal-android.apk "$stage/"
fi

tar -C dist -czf "$stage.tar.gz" "$(basename "$stage")"
(cd dist && sha256sum "$(basename "$stage").tar.gz" > "$(basename "$stage").tar.gz.sha256")

echo "$stage.tar.gz"
echo "$stage.tar.gz.sha256"
