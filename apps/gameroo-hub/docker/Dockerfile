# gameroo-hub for Linux, in a container. Build from the repository's root:
#   docker build -f apps/gameroo-hub/docker/Dockerfile -t gameroo-hub .
# or use compose.yml beside this file.
FROM rust:1.98.1-bookworm AS build
WORKDIR /src
COPY . .
# The toolchain file also asks for the Windows target; this image's Rust is the same version.
RUN rm -f rust-toolchain.toml \
 && cargo build --locked --release -p gameroo-hub \
 && cp target/release/gameroo-hub /usr/local/bin/gameroo-hub

FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates tini \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10002 --home-dir /data hub \
 && mkdir /data && chown hub /data
COPY --from=build /usr/local/bin/gameroo-hub /usr/local/bin/gameroo-hub
USER hub
# hub.toml and data/ (channels, files, accounts.db) live here: keep this volume and back it up.
WORKDIR /data
VOLUME /data
# Files it makes (accounts.db among them) readable by the hub user only.
ENTRYPOINT ["/usr/bin/tini", "--", "/bin/sh", "-c", "umask 077 && exec /usr/local/bin/gameroo-hub \"$@\"", "gameroo-hub"]
CMD ["serve", "--config", "hub.toml"]
