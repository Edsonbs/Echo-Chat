<div align="center">

<br/>

# E C H O &nbsp; S E R V E R

*Backend autoalojable de alta concurrencia en Rust + PostgreSQL 16 para Echo Chat: rápido, seguro, escalable y con 0 puertos abiertos en tu router.*

<br/>

[Arquitectura](#arquitectura-y-reglas) &nbsp;·&nbsp; [Despliegue con Docker](#despliegue-con-docker) &nbsp;·&nbsp; [Conexión a Cloudflare Tunnel](#conexión-a-tu-cloudflare-tunnel-compartido) &nbsp;·&nbsp; [Mantenimiento](#mantenimiento-y-copias-de-seguridad) &nbsp;·&nbsp; [Volver al inicio](../README.md)

<br/>

</div>

---

**Echo Server** coordina cuentas, amistades, grupos, calendarios, buzón temporal cifrado (*Store-and-Forward* efímero) y señalización de llamadas entre los usuarios de Echo Chat. Funciona sobre **PostgreSQL 16** (MVCC asíncrono con `sqlx::PgPool`) y **Argon2id no bloqueante** (`spawn_blocking`), por lo que rinde con latencia mínima en un Mini-PC doméstico y escala limpiamente a miles o millones de usuarios cambiando solo la máquina o añadiendo réplicas.

---

## Arquitectura y reglas

| Área | Implementación |
| :--- | :--- |
| **Motor de datos** | **PostgreSQL 16** (`sqlx::PgPool` 100% Rust puro con TLS `rustls`, sin bloqueo global de BD, índice GIN de búsqueda de texto en español). |
| **Cuentas y unicidad** | Argon2id fuera del hilo de red, sesiones SHA-256 de 256 bits, 2FA por correo SMTP, **1 cuenta por correo**, unicidad estricta insensible a mayúsculas en correo, `@handle` y nombre visible, y clave derivada por cuenta para copias cifradas `.echobackup`. |
| **Mensajería efímera (*Store-and-Forward*)** | Los mensajes y adjuntos viajan por TLS y se guardan cifrados en reposo con `ChaCha20-Poly1305` solo de forma temporal mientras algún destinatario está desconectado (máximo **30 días**). Al recibir los `ACK` de entrega en la bóveda local de los destinatarios se purgan inmediatamente de PostgreSQL y disco; si expiran a los 30 días sin entregarse, el emisor recibe un aviso automático (`MessageDeliveryExpired`). |
| **Adjuntos y limpieza física** | Deduplicación por **SHA-256** (1 único `.bin` físico cifrado en disco por archivo repetido), máx. 15 MB (avatares hasta 4 MB con validación mágica de imagen), 0 vídeos, borrado físico inmediato tras entrega/eliminación + recolector de basura al arranque. |
| **Llamadas, pantalla compartida y relevo E2EE** | **0 bytes/s de vídeo o audio en el servidor**: el backend solo coordina señalización JSON por WebSocket (travesía NAT Dual-Stack IPv6/IPv4, heartbeat anti-zombies, limpieza de llamadas huérfanas, resolución de llamadas simultáneas y relevo opaco de sincronización redundante de historial E2EE) y guarda el registro `CALL_LOG`; voz y pantalla compartida viajan 100% P2P UDP entre los participantes. |

---

## Despliegue con Docker

Todo viene listo en [`Dockerfile`](./Dockerfile) y [`docker-compose.yml`](./docker-compose.yml) con dos servicios aislados (`echo-postgres` y `echo-server`) sin duplicar `cloudflared`.

### 1. Configurar `.env`

```bash
cd servidor
cp .env.example .env
chmod 600 .env
```

Genera una contraseña aleatoria segura para PostgreSQL y configúrala junto con tus credenciales SMTP:

```bash
openssl rand -hex 24
nano .env
```

### 2. Construir y arrancar PostgreSQL + Echo Server

```bash
docker compose up -d --build
```

### 3. Verificar salud del servidor y PostgreSQL

`echo-server` no publica ningún puerto en el host (evitando conflictos con otros servicios locales en el puerto `8080`) y se conecta directamente a la red Docker de tu túnel (`ECHO_TUNNEL_NETWORK`).

```bash
docker compose ps
docker compose logs --tail=30 echo-server
curl https://echo.tudominio.com/health
```

Respuesta esperada:

```json
{"db":"postgresql","service":"echo-server","status":"ok","version":"1.9.1"}
```

---

## Conexión a tu Cloudflare Tunnel compartido

`echo-server` se une automáticamente a la red externa indicada en `ECHO_TUNNEL_NETWORK` (por defecto `servidor_web_default`, donde corre `cloudflare_tunnel`), mientras que `echo-postgres` permanece 100% aislado dentro de `echo_internal` sin ningún puerto expuesto al host ni a otras redes.

En Cloudflare Zero Trust, tu *Public Hostname* simplemente debe apuntar a:
- **Type**: `HTTP`
- **URL**: `echo-server:8080`

---

## Mantenimiento y copias de seguridad

```bash
# Ver estado y consumo de RAM/CPU
docker compose ps
docker stats --no-stream echo-postgres echo-server

# Logs en vivo
docker compose logs -f echo-server

# Actualizar tras un git pull
git pull
docker compose up -d --build

# Copia de seguridad lógica consistente de PostgreSQL (en caliente, sin parar el servidor)
docker exec echo-postgres pg_dump -U echo -d echo_chat -Fc > backup_echo_$(date +%Y%m%d).dump

# Copia de seguridad de avatares y adjuntos
docker run --rm -v servidor_echo_media_data:/data -v $(pwd):/backup alpine \
  tar czf /backup/echo_media_$(date +%Y%m%d).tar.gz -C /data .
```

---

<div align="center">

<sub><a href="../README.md">← Volver a Echo Chat</a></sub>

</div>
