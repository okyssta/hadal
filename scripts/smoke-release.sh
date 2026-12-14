#!/usr/bin/env bash
# Fresh-extraction smoke test for a packaged release.
# Usage: scripts/smoke-release.sh [path-to-tarball]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TARBALL="${1:-$(ls -t "$ROOT"/dist/hadal-*.tar.gz | head -1)}"
PORT="${SMOKE_PORT:-8799}"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/hadal-smoke-XXXXXX")"
PID=""

cleanup() {
    if [ -n "$PID" ]; then
        kill "$PID" 2>/dev/null || true
        wait "$PID" 2>/dev/null || true
    fi
    rm -rf "$TMP"
}
trap cleanup EXIT

tar -xzf "$TARBALL" -C "$TMP"
RELEASE="$(find "$TMP" -mindepth 1 -maxdepth 1 -type d -name 'hadal-*' | head -1)"
BIN="$RELEASE/hadal"
[ -x "$BIN" ] || { echo "missing hadal binary in $TARBALL" >&2; exit 1; }
[ -f "$RELEASE/hadal-desktop" ] || { echo "missing hadal-desktop" >&2; exit 1; }
[ -f "$RELEASE/hadal-android.apk" ] || { echo "missing hadal-android.apk" >&2; exit 1; }

HADAL_HOME="$TMP/home" "$BIN" init >/dev/null
HADAL_HOME="$TMP/home" "$BIN" serve --port "$PORT" --pairing-code SMOKE-TEST >"$TMP/serve.log" 2>&1 &
PID=$!
for _ in $(seq 1 100); do
    if curl -fsS "http://127.0.0.1:$PORT/api/health" >/dev/null 2>&1; then
        break
    fi
    sleep 0.1
done
HEALTH="$(curl -fsS "http://127.0.0.1:$PORT/api/health")"
echo "$HEALTH" | grep -q '"status":"ok"' || { echo "health failed: $HEALTH" >&2; exit 1; }
curl -fsS -o "$TMP/ui.html" "http://127.0.0.1:$PORT/"
grep -q '<title>Hadal' "$TMP/ui.html" || { echo "UI did not render" >&2; exit 1; }
curl -fsS -o /dev/null "http://127.0.0.1:$PORT/manifest.webmanifest"
curl -fsS -o /dev/null "http://127.0.0.1:$PORT/sw.js"
"$BIN" version >/dev/null
echo "smoke ok: $(basename "$TARBALL") health=ok ui=ok manifest=ok sw=ok"
