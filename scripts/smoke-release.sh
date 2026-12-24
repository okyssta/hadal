#!/usr/bin/env bash
# Fresh-extraction smoke test for a packaged TUI/CLI release.
# Usage: scripts/smoke-release.sh [path-to-tarball]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TARBALL="${1:-$(ls -t "$ROOT"/dist/hadal-*.tar.gz | head -1)}"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/hadal-smoke-XXXXXX")"

cleanup() {
    rm -rf "$TMP"
}
trap cleanup EXIT

tar -xzf "$TARBALL" -C "$TMP"
RELEASE="$(find "$TMP" -mindepth 1 -maxdepth 1 -type d -name 'hadal-*' | head -1)"
BIN="$RELEASE/hadal"
[ -x "$BIN" ] || { echo "missing hadal binary in $TARBALL" >&2; exit 1; }
[ -f "$RELEASE/README.md" ] || { echo "missing README.md in $TARBALL" >&2; exit 1; }
[ -f "$RELEASE/docs/TESTING.md" ] || { echo "missing docs in $TARBALL" >&2; exit 1; }

export HADAL_HOME="$TMP/home"
"$BIN" init >/dev/null
"$BIN" version >/dev/null
"$BIN" providers --filter deepseek > "$TMP/providers.txt"
grep -q "shown" "$TMP/providers.txt" || {
    echo "providers command failed" >&2; exit 1; }
"$BIN" doctor >/dev/null
"$BIN" --help > "$TMP/help.txt"
if grep -q "serve" "$TMP/help.txt"; then
    echo "unexpected serve command in CLI help" >&2; exit 1
fi
grep -q "update" "$TMP/help.txt" || { echo "update command missing" >&2; exit 1; }
"$BIN" update --help >/dev/null
echo "smoke ok: $(basename "$TARBALL") init=ok version=ok providers=ok doctor=ok update=ok"
