# syntax=docker/dockerfile:1

# --- Etapa 1: Compilación nativa optimizada en Rust (con caché de dependencias) ---
FROM rust:slim-bookworm AS builder
WORKDIR /app

RUN apt-get update \
    && apt-get install -y --no-install-recommends build-essential pkg-config \
    && rm -rf /var/lib/apt/lists/*

# 1) Precompilamos solo dependencias (sqlx, tokio, axum, argon2, rustls) para reutilizar la caché de Docker
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src \
    && printf 'fn main() {}\n' > src/main.rs \
    && cargo build --release \
    && rm -rf src \
       target/release/echo-server \
       target/release/deps/echo_server* \
       target/release/deps/echo-server* \
       target/release/.fingerprint/echo-server* \
       target/release/.fingerprint/echo_server*

# 2) Copiamos el código real, forzamos recompilación (mtime + sin fingerprint dummy) y verificamos el binario real (>2 MB)
COPY src ./src
RUN touch src/main.rs \
    && cargo build --release \
    && test "$(stat -c%s target/release/echo-server)" -gt 2000000

# --- Etapa 2: Imagen final mínima y endurecida (~30 MB, 100% Rust puro sin libpq ni OpenSSL) ---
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
