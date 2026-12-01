# Builds the gateway and the example upstreams from the working tree and
# bundles them in one runtime image. Build from the repo root:
#   docker build -f bench/container/Dockerfile \
#     --build-arg GIT_REV="$(git rev-parse HEAD)$(git status --porcelain | grep -q . && echo -dirty)" \
#     -t caipora-bench .
# Pinned to the rustc used for the macOS runs; glibc (Debian), not musl, so
# allocator and libc behavior stay close to a typical Linux deployment.
FROM rust:1.93-slim-bookworm AS build
# oha builds jemalloc, which needs a C toolchain (build stage only).
RUN apt-get update && apt-get install -y --no-install-recommends build-essential \
    && rm -rf /var/lib/apt/lists/*
# Same oha version as the macOS runs; its own layer so it is cached.
RUN cargo install oha --version 1.16.0 --locked
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
COPY examples examples
RUN cargo build --release --locked && cargo build --release --locked --examples

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends curl iproute2 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /usr/local/cargo/bin/oha /usr/local/bin/
COPY --from=build /src/target/release/caipora /usr/local/bin/
COPY --from=build /src/target/release/examples/wire-capture-server \
                  /src/target/release/examples/fast-server \
                  /src/target/release/examples/unstable-server /usr/local/bin/
ARG GIT_REV=unknown
LABEL caipora.git-rev=$GIT_REV
