#!/usr/bin/env bash
# Build the release binary and stage a versioned, checksummed tarball under dist/.
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
host=$(rustc -vV | awk '/^host:/{print $2}')
stage="dist/hadal-${version}-${host}"

cargo build --release --locked -p hadal-cli

rm -rf "$stage"
mkdir -p "$stage/docs"
chmod 755 "$stage" "$stage/docs"
install -m 755 target/release/hadal "$stage/hadal"
install -m 644 README.md LICENSE "$stage/"
install -m 644 docs/*.md "$stage/docs/"

tar -C dist -czf "$stage.tar.gz" "$(basename "$stage")"
(cd dist && sha256sum "$(basename "$stage").tar.gz" > "$(basename "$stage").tar.gz.sha256")

echo "$stage.tar.gz"
echo "$stage.tar.gz.sha256"
