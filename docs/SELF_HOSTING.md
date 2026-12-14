# Self-hosting Hadal

Hadal is one binary plus a data directory. It runs on a laptop, a VPS or a container.

## 1. Build and install

From a release tarball (`docs/RELEASE.md`):

```bash
tar -xzf hadal-0.1.0-*.tar.gz
cd hadal-0.1.0-*
sudo ./install.sh
sudoedit /etc/hadal/env
sudoedit /var/lib/hadal/config.toml
sudo systemctl enable --now hadal
```

Installer evidence: the release tarball was unpacked into a privileged Ubuntu
24.04 container running systemd 255 as PID 1, `install.sh` was run, and
`systemctl enable --now hadal` left `hadal.service` **active (running)**;
`GET /api/health` returned 200. The container used host networking, not a public
VPS, so Caddy/TLS and external reachability remain unverified.

From source:

```bash
cargo build --release
sudo install -m 0755 target/release/hadal /usr/local/bin/hadal
sudo useradd --system --home /var/lib/hadal --shell /usr/sbin/nologin hadal
sudo -u hadal HADAL_HOME=/var/lib/hadal hadal init
```

The installer keeps provider and channel secrets in `/etc/hadal/env` (mode
0640); a manual install can use `/var/lib/hadal/.env` (mode 0600) instead.
Settings live in `/var/lib/hadal/config.toml` either way.

## 2. Local only

```toml
[server]
host = "127.0.0.1"
port = 8787
trust_loopback = true
```

`hadal serve`. Open `http://127.0.0.1:8787`. No pairing needed from the same machine.

## 3. VPS with a domain and TLS

Run Hadal on loopback and put Caddy in front. Caddy obtains and renews the certificate.

`/etc/caddy/Caddyfile`:

```
hadal.example.com {
    reverse_proxy 127.0.0.1:8787
    encode gzip
}
```

`config.toml`:

```toml
[server]
host = "127.0.0.1"
port = 8787
public_url = "https://hadal.example.com"
trust_loopback = false
```

`trust_loopback = false` is required when a proxy fronts the gateway: every request arrives from 127.0.0.1, which would otherwise be trusted. The pairing code printed at startup is the only way in. It is single-use: a successful pair immediately rotates it, and the replacement is written to the service log (`pairing code rotated after use`). Eight failed attempts from one client address within a minute return HTTP 429; a successful pair clears that counter.

systemd unit: `deploy/hadal.service`. Install:

```bash
sudo cp deploy/hadal.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now hadal
sudo journalctl -u hadal -f
```

## 4. LAN or Tailscale

```toml
[server]
host = "0.0.0.0"
port = 8787
trust_loopback = false
```

Bind to the LAN interface and pair each device. Do not expose plain HTTP to the public internet; use Caddy, Tailscale Serve, or an SSH tunnel. Tailscale is the simplest private option:

```bash
tailscale serve --bg 8787
```

## 5. Pairing a phone or another computer

1. Start the gateway; copy the printed pairing code (`ABCDE-12345`).
2. Open `https://hadal.example.com` on the device.
3. Enter the code. The device receives an opaque token stored in `localStorage`; the server stores only its SHA-256.
4. Revoke with `DELETE /api/devices/{id}` or the devices list.

PWA install: open the site in Safari/Chrome and choose "Add to Home Screen". The app runs standalone and reconnects to the same gateway.

## 6. Backups

Everything is in `HADAL_HOME`:

- `hadal.db` (sessions, messages, memory, devices)
- `config.toml`
- `.env`
- `skills/`
- `workspace/`

Stop the service or use SQLite's backup API before copying `hadal.db`; WAL files must be consistent. A simple nightly job:

```bash
sqlite3 /var/lib/hadal/hadal.db ".backup '/var/backups/hadal-$(date +%F).db'"
```

`sqlite3` is not installed on every host; the Rust binary can gain a `hadal backup` command in M1.

## 7. Security checklist

- `trust_loopback = false` behind any reverse proxy.
- TLS everywhere except loopback/Tailscale.
- Secrets only in `.env` (0600), never in `config.toml`.
- Approval mode `ask` for anything that can write.
- Restrict `tools.allowed_roots` and `tools.denied_commands`.
- Review MCP servers like any dependency: they run as child processes with your env.
- Keep the pairing code out of logs and screenshots.
- Back up `hadal.db`; losing it loses memory and sessions.

## 8. Containers

Two images are built and verified at this tree:

- `deploy/Dockerfile.prebuilt` stages the release binary and runs on Ubuntu 24.04; build with `./deploy/build-prebuilt-image.sh`.
- the root `Dockerfile` is a multi-stage source build (`rust:1.99` → Debian bookworm).

Both run as uid 10001 with `HADAL_HOME=/data` and a `/data` volume. On a normal host:

```bash
docker run -d --name hadal -p 127.0.0.1:8787:8787 \
  -v hadal-data:/data hadal:0.1.0
```

The image copies `config.example.toml` into `/data` on first start; edit it there and restart. When pairing is required, the one-time code is in `docker logs hadal`. See [`DOCKER.md`](DOCKER.md) for build details and the no-bridge `--network=host` constraint used on the reference host.
