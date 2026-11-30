# syntax=docker/dockerfile:1

# --- Etapa 1: Compilación nativa optimizada en Rust (no queda en la imagen final) ---
FROM rust:slim-bookworm AS builder
WORKDIR /app

RUN apt-get update \
    && apt-get install -y --no-install-recommends build-essential pkg-config \
    && rm -rf /var/lib/apt/lists/*

# Copiamos manifiesto, lockfile (si existe) y código fuente
COPY Cargo.toml Cargo.lock* ./
COPY src ./src

# Compilación release (LTO + strip definidos en Cargo.toml)
RUN cargo build --release

# --- Etapa 2: Imagen final mínima y endurecida (~25 MB, usuario sin privilegios) ---
FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 echo \
    && useradd --system --uid 10001 --gid 10001 --no-create-home --shell /usr/sbin/nologin echo \
    && mkdir -p /data/avatars /data/uploads \
    && chown -R echo:echo /data

COPY --from=builder /app/target/release/echo-server /usr/local/bin/echo-server

USER 10001:10001
ENV ECHO_BIND=0.0.0.0:8080
ENV ECHO_DATA_DIR=/data
ENV RUST_LOG=echo_server=info,tower_http=warn

VOLUME ["/data"]
EXPOSE 8080

CMD ["/usr/local/bin/echo-server"]
