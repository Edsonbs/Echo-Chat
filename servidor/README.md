<div align="center">

<br/>

# E C H O &nbsp; S E R V E R

*Backend autoalojable para Echo Chat: ligero, privado y listo para funcionar sin abrir puertos en tu router.*

<br/>

[Qué gestiona](#qué-gestiona-el-servidor) &nbsp;·&nbsp; [Despliegue con Docker](#despliegue-con-docker) &nbsp;·&nbsp; [Instalación nativa](#instalación-nativa-en-linux) &nbsp;·&nbsp; [Volver al inicio](../README.md)

<br/>

</div>

---

**Echo Server** es el servicio que sincroniza cuentas, conversaciones, grupos, archivos adjuntos, calendarios y señalización de llamadas entre los usuarios de Echo Chat. Está pensado para funcionar de forma continua en cualquier servidor Linux modesto o VPS sin apenas mantenimiento.

---

## Qué gestiona el servidor

| Área | Papel del servidor |
| :--- | :--- |
| **Cuentas y sesiones** | Registro, inicio de sesión seguro y validación de sesiones activas. |
| **Mensajes, grupos y calendario** | Persistencia local en SQLite con sincronización en tiempo real. |
| **Avatares y adjuntos** | Almacenamiento validado de imágenes, notas de voz y documentos compartidos. |
| **Llamadas** | Solo el aviso inicial y la coordinación de conexión; el audio, la cámara y la pantalla viajan directamente entre los participantes sin pasar por el servidor. |

---

## Despliegue con Docker

La forma más sencilla de ponerlo en marcha es con Docker y Docker Compose: todo viene preparado en [`Dockerfile`](./Dockerfile) y [`docker-compose.yml`](./docker-compose.yml), sin necesidad de instalar compiladores en el servidor.

### 1. Copiar la carpeta al servidor

Desde tu equipo, sube la carpeta `servidor` a tu máquina Linux (sustituyendo `usuario` y `IP_DEL_SERVIDOR`):

```bash
scp -r ./servidor usuario@IP_DEL_SERVIDOR:~/echo-servidor
ssh usuario@IP_DEL_SERVIDOR
cd ~/echo-servidor
```

Si aún no tienes Docker instalado:

```bash
curl -fsSL https://get.docker.com | sudo sh
sudo usermod -aG docker $USER
# Cierra la sesión SSH y vuelve a entrar para aplicar el cambio
```

### 2. Arrancar el servidor

Puedes elegir entre tres modalidades según cómo quieras acceder a él:

#### Opción A — Dominio propio con Cloudflare Tunnel (recomendado)
Te permite usar una dirección HTTPS fija (`https://echo.tudominio.com`) sin abrir ningún puerto en tu router.

1. En [Cloudflare Zero Trust](https://one.dash.cloudflare.com/), crea un túnel (*Networks → Tunnels → Create a tunnel → Cloudflared*) y copia su token.
2. En **Public Hostname**, apunta tu subdominio al servicio interno:
   - **Type**: `HTTP`
   - **URL**: `echo-server:8080`
3. Guarda el token en `.env` y levanta los contenedores:

```bash
cp .env.example .env
nano .env   # pega tu CLOUDFLARE_TUNNEL_TOKEN=...
docker compose --profile tunnel up -d --build
```

#### Opción B — Túnel rápido de prueba (sin dominio)
Ideal para probar el servidor al momento sin configurar ningún dominio:

```bash
docker compose --profile quick-tunnel up -d --build
docker compose logs quick-tunnel
```

En la salida verás una dirección HTTPS temporal (`https://....trycloudflare.com`).

#### Opción C — Solo servidor local (para Tailscale u otro proxy inverso)

```bash
docker compose up -d --build
```

El servicio queda escuchando únicamente en `127.0.0.1:8080`, listo para exponerlo con Tailscale Funnel (`sudo tailscale funnel 8080`), Caddy o Nginx.

### 3. Comprobar el estado

```bash
curl http://127.0.0.1:8080/health
```

Respuesta esperada:

```json
{"service":"echo-server","status":"ok","version":"1.0.0"}
```

---

## Seguridad básica recomendada

Si utilizas un túnel saliente (Cloudflare Tunnel o Tailscale), puedes bloquear todas las conexiones entrantes en el servidor excepto SSH en tu red local:

```bash
sudo ufw default deny incoming
sudo ufw default allow outgoing
sudo ufw allow from 192.168.0.0/16 to any port 22 proto tcp
sudo ufw enable
```

---

## Mantenimiento y copias de seguridad

```bash
# Ver estado y recursos
docker compose ps
docker stats --no-stream echo-server

# Consultar registros en vivo
docker compose logs -f echo-server

# Reconstruir tras una actualización
docker compose --profile tunnel up -d --build

# Copia de seguridad completa de la base de datos y archivos
docker run --rm -v echo-servidor_echo_data:/data -v $(pwd):/backup alpine \
  tar czf /backup/echo_backup_$(date +%Y%m%d).tar.gz -C /data .
```

---

## Instalación nativa en Linux

Si prefieres ejecutarlo directamente como servicio de `systemd` sin Docker, dispones del instalador [`install.sh`](./install.sh) y la unidad [`echo-server.service`](./echo-server.service):

```bash
chmod +x install.sh
sudo ./install.sh
```

---

<div align="center">

<sub><a href="../README.md">← Volver a Echo Chat</a></sub>

</div>
