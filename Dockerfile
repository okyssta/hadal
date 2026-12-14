# syntax=docker/dockerfile:1
FROM rust:1.99-slim-bookworm AS build

RUN apt-get update \
 && apt-get install -y --no-install-recommends build-essential \
 && rm -rf /var/lib/apt/lists/*

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY apps/web ./apps/web
COPY tools ./tools
RUN cargo build --release -p hadal-cli

FROM debian:bookworm-slim

RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin hadal \
 && install -d -o hadal -g hadal /data

COPY --from=build /src/target/release/hadal /usr/local/bin/hadal
COPY deploy/config.example.toml /etc/hadal/config.toml
COPY deploy/docker-entrypoint.sh /usr/local/bin/hadal-entrypoint

ENV HADAL_HOME=/data \
    HOME=/data
WORKDIR /data
USER hadal
EXPOSE 8788
VOLUME ["/data"]

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD curl -fsS http://127.0.0.1:8788/api/health >/dev/null || exit 1

ENTRYPOINT ["/usr/local/bin/hadal-entrypoint"]
