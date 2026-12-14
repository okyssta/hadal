#!/usr/bin/env bash
# Build the fast local image from the host binary.
# Requires a working Docker daemon reachable through DOCKER_HOST.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TAG="${1:-hadal:0.1.0}"
DOCKER_BIN="${DOCKER_BIN:-docker}"

cd "$ROOT"
cargo build --release -p hadal-cli
cp target/release/hadal deploy/hadal-bin
trap 'rm -f deploy/hadal-bin' EXIT
"$DOCKER_BIN" build --network=host -f deploy/Dockerfile.prebuilt -t "$TAG" .
"$DOCKER_BIN" image inspect "$TAG" --format '{{.Id}} {{.Created}}'
