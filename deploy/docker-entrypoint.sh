#!/bin/sh
# First-run config, then the gateway. The config and database live in /data.
set -eu

if [ ! -f "${HADAL_HOME}/config.toml" ]; then
  cp /etc/hadal/config.toml "${HADAL_HOME}/config.toml"
  chmod 600 "${HADAL_HOME}/config.toml"
fi

exec /usr/local/bin/hadal serve --host 0.0.0.0 --port 8788 "$@"
