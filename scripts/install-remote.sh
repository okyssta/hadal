#!/usr/bin/env bash
# One-line installer for a published Hadal release from a private repository.
#
# Public repository: use scripts/install.sh instead.
#   GH_TOKEN=... curl -fsSL https://raw.githubusercontent.com/okyssta/hadal/main/scripts/install-remote.sh | bash
#
# The script reads GH_TOKEN (or GITHUB_TOKEN), selects the Linux tarball for
# this machine's architecture from the latest GitHub release, verifies its
# SHA-256 when published, and installs `hadal` to ~/.local/bin.
set -euo pipefail

REPO="${HADAL_REPO:-okyssta/hadal}"
TOKEN="${GH_TOKEN:-${GITHUB_TOKEN:-}}"
ARCH="$(uname -m)"
OS="$(uname -s)"
case "$OS" in
    Linux)  OST="unknown-linux-gnu" ;;
    Darwin) OST="apple-darwin" ;;
    *) echo "unsupported OS for install-remote.sh: $OS (use install.ps1 on Windows)" >&2; exit 1 ;;
esac
case "$ARCH" in
    x86_64|amd64) ARCH="x86_64" ;;
    arm64|aarch64) ARCH="aarch64" ;;
    *) echo "unsupported architecture: $ARCH" >&2; exit 1 ;;
esac
TARGET="${ARCH}-${OST}"

AUTH=()
if [ -n "$TOKEN" ]; then
    AUTH=(-H "Authorization: Bearer ${TOKEN}")
fi
API="https://api.github.com/repos/${REPO}/releases/latest"
JSON="$(curl -fsSL "${AUTH[@]}" -H "Accept: application/vnd.github+json" "$API")" || {
    echo "could not read ${REPO} releases; set GH_TOKEN for a private repository" >&2
    exit 1
}

ASSET="$(printf '%s' "$JSON" | python3 -c '
import json, re, sys
arch = sys.argv[1]
assets = json.load(sys.stdin).get("assets", [])
pattern = re.compile(r"^hadal-.*-" + re.escape(arch) + r"\\.(tar\\.gz|zip)$")
for asset in assets:
    if pattern.match(asset.get("name", "")):
        print(asset["name"])
        break
' "$TARGET")"
if [ -z "$ASSET" ]; then
    echo "no release tarball for ${TARGET} in the latest release" >&2
    exit 1
fi

TMP="$(mktemp -d "${TMPDIR:-/tmp}/hadal-install-XXXXXX")"
cleanup() { rm -rf "$TMP"; }
trap cleanup EXIT

TAG="$(printf '%s' "$JSON" | python3 -c 'import json,sys; print(json.load(sys.stdin)["tag_name"])')"
URL="https://github.com/${REPO}/releases/download/${TAG}/${ASSET}"
curl -fsSL "${AUTH[@]}" -o "$TMP/$ASSET" "$URL"
if curl -fsSL "${AUTH[@]}" -o "$TMP/$ASSET.sha256" "${URL}.sha256" 2>/dev/null; then
    (cd "$TMP" && sha256sum -c "$ASSET.sha256")
else
    echo "warning: release has no published SHA-256 for $ASSET" >&2
fi

case "$ASSET" in
    *.tar.gz) tar -xzf "$TMP/$ASSET" -C "$TMP" ;;
    *.zip) python3 -c 'import zipfile,sys; zipfile.ZipFile(sys.argv[1]).extractall(sys.argv[2])' "$TMP/$ASSET" "$TMP" ;;
esac
BIN="$(find "$TMP" -name hadal -type f | head -1)"
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "hadal binary not found in archive" >&2; exit 1; }

INSTALL_DIR="${HADAL_INSTALL_DIR:-$HOME/.local/bin}"
mkdir -p "$INSTALL_DIR"
install -m 0755 "$BIN" "$INSTALL_DIR/hadal"
echo "installed: $INSTALL_DIR/hadal"
echo "run: hadal   (the TUI; /connect adds a provider key)"
