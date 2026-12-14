#!/usr/bin/env sh
# Hadal one-line installer for Linux and macOS.
#
#   curl -fsSL https://raw.githubusercontent.com/okyssta/hadal/main/scripts/install.sh | sh
#
# Downloads the latest GitHub release tarball for this OS/architecture,
# verifies its SHA-256, extracts the `hadal` binary, and installs it to
# ~/.local/bin (no sudo needed). Set HADAL_INSTALL_DIR to override.
# Set HADAL_VERSION=v0.1.0 to pin a specific release.
set -eu

REPO="${HADAL_REPO:-okyssta/hadal}"
VERSION="${HADAL_VERSION:-latest}"
INSTALL_DIR="${HADAL_INSTALL_DIR:-$HOME/.local/bin}"

os="$(uname -s)"
arch="$(uname -m)"
case "$os" in
    Linux)  triple_os="unknown-linux-gnu" ;;
    Darwin) triple_os="apple-darwin" ;;
    *) echo "unsupported OS: $os (use install.ps1 on Windows)" >&2; exit 1 ;;
esac
case "$arch" in
    x86_64|amd64) triple_arch="x86_64" ;;
    arm64|aarch64) triple_arch="aarch64" ;;
    *) echo "unsupported architecture: $arch" >&2; exit 1 ;;
esac
target="${triple_arch}-${triple_os}"

if [ "$VERSION" = "latest" ]; then
    api="https://api.github.com/repos/${REPO}/releases/latest"
else
    api="https://api.github.com/repos/${REPO}/releases/tags/${VERSION}"
fi

echo "🐡 hadal — fetching latest release for ${target}…"
json="$(curl -fsSL -H "Accept: application/vnd.github+json" "$api")" || {
    echo "could not read ${REPO} releases" >&2; exit 1
}

asset="$(printf '%s' "$json" | python3 -c '
import json, re, sys
target = sys.argv[1]
assets = json.load(sys.stdin).get("assets", [])
pat = re.compile(r"^hadal-.*-" + re.escape(target) + r"\.(tar\.gz|zip)$")
for a in assets:
    if pat.match(a.get("name", "")):
        print(a["name"]); break
' "$target")"
[ -n "$asset" ] || { echo "no release asset for ${target} yet" >&2; exit 1; }

tag="$(printf '%s' "$json" | python3 -c 'import json,sys; print(json.load(sys.stdin)["tag_name"])')"
base="https://github.com/${REPO}/releases/download/${tag}"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "downloading ${asset} (${tag})…"
curl -fsSL -o "$tmp/$asset" "$base/$asset"
if curl -fsSL -o "$tmp/$asset.sha256" "$base/$asset.sha256" 2>/dev/null; then
    (cd "$tmp" && sha256sum -c "$asset.sha256" >/dev/null) || {
        # macOS ships `shasum -a 256` instead of sha256sum
        (cd "$tmp" && shasum -a 256 -c "$asset.sha256" >/dev/null) || {
            echo "checksum verification FAILED" >&2; exit 1; }
    }
    echo "checksum ok"
else
    echo "warning: no published SHA-256 for ${asset}" >&2
fi

case "$asset" in
    *.tar.gz) tar -xzf "$tmp/$asset" -C "$tmp" ;;
    *.zip)    python3 -c 'import zipfile,sys; zipfile.ZipFile(sys.argv[1]).extractall(sys.argv[2])' "$tmp/$asset" "$tmp" ;;
esac
bin="$(find "$tmp" -name hadal -type f | head -1)"
[ -n "$bin" ] && [ -x "$bin" ] || { echo "hadal binary not found in archive" >&2; exit 1; }

mkdir -p "$INSTALL_DIR"
install -m 0755 "$bin" "$INSTALL_DIR/hadal"
echo "installed: $INSTALL_DIR/hadal"
case ":$PATH:" in
    *":$INSTALL_DIR:"*) ;;
    *) echo "note: add $INSTALL_DIR to your PATH to run \`hadal\`" ;;
esac
echo "run: hadal            (opens the TUI)"
echo "     hadal auth <provider>   (store a key, e.g. deepseek, groq, commandcode)"
