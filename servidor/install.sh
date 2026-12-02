#!/usr/bin/env bash
set -euo pipefail

echo "=== Instalador nativo de Echo Server + PostgreSQL para Ubuntu Server ==="

if [[ $EUID -ne 0 ]]; then
   echo "Ejecuta este script con sudo: sudo ./install.sh"
   exit 1
fi

apt-get update -y
apt-get install -y build-essential curl pkg-config postgresql ca-certificates

if ! id -u echo >/dev/null 2>&1; then
    useradd --system --no-create-home --shell /usr/sbin/nologin echo
fi

mkdir -p /opt/echo-server/data/avatars /opt/echo-server/data/uploads
cp -r . /opt/echo-server/

if [[ ! -f /opt/echo-server/.env ]]; then
    cp /opt/echo-server/.env.example /opt/echo-server/.env
fi

# Instalar Rust si no existe
if ! command -v cargo >/dev/null 2>&1; then
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
    export PATH="$HOME/.cargo/bin:$PATH"
fi

echo "Compilando echo-server en modo release..."
cd /opt/echo-server
cargo build --release

chown -R echo:echo /opt/echo-server
chmod 600 /opt/echo-server/.env
chmod 750 /opt/echo-server/data

cp /opt/echo-server/echo-server.service /etc/systemd/system/echo-server.service
systemctl daemon-reload
systemctl enable echo-server

echo "=== Echo Server compilado e instalado ==="
echo "1) Crea el rol y BD en PostgreSQL (echo / echo_chat) y configura ECHO_DATABASE_URL en /opt/echo-server/.env"
echo "2) Arranca el servicio con: sudo systemctl restart echo-server"
echo "Nota: Para producción en Ubuntu recomendamos el despliegue Docker Compose (ver README.md)."
