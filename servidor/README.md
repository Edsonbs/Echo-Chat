<div align="center">

<br/>

# E C H O &nbsp; S E R V E R

*Backend autoalojable de alta concurrencia en Rust + PostgreSQL 16 para Echo Chat: rápido, seguro, escalable y con 0 puertos abiertos en tu router.*

<br/>

[Arquitectura](#arquitectura-y-reglas) &nbsp;·&nbsp; [Despliegue con Docker](#despliegue-con-docker) &nbsp;·&nbsp; [Conexión a Cloudflare Tunnel](#conexión-a-tu-cloudflare-tunnel-compartido) &nbsp;·&nbsp; [Mantenimiento](#mantenimiento-y-copias-de-seguridad) &nbsp;·&nbsp; [Volver al inicio](../README.md)

<br/>

</div>

---

**Echo Server** sincroniza cuentas, conversaciones, grupos, adjuntos deduplicados, calendarios y señalización de llamadas entre los usuarios de Echo Chat. Funciona sobre **PostgreSQL 16** (MVCC asíncrono con `sqlx::PgPool`) y **Argon2id no bloqueante** (`spawn_blocking`), por lo que rinde con latencia mínima en un Mini-PC doméstico y escala limpiamente a miles o millones de usuarios y mensajes cambiando solo la máquina o añadiendo réplicas.

---

## Arquitectura y reglas

| Área | Implementación |
| :--- | :--- |
| **Motor de datos** | **PostgreSQL 16** (`sqlx::PgPool` 100% Rust puro con TLS `rustls`, sin bloqueo global de BD, índice GIN de búsqueda de texto en español). |
| **Cuentas y unicidad** | Argon2id fuera del hilo de red, sesiones SHA-256 de 256 bits, 2FA por correo SMTP, **1 cuenta por correo** y unicidad estricta insensible a mayúsculas en correo, `@handle` y nombre visible. |
| **Adjuntos y limpieza física** | Deduplicación por **SHA-256** (1 único `.bin` físico en disco por archivo repetido), máx. 15 MB, 0 vídeos, borrado físico inmediato al eliminar mensajes/grupos/avatares antiguos + recolector de basura al arranque. |
| **Llamadas y pantalla compartida** | **0 bytes/s de vídeo o audio en el servidor**: el backend solo coordina señalización JSON por WebSocket y guarda el registro `CALL_LOG`; voz sin compresión y pantalla compartida viajan 100% P2P UDP entre los participantes. |

---

## Despliegue con Docker

Todo viene listo en [`Dockerfile`](./Dockerfile) y [`docker-compose.yml`](./docker-compose.yml) con dos servicios aislados (`echo-postgres` y `echo-server`) sin duplicar `cloudflared`.

### 1. Configurar `.env`

```bash
cd /home/eddy/aplicaciones/Echo-Chat/servidor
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

```bash
docker compose ps
curl http://127.0.0.1:8080/health
```

Respuesta esperada:

```json
{"db":"postgresql","service":"echo-server","status":"ok","version":"1.3.0"}
```

---

## Conexión a tu Cloudflare Tunnel compartido

`echo-server` publica `127.0.0.1:8080` en el host y **nunca** expone PostgreSQL fuera de su red interna privada `echo_internal`.

- **Si tu contenedor global `cloudflared` corre en `network_mode: host`**: apunta el *Public Hostname* en Cloudflare a `http://127.0.0.1:8080` (funciona sin cambios adicionales).
- **Si tu contenedor global `cloudflared` corre en una red Docker compartida** (por ejemplo `cloudflare_net`) y apunta a `http://echo-server:8080`, crea un archivo `servidor/docker-compose.override.yml` (que no toca el repositorio Git):

```yaml
services:
  echo-server:
    networks:
      - echo_internal
      - NOMBRE_DE_LA_RED_DE_TU_TUNEL

networks:
  NOMBRE_DE_LA_RED_DE_TU_TUNEL:
    external: true
```

Y aplica con `docker compose up -d`. Así `echo-server` se conecta automáticamente a tu túnel tras cada reinicio mientras `echo-postgres` permanece 100% aislado.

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
