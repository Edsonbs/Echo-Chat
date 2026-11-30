# Echo Server — Guía de Despliegue con Docker (1 Comando, 0 Puertos Abiertos)

Servidor oficial de **Echo Chat** escrito en **100% Rust nativo** (`axum` + `tokio` + `SQLite WAL` + `Argon2id`).
Diseñado específicamente para funcionar 24/7 en tu **MiniPC con 2 núcleos, 4 GB de RAM y 50 GB de disco** con un consumo medio de **~15–25 MB de RAM** en reposo.

---

## Arquitectura y Eficiencia

| Función | ¿Pasa por el MiniPC? | Detalle |
| --- | --- | --- |
| Registro / Login / Sesiones | Sí | Argon2id + tokens aleatorios de 256 bits (solo se guarda su hash SHA-256 en SQLite) |
| Mensajes, Amigos, Grupos, Horarios | Sí | Base de datos SQLite en modo `WAL` (13 tablas MER + `SESIONES` + `ADJUNTOS`) |
| Fotos de perfil y Adjuntos | Sí | Validación por *magic bytes*, re-codificación segura PNG (avatares) y control anti-IDOR |
| Timbre de llamadas y señalización | Sí (solo control JSON < 1 KB) | El servidor valida que ambos usuarios son amigos o miembros del mismo grupo |
| **Voz 2D/3D, Webcam y Compartir Pantalla** | **NO (0 bytes/s en el MiniPC)** | Conexión **P2P directa** cifrada de extremo a extremo (**X25519 + ChaCha20-Poly1305**) mediante UDP + STUN |

---

## Seguridad Aplicada (Defensa en Profundidad)

- **0 puertos abiertos en tu router y 0 puertos públicos en el MiniPC**: `echo-server` y `cloudflared` se comunican únicamente por una red interna privada de Docker (`echo_internal`).
- **Contenedor endurecido**: usuario sin privilegios (`UID 10001`), sistema de archivos de solo lectura (`read_only: true`), `cap_drop: [ALL]`, `no-new-privileges:true` y límite de RAM (`512m`).
- **Argon2id + mitigación anti-enumeración**: las contraseñas se cifran con Argon2id (`19 MiB`, `t=2`, sal aleatoria de 128 bits) con verificación *dummy* en tiempo constante para evitar enumeración de correos.
- **Tokens opacos de 256 bits hasheados con SHA-256**: aunque alguien leyera el archivo `.db`, no podría secuestrar sesiones activas.
- **Zero-Trust / Anti-IDOR**: toda acción verifica el token Bearer y comprueba en SQLite pertenencia a `PARTICIPANTES`, `AMIGOS` y jerarquía `Propietario > Admin > Miembro`.
- **Rate limiting anti fuerza bruta**: máximo 10 intentos/minuto en `/auth/login` y `/auth/register`, 180 req/min en API general, límites estrictos de tamaño (`4 MB` avatares, `15 MB` adjuntos, `64 KB` WebSocket).
- **Anti Path-Traversal / XSS / Polyglots**: nombres generados con UUIDv7, validación y re-codificación PNG de avatares, cabeceras `nosniff`, `X-Frame-Options: DENY` y `CSP: default-src 'none'`.

---

## Despliegue Rápido con Docker (Recomendado — Sin instalar Rust ni configurar nada)

Con Docker **no necesitas instalar Rust, compiladores, `cloudflared` ni configurar `systemd`**: todo viene empaquetado en [`Dockerfile`](./Dockerfile) y [`docker-compose.yml`](./docker-compose.yml).

### Paso 1: Copiar la carpeta `servidor` al MiniPC

Desde PowerShell en tu PC Windows (sustituye `usuario` e `IP_DEL_MINIPC`):

```powershell
scp -r .\servidor usuario@IP_DEL_MINIPC:~/echo-servidor
```

*(Nota: si existe la carpeta `servidor\target`, puedes omitirla al copiar; Docker la ignora gracias a `.dockerignore` y compila el binario Linux limpio dentro del contenedor).*

Conéctate por SSH al MiniPC:

```bash
ssh usuario@IP_DEL_MINIPC
cd ~/echo-servidor
```

Si todavía no tienes Docker instalado en Ubuntu Server, instálalo con un solo comando:

```bash
curl -fsSL https://get.docker.com | sudo sh
sudo usermod -aG docker $USER
# Cierra sesión SSH y vuelve a entrar para aplicar el grupo docker
```

---

### Paso 2: Arrancar el servidor + túnel HTTPS (elige una de las 3 opciones)

#### Opción A — Producción 24/7 con Cloudflare Tunnel Permanente (Recomendado, 0 puertos abiertos)
Funciona desde dentro de tu casa y desde cualquier red del mundo con URL fija HTTPS/WSS (`https://echo.tudominio.com`) y tu IP oculta.

