# syntax=docker/dockerfile:1

# RRouter — self-hosted image.
#
# Three stages: Node builds the dashboard, Rust builds the binary with that dist
# embedded, distroless runs it. The runtime image has no package manager, no shell,
# and no Node — just the static binary.

FROM node:22.24-alpine AS ui
WORKDIR /ui
COPY ui/package.json ui/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY ui/ ./
RUN npm run build

# Dependency compilation is its own layer (cargo-chef). A layer is exported by Buildx's
# registry cache backend, so a change to application code or a workspace version bump only
# recompiles the workspace crates while external dependencies in `Cargo.lock` are unchanged.
FROM lukemathwalker/cargo-chef:0.1.78-rust-1.100.1-slim-bookworm AS chef
WORKDIR /src
# cmake + make are for aws-lc-sys, the native backend behind `jsonwebtoken`'s
# `aws_lc_rs` feature (HS256 session tokens); the image's gcc does the C compile.
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config cmake make \
 && rm -rf /var/lib/apt/lists/*

FROM chef AS planner
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
# Normalize workspace versions to a fixed placeholder so version-bump releases produce a
# byte-identical recipe.json and hit the cached `cargo chef cook` layer.
RUN awk ' \
      /^\[workspace\.package\][[:space:]]*$/ { in_ws = 1; print; next } \
      /^\[/ { in_ws = 0 } \
      in_ws && /^version[[:space:]]*=/ { print "version = \"0.0.0\""; in_ws = 0; next } \
      { print } \
    ' Cargo.toml > Cargo.toml.tmp && mv Cargo.toml.tmp Cargo.toml \
 && awk ' \
      /^\[\[package\]\][[:space:]]*$/ { state = 1; print; next } \
      state == 1 && /^name = "rrouter-[^"]+"[[:space:]]*$/ { state = 2; print; next } \
      state == 2 && /^version = "/ { print "version = \"0.0.0\""; state = 0; next } \
      { state = 0; print } \
    ' Cargo.lock > Cargo.lock.tmp && mv Cargo.lock.tmp Cargo.lock \
 && cargo chef prepare --recipe-path recipe.json

FROM chef AS build
COPY --from=planner /src/recipe.json recipe.json
# Cached until a dependency or manifest changes.
RUN cargo chef cook --release --locked --recipe-path recipe.json
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
# crates/rrouter-auth/build.rs compiles providers/community/*.json at compile time.
COPY providers ./providers
# crates/rrouter-gateway/src/egress_deploy.rs embeds the edge relay source with include_str!.
COPY edge ./edge
# crates/rrouter-ui/build.rs embeds ../../ui/dist at compile time.
COPY --from=ui /ui/dist ./ui/dist
RUN cargo build --release --locked --bin rrouter \
 && cp target/release/rrouter /rrouter \
 && mkdir -p /data \
 && : > /data/.keep

FROM gcr.io/distroless/cc-debian12:nonroot AS runtime-base
VOLUME ["/data"]
ENV RROUTER_DATA_DIR=/data \
    RROUTER_HOST=0.0.0.0 \
    RROUTER_PORT=20128
EXPOSE 20128
USER nonroot:nonroot
# The binary probes itself: the runtime image has no shell, curl or wget.
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD ["/usr/local/bin/rrouter", "--healthcheck"]
ENTRYPOINT ["/usr/local/bin/rrouter"]

# Thin packaging target used by CI after `build-linux` compiles the Bookworm binary once.
FROM runtime-base AS prebuilt
ARG RROUTER_BIN=rrouter
COPY --chmod=0755 ${RROUTER_BIN} /usr/local/bin/rrouter
# Credentials DB, key file, and any operator-supplied /ext assets live here. Creating the
# directory with the runtime user's ownership makes a fresh named volume writable: Docker
# seeds a new volume from the image path, including its owner.
COPY --chown=nonroot:nonroot <<EOF /data/.keep
EOF

# Default target for local `docker build .` with zero extra flags.
FROM runtime-base AS runtime
COPY --from=build /rrouter /usr/local/bin/rrouter
COPY --chown=nonroot:nonroot --from=build /data/.keep /data/.keep
