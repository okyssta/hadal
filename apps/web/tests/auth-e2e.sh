#!/usr/bin/env bash
# Run the browser suite against a gateway that requires pairing.
# Creates a throwaway home, disables loopback trust, starts the gateway on an
# unused port, runs the suite with PAIR_CODE set, then cleans up.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
PORT="${AUTH_PORT:-8794}"
CODE="AUTH-E2E"
HOME_DIR="$(mktemp -d "${TMPDIR:-/tmp}/hadal-auth-e2e-XXXXXX")"

cleanup() {
  kill "${PID:-}" 2>/dev/null || true
  wait "${PID:-}" 2>/dev/null || true
  rm -rf "$HOME_DIR"
}
trap cleanup EXIT

cp "$ROOT/testhome/config.toml" "$HOME_DIR/config.toml"
cp -r "$ROOT/testhome/plugins" "$HOME_DIR/plugins"
sed -i \
  -e "s|^port = 8788$|port = $PORT|" \
  -e "s|^trust_loopback = true$|trust_loopback = false|" \
  -e "s|^workspace = \".*\"$|workspace = \"$HOME_DIR/workspace\"|" \
  "$HOME_DIR/config.toml"

cd "$ROOT"
HADAL_HOME="$HOME_DIR" DISPLAY="${DISPLAY:-:101}" \
  ./target/release/hadal serve --pairing-code "$CODE" >"$HOME_DIR/gateway.log" 2>&1 &
PID=$!

for _ in $(seq 1 100); do
  if curl -fsS "http://127.0.0.1:$PORT/api/health" >/dev/null 2>&1; then
    break
  fi
  sleep 0.2
done
if ! curl -fsS "http://127.0.0.1:$PORT/api/health" >/dev/null 2>&1; then
  echo "gateway did not start; log follows" >&2
  cat "$HOME_DIR/gateway.log" >&2
  exit 1
fi

PAIR_CODE="$CODE" node "$ROOT/apps/web/tests/web-e2e.mjs" "http://127.0.0.1:$PORT"
