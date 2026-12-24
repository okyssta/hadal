#!/usr/bin/env bash
# Fresh-extraction smoke test for a packaged release.
# Usage: scripts/smoke-release.sh [path-to-tarball]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TARBALL="${1:-$(ls -t "$ROOT"/dist/hadal-*.tar.gz | head -1)}"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/hadal-smoke-XXXXXX")"
cleanup() { rm -rf "$TMP"; }
trap cleanup EXIT

tar -xzf "$TARBALL" -C "$TMP"
RELEASE="$(find "$TMP" -mindepth 1 -maxdepth 1 -type d -name 'hadal-*' | head -1)"
BIN="$RELEASE/hadal"
[ -x "$BIN" ] || { echo "missing hadal binary in $TARBALL" >&2; exit 1; }

VERSION="$("$BIN" --version)"
echo "$VERSION" | grep -q '^hadal ' || { echo "unexpected version output: $VERSION" >&2; exit 1; }

echo "smoke ok: $(basename "$TARBALL") version=$VERSION"
