# Release artifact

`scripts/package.sh` builds a self-contained release directory and tarball:

```
dist/hadal-0.1.0-aarch64-unknown-linux-gnu/
  hadal                 gateway/CLI binary (web app embedded)
  hadal-desktop         native egui desktop client
  install.sh            systemd installer
  LICENSE
  README.md
  deploy/
    config.example.toml
    env.example
    hadal.service
    Caddyfile
  docs/
    SELF_HOSTING.md
    PROVIDERS.md
    CHANNELS.md
    DESIGN.md
dist/hadal-0.1.0-aarch64-unknown-linux-gnu.tar.gz
dist/hadal-0.1.0-aarch64-unknown-linux-gnu.tar.gz.sha256
```

The target triple comes from `rustc -vV`; building on x86_64 produces an
`x86_64-unknown-linux-gnu` artifact. The web app, fonts and icons are compiled
into `hadal`; there is no separate asset directory or Node.js runtime.

## Build and verify

```bash
./scripts/package.sh
sha256sum -c dist/hadal-*.tar.gz.sha256
```

## Install

```bash
tar -xzf hadal-0.1.0-*.tar.gz
cd hadal-0.1.0-*
sudo ./install.sh
sudoedit /etc/hadal/env
sudoedit /var/lib/hadal/config.toml
sudo systemctl enable --now hadal
```

`install.sh` creates the `hadal` system user, `/var/lib/hadal` (mode 0750),
`/etc/hadal`, copies the config and env examples only if absent, installs the
unit and runs `daemon-reload`. It does not start the service.

The unit sets `HADAL_HOME=/var/lib/hadal`, `HOME=/var/lib/hadal`, reads
`/etc/hadal/env`, and applies `NoNewPrivileges`, `ProtectSystem=strict`,
`ProtectHome`, `PrivateTmp` and a `UMask=0077`. The process can write only under
`/var/lib/hadal`.

The first start prints a one-time pairing code; a successful pair rotates it and
logs the replacement:

```bash
sudo journalctl -u hadal -n 30
```

Open the public URL (or `http://127.0.0.1:8787` locally), enter the code, and the
browser receives a hashed-at-rest device token. For a public host, put Caddy in
front and set `server.trust_loopback = false`.

## What was verified for this artifact

- `cargo test --workspace`: 87 tests pass.
- `cargo test --manifest-path apps/desktop-native/Cargo.toml`: 1 test passes.
- The packaged `hadal` binary was unpacked into an empty `HADAL_HOME`, initialized
  with `hadal init`, started on port 8799, and answered `GET /api/health` with
  `status: ok`, version `0.1.0`; `GET /` returned the embedded web app (HTTP 200,
  120,225 bytes).
- `hadal doctor` read the packaged config and reported unconfigured provider keys
  rather than failing.
- The Android APK and egui desktop binary are included or documented in the
  release tree; the APK has static checks only and has never run on a device.

See [`RELEASE-AUDIT.md`](RELEASE-AUDIT.md) for the full demonstrated / unverified
matrix. In particular, the Docker image was built and run before the last UI
commits; a rebuild at the final commit was cancelled during compilation and is
not claimed as verified.

## What it is not

- No Tauri or GPUI shell; the desktop binary is the egui client in
  `apps/desktop-native`. macOS and Windows desktop builds are not produced or
  tested here.
- No native iOS app. The web app is an installable PWA on iOS.
- The Android client is a WebView shell signed as a debug APK; it has not been
  installed on a device. See `docs/ANDROID.md`.
- No auto-updater, code signing, notarization or container image.
- No bundled model, provider key or OAuth login. Subscription presets still need
  a token supplied by the operator.
- The artifact is built for the host that runs `package.sh`; cross-compilation is
  not configured.
