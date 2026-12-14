# Docker

Hadal ships a multi-stage Dockerfile and Compose file for a VPS or home host.

```bash
docker compose up -d --build
docker compose logs -f hadal
```

The logs print the web URL and a one-time pairing code. Open
`http://<host>:8788/`, pair, then use the same URL from the desktop or Android
client.

## Fast local image

The default Dockerfile compiles the workspace inside the image, which is slow on
a small VPS. For a local image that matches the current checkout, build the
binary on the host and package it (the runtime base is Ubuntu 24.04, so the host
glibc must not be newer than 2.39):

```bash
DOCKER_HOST=unix:///var/run/docker.sock ./deploy/build-prebuilt-image.sh
docker run -d --name hadal -p 8788:8788 -v hadal-data:/data hadal:0.1.0
```

`deploy/Dockerfile.prebuilt` copies only `target/release/hadal`; the script
rebuilds it first. This is the fastest path after a source change and is how the
current image was verified. The default `Dockerfile` remains the reproducible
multi-stage build.

On a daemon started with `--bridge=none` (the reference host), the source build
needs host networking for apt/cargo DNS and legacy Builder because the static
CLI has no `buildx`:

```bash
DOCKER_BUILDKIT=0 docker build --network=host -t hadal:source .
```

## What the image contains

- Debian bookworm-slim runtime for the default `Dockerfile`; Ubuntu 24.04 for
  `Dockerfile.prebuilt`, non-root user `hadal` (uid 10001).
- `/usr/local/bin/hadal` built from this checkout with `cargo build --release`.
- `/data` volume holds `config.toml`, `hadal.db`, the workspace and secrets.
- `HADAL_HOME=/data`, `HOME=/data`; the entrypoint copies the example config on
  first start and runs `hadal serve --host 0.0.0.0 --port 8788`.
- Healthcheck: `GET /api/health` every 30 s.

## Configuration

Edit `/data/config.toml` inside the volume, or mount one:

```bash
docker run -d --name hadal \
  -p 8788:8788 \
  -v "$PWD/config.toml:/data/config.toml:ro" \
  -v hadal-data:/data \
  -e OPENAI_API_KEY=... \
  hadal:0.1.0
```

Provider keys are environment variables referenced by `api_key_env`; never put
a key in `config.toml`. For a public host put Caddy/nginx with TLS in front and
keep `trust_loopback = false`.

A bind-mounted data directory must be writable by uid 10001:

```bash
sudo chown -R 10001:10001 /srv/hadal
```

## Verified

- Current image `hadal:0.1.0`, ID
  `sha256:539bc9871c8dc615ab5cef84509b86ec71bcb66029b8d8bb4a671d3dd6760e5e`,
  built from the current tree with `deploy/build-prebuilt-image.sh` (Ubuntu
  24.04 base). It runs as uid 10001, `GET /api/health` returned
  `{"status":"ok","version":"0.1.0","pairing_required":true}`, and `hadal
  version` reported 0.1.0 with `/data` as the home.
- The default multi-stage `Dockerfile` also built at the current tree as
  `hadal:source`, ID
  `sha256:8ef91dae4e1aa0503ebbb112bd70c26574e1e41b79d769ee1451d9daed5d9552`
  (rust:1.99 builder → Debian bookworm runtime). It runs as uid 10001, served
  `/api/health` with status ok and reported 0.1.0 with `/data` as the home.
- The reference daemon was started with `--bridge=none`, so both builds and
  verification used `--network=host`. Port publishing is expected to work on a
  normal daemon but was not exercised there.
- The database, config and workspace live on the `/data` volume; a container
  restart kept them and the gateway came back healthy.

## Limits

- No image is published to a registry; build locally.
- No Tauri/desktop/mobile binary in the image; those are separate clients.
- The image does not include the Android APK or the egui desktop client.
- No TLS, reverse proxy or automatic HTTPS inside the image; use Caddy/nginx or
  a tunnel in front.
- No multi-arch build automation; the image targets the host architecture.
- No health-based restart policy beyond Compose's `restart: unless-stopped`.
- The entrypoint does not edit provider config; operators must supply keys and
  provider blocks.