1. Entra en [Cloudflare Zero Trust](https://one.dash.cloudflare.com/) (plan gratuito) → **Networks → Tunnels → Create a tunnel → Cloudflared**.
2. Ponle nombre (ej. `echo-minipc`) y copia el **Token** del túnel (la cadena larga después de `--token`).
3. En la pestaña **Public Hostname** del túnel, configura:
   - **Subdomain**: `echo` (ej. `echo.tudominio.com`)
   - **Type**: `HTTP`
   - **URL**: `echo-server:8080` *(importante: al ir ambos en Docker, se usa el nombre del servicio `echo-server:8080`)*
4. En el MiniPC, guarda el token en `.env` y levanta todo con un comando:
   ```bash
   cp .env.example .env
   nano .env   # pega tu CLOUDFLARE_TUNNEL_TOKEN=... y guarda (Ctrl+O, Enter, Ctrl+X)
   docker compose --profile tunnel up -d --build
   ```
5. ¡Listo! Se reinicia solo si se va la luz y no hay ningún puerto abierto en tu router.

#### Opción B — Probar hoy mismo SIN dominio ni cuenta (Túnel Rápido Cloudflare en 1 comando)
Si quieres probar la app online ahora mismo desde cualquier red del mundo sin comprar dominio ni crear cuenta:

```bash
docker compose --profile quick-tunnel up -d --build
docker compose logs quick-tunnel
```

En los logs aparecerá una URL HTTPS pública tipo `https://algo-aleatorio.trycloudflare.com`. Pégala en `echo-chat.exe` y ya funciona en todo el mundo. *(Nota: esta URL rápida cambia si reinicias el contenedor `quick-tunnel`; para URL fija 24/7 usa la Opción A o Tailscale).*

#### Opción C — Solo servidor Docker + Tailscale Funnel (URL fija gratuita sin dominio, 0 puertos)
1. Arranca solo el servidor en Docker:
   ```bash
   docker compose up -d --build
   ```
2. Expón `127.0.0.1:8080` con Tailscale Funnel (0 puertos abiertos):
   ```bash
   sudo tailscale funnel 8080
   ```
   Te dará una URL HTTPS fija `https://minipc.<tu-tailnet>.ts.net`.

---

### Paso 3: Comprobar que está funcionando

```bash
curl http://127.0.0.1:8080/health
```

Respuesta esperada:
```json
{"service":"echo-server","status":"ok","version":"1.0.0"}
```

---

### Paso 4: Endurecimiento del Firewall en Ubuntu Server (`ufw`)

Bloquea todo el tráfico entrante (solo SSH en tu red local):

```bash
sudo ufw default deny incoming
sudo ufw default allow outgoing
sudo ufw allow from 192.168.0.0/16 to any port 22 proto tcp
sudo ufw enable
sudo ufw status verbose
```

Con esto **NINGÚN puerto del MiniPC es accesible desde Internet**; el contenedor `cloudflared` solo abre una conexión saliente cifrada hacia Cloudflare.

---

### Paso 5: Usar `echo-chat.exe`

1. Abre `echo-chat.exe` en tu PC (o pásaselo a tus amigos).
2. En **URL del servidor**, pega tu dirección HTTPS (ej. `https://echo.tudominio.com`).
3. Pulsa **Crear Cuenta**, rellena tus datos y sube tu **foto de perfil** si quieres.
4. Tu sesión queda guardada automáticamente. Para cambiar de cuenta, abre **Mi Perfil** (tu avatar arriba) → **Cerrar Sesión**.
5. Añade a tus amigos por su `@usuario`, crea grupos y realiza llamadas de voz 2D/3D, videollamadas (eligiendo webcam o sin cámara) y compartición de pantalla P2P directa.

---

## Comandos Útiles de Docker y Backups

- **Ver estado y consumo real de RAM/CPU**:
  ```bash
  docker compose ps
  docker stats --no-stream echo-server
  ```
- **Ver logs en vivo**:
  ```bash
  docker compose logs -f echo-server
  ```
- **Actualizar el servidor tras cambios**:
  ```bash
  docker compose --profile tunnel up -d --build
  ```
- **Copia de seguridad completa del volumen de datos** (BD SQLite + avatares + adjuntos):
  ```bash
  docker run --rm -v echo-servidor_echo_data:/data -v $(pwd):/backup alpine \
    tar czf /backup/echo_backup_$(date +%Y%m%d).tar.gz -C /data .
  ```

---

## Alternativa sin Docker (Instalación Nativa con `systemd`)

Si en algún momento prefieres instalarlo nativamente sin Docker, sigue incluido el instalador automático:

```bash
chmod +x install.sh
sudo ./install.sh
```
