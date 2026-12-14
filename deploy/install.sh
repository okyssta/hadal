#!/usr/bin/env bash
# Install Hadal from an unpacked release directory as a systemd service.
# Run as root from the directory that contains the `hadal` binary.
set -euo pipefail
cd "$(dirname "$0")"

if [ "$(id -u)" -ne 0 ]; then
    echo "run as root (sudo $0)" >&2
    exit 1
fi

install -m 0755 hadal /usr/local/bin/hadal

getent group hadal >/dev/null || groupadd --system hadal
id hadal >/dev/null 2>&1 || useradd --system --gid hadal --home-dir /var/lib/hadal --shell /usr/sbin/nologin hadal

install -d -m 0750 -o hadal -g hadal /var/lib/hadal
install -d -m 0750 -o hadal -g hadal /var/lib/hadal/.hadal
install -d -m 0750 -o hadal -g hadal /var/lib/hadal/.hadal/workspace
install -d -m 0750 -o root -g hadal /etc/hadal

if [ ! -f /var/lib/hadal/config.toml ]; then
    install -m 0640 -o root -g hadal deploy/config.example.toml /var/lib/hadal/config.toml
fi
if [ ! -f /etc/hadal/env ]; then
    install -m 0640 -o root -g hadal deploy/env.example /etc/hadal/env
fi
install -m 0644 deploy/hadal.service /etc/systemd/system/hadal.service
systemctl daemon-reload

cat <<'EOF'
Hadal is installed but not started.

  1. Put provider keys in /etc/hadal/env (mode 0640, root:hadal).
  2. Edit /var/lib/hadal/config.toml.
  3. systemctl enable --now hadal
  4. journalctl -u hadal -n 30   # shows the one-time pairing code
EOF
