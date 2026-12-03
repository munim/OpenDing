# syntax=docker/dockerfile:1
ARG BUILDPLATFORM

# ==============================================================================
# Stage 0: Node.js 22 runtime binaries (host architecture, for Stage 1)
# ==============================================================================
FROM --platform=$BUILDPLATFORM node:22-trixie-slim AS node-base

# ==============================================================================
# Stage 1: Web UI & WASM builder (runs on host architecture — output is arch-independent)
# ==============================================================================
FROM --platform=$BUILDPLATFORM rust:1-trixie AS web-builder

ARG WASM_PACK_VERSION=0.15.1
ARG PNPM_VERSION=12

# Copy Node.js 22 from official image to avoid remote install scripts
COPY --from=node-base /usr/local/bin/node /usr/local/bin/node
COPY --from=node-base /usr/local/lib/node_modules /usr/local/lib/node_modules
RUN ln -sf /usr/local/lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
    && ln -sf /usr/local/lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx \
    && ln -sf /usr/local/lib/node_modules/corepack/dist/corepack.js /usr/local/bin/corepack

# Install wasm-opt (binaryen), pnpm 12, wasm32 target, and wasm-pack (prebuilt or cargo fallback)
RUN apt-get update \
    && apt-get install -y --no-install-recommends binaryen ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && npm install -g "pnpm@${PNPM_VERSION}" \
    && rustup target add wasm32-unknown-unknown \
    && ARCH="$(uname -m)" \
    && ( \
        curl -fsSL "https://github.com/wasm-bindgen/wasm-pack/releases/download/v${WASM_PACK_VERSION}/wasm-pack-v${WASM_PACK_VERSION}-${ARCH}-unknown-linux-musl.tar.gz" \
            | tar -xz -C /tmp \
        && install -m 0755 "/tmp/wasm-pack-v${WASM_PACK_VERSION}-${ARCH}-unknown-linux-musl/wasm-pack" /usr/local/bin/wasm-pack \
        && rm -rf "/tmp/wasm-pack-v${WASM_PACK_VERSION}-${ARCH}-unknown-linux-musl" \
        || cargo install --locked wasm-pack --version "${WASM_PACK_VERSION}" \
    )

WORKDIR /src

# Install JS dependencies first for optimal layer caching
COPY package.json pnpm-lock.yaml pnpm-workspace.yaml ./
COPY apps/clipper/package.json apps/clipper/package.json
COPY apps/web/package.json apps/web/package.json
COPY packages/date-shorthand/package.json packages/date-shorthand/package.json
RUN pnpm install --frozen-lockfile

# Copy workspace sources required for opending-wasm and apps/web
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
COPY apps/web/ apps/web/
COPY packages/date-shorthand/src/ packages/date-shorthand/src/

RUN pnpm --filter web build:wasm \
    && pnpm --filter web build

# ==============================================================================
# Stage 2: Minimal stripped release server builder (supports linux/amd64 & linux/arm64)
# ==============================================================================
FROM rust:1-bookworm AS server-builder

ARG TARGETARCH

# Build prerequisites for bundled SQLite (libsqlite3-sys) and aws-lc-sys
RUN apt-get update \
    && apt-get install -y --no-install-recommends cmake pkg-config \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src

COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/

ENV CARGO_PROFILE_RELEASE_OPT_LEVEL=s \
    CARGO_PROFILE_RELEASE_LTO=thin \
    CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 \
    CARGO_PROFILE_RELEASE_STRIP=symbols \
    CARGO_PROFILE_RELEASE_PANIC=abort

RUN cargo build --release --locked -p opending-server --bin opending-server \
    && install -m 0755 target/release/opending-server /usr/local/bin/opending-server

# ==============================================================================
# Stage 3: Hardened minimal runtime (non-root UID 10001, --read-only compatible)
# ==============================================================================
FROM debian:bookworm-slim AS runtime

LABEL org.opencontainers.image.title="OpenDing" \
      org.opencontainers.image.description="Self-hosted, local-first task manager & sync server" \
      org.opencontainers.image.source="https://github.com/munim/OpenDing" \
      org.opencontainers.image.url="https://github.com/munim/OpenDing" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0"

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates busybox \
    && rm -rf /var/lib/apt/lists/* \
    && ln -sf /bin/busybox /usr/local/bin/wget \
    && groupadd -g 10001 opending \
    && useradd -u 10001 -g opending -M -d / -s /usr/sbin/nologin opending \
    && install -d -m 0750 -o 10001 -g 10001 /data \
    && install -d -m 0755 /app/web

COPY --from=server-builder /usr/local/bin/opending-server /usr/local/bin/opending-server
COPY --from=web-builder /src/apps/web/dist /app/web

ENV OPENDING_BIND_ADDR=0.0.0.0:8080 \
    OPENDING_DATABASE_URL=sqlite:///data/opending.db?mode=rwc \
    OPENDING_STATIC_DIR=/app/web \
    RUST_LOG=opending_server=info,tower_http=info

WORKDIR /

EXPOSE 8080

VOLUME ["/data"]

HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD ["wget", "-q", "--spider", "http://127.0.0.1:8080/healthz"]

USER 10001:10001

ENTRYPOINT ["/usr/local/bin/opending-server"]
