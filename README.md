<div align="center">

<br/>

# E C H O &nbsp; C H A T

*Un espacio tranquilo, fluido y privado para conversar, hablar en llamada, compartir pantalla y organizar planes con los tuyos.*

<br/>

[Características](#características) &nbsp;·&nbsp; [Cómo empezar](#cómo-empezar) &nbsp;·&nbsp; [Estructura](#estructura-del-proyecto) &nbsp;·&nbsp; [Servidor propio](./servidor/README.md)

<br/>

</div>

---

**Echo Chat** es una aplicación de escritorio nativa escrita en Rust, pensada para el día a día con amigos y grupos. Reúne mensajería en tiempo real, notas de voz, llamadas con audio espacial 3D, compartición de pantalla acelerada por GPU y un calendario de disponibilidad compartida dentro de una interfaz oscura (*Echo Glass*) que se adapta automáticamente a los hercios nativos de tu monitor.

Todo está diseñado para que abrir la aplicación, cambiar de conversación, saltar a una llamada o cuadrar una quedada sea instantáneo y natural.

---

## Características

### Mensajería, emojis y grupos
- **Chats privados y grupos** con jerarquía de roles (*Propietario*, *Admin* y *Miembro*), timeouts temporales, menú contextual animado con clic derecho sobre cada chat e historial organizado por días.
- **Catálogo completo de emojis integrado** con búsqueda y categorías (además del soporte nativo para `Win` + `.`).
- **Respuestas con contexto**: al pulsar sobre un mensaje citado te lleva directamente al mensaje original y lo resalta brevemente.
- **Menciones y etiquetas**: autocompletado con `@usuario`, filtrado rápido por `#etiquetas` y búsqueda de texto completo en español.
- **Notas de voz de alta fidelidad**: grabación directa desde la barra de escritura con forma de onda en vivo, selector de velocidad sin microcortes (`×1` hasta `×2,5`) y barra interactiva para saltar al segundo exacto.
- **Imágenes, GIFs y archivos**: pega capturas con `Ctrl+V`, envía adjuntos deduplicados por SHA-256 (máx. 15 MB), visualiza GIFs en bucle y abre imágenes en visor a pantalla completa con zoom y desplazamiento suave.
- **Notificaciones nativas de Windows y sonidos personalizables**: avisos interactivos en Windows 10/11 con la **foto de perfil del usuario o grupo** y botones directos de **Aceptar / Rechazar** en llamadas entrantes; desde tu perfil puedes silenciar los sonidos de la app, desactivar las notificaciones de Windows y elegir archivos propios (`WAV`, `MP3`, `OGG`, `FLAC`, `M4A`) para llamada entrante, notificaciones, entrada a llamada, salida/expulsión, silenciar y ensordecer.

### Llamadas y compartición de pantalla (100% P2P)
- **Llamada única con botón unificado "Unirse" y audio persistente**: solo existe una llamada activa por conversación o grupo (con reconexión instantánea en un clic aunque hayas colgado, rechazado o sido expulsado, y cooldown autoritativo de 10 s por usuario al expulsar); todos los volúmenes y silencios individuales (por voz de participante y por audio de retransmisión, `0%–200%`) se guardan entre llamadas y reinicios.
- **Voz de alta fidelidad (48 kHz / 24-bit), supresión neural y sensibilidad de entrada**: ganancia propia de micrófono hasta el 200%, **supresión de ruido neural inteligente** (RNNoise GRU en Rust puro sin cortes en voz baja ni finales de frase), **control deslizante de sensibilidad con medidor de onda en vivo** y distinción estricta de privacidad entre silencio propio, silencio de moderación y silencio local.
- **Red 100% P2P directa (0 puertos abiertos, 0 bytes en el servidor, 0 reenvíos entre usuarios)**: transporte UDP directo **IPv6 + IPv4 Dual-Stack** con cifrado extremo a extremo (`X25519 + ChaCha20-Poly1305`), *hole punching* saliente sin abrir puertos en el router y **diagnóstico automático de NAT al iniciar** que avisa si tu router/operadora usa NAT simétrico o CGNAT.
- **Dos modos de escucha**: modo clásico **2D** o **sala espacial 3D binaural 360°** con atenuación realista por distancia, retardo interaural fraccional (ITD), sombra acústica de cabeza, pista frontal/trasera y sincronización instantánea sin tirones al arrastrar en el radar.
- **Compartir pantalla zero-copy acelerado por GPU hasta 100 Mbps / 120 FPS**: AV1, H.265/HEVC y H.264 (`PeakConstrainedVBR` con GOP de 10 s y VBV estricto) con resoluciones nativas exactas (`3440×1440`, `2560×1440`, `1920×1080`, etc.), decodificación hardware paralela por stream, reconfiguración en caliente con bloqueo anti-spam, **pacer Token-Bucket continuo**, **control de congestión AIMD con prioridad a la voz** (ajusta el bitrate del codificador en caliente sin cortar llamadas ni forzar IDRs), recuperación NACK con buffer de reordenación y PLI con cooldown, barra superior a pantalla completa centrada y opaca, panel de estadísticas técnicas con pico en ventana deslizante de 15 s y mosaico con esquinas redondeadas anti-aliased.
- **Audio de retransmisión espacial discreto (2.0 / 5.1 / 7.1) sin eco ni cortes**: captura WASAPI por proceso en Windows 10/11 respetando la máscara de canales nativa (`5.1` / `7.1`, con envío discreto de los 6/8 canales en BFP de 6 bits y virtualización binaural HRTF 360° en auriculares estéreo), excluyendo automáticamente el propio eco de la llamada.
- **Señalización de llamadas blindada y píldora flotante**: limpieza automática de sesiones fantasma, resolución de llamadas simultáneas y píldora animada en la barra superior con acceso directo a la sala y controles rápidos desde cualquier pestaña.

### Almacenamiento efímero, copias cifradas y privacidad
- **Arquitectura *Store-and-Forward* efímera (escalado asimétrico)**: el servidor solo actúa como buzón temporal cifrado (máximo **30 días** si un destinatario está desconectado). En cuanto los destinatarios confirman la recepción en su bóveda local (`SQLite WAL` + `synchronous = FULL`), los mensajes y archivos se eliminan automáticamente del disco del servidor; si un mensaje expira tras 30 días sin entregarse, el emisor recibe un aviso exacto en la burbuja.
- **Copias de seguridad cifradas (`.echobackup`) vinculadas a tu cuenta y a prueba de cortes de luz**: exporta e importa todo tu historial y archivos multimedia desde **Ajustes → Copias y Almacenamiento** o desde la **pantalla de inicio de sesión**. Cifrado `ChaCha20-Poly1305` vinculado exclusivamente a tu cuenta, verificación criptográfica completa antes del volcado atómico y fusión cronológica exacta sin duplicados.
- **Sincronización redundante de historial E2EE con relevo automático**: en cualquier chat o grupo puedes solicitar el historial a los miembros conectados; si varios aceptan y el donante principal se desconecta a mitad de envío, el segundo (o tercero) continúa automáticamente desde el punto exacto sin reenviar mensajes repetidos.
- **Panel de Ajustes por categorías, accesibilidad e idioma ES / EN**: selector dedicado de audio y dispositivos, notificaciones y sonidos propios, escala global de texto e interfaz (`85%–145%`), copias de seguridad e interfaz bilingüe Español / Inglés desde el primer arranque.
- **Fluidez nativa en cualquier monitor**: las animaciones y físicas de resortes (vuelo curvo de mensajes, *hero-morph* de perfiles y miembros, zoom-in/out de streams adaptado dinámicamente tras redimensionar la ventana y bombeo continuo de redibujo durante el redimensionamiento en Windows) se adaptan automáticamente a los hercios reales de tu pantalla (60–500 Hz+).
- **Arranque instantáneo con precarga paralela**: precarga simultánea de TLS, sesión, caché de chats, hardware detectado y avatares RGBA circulares en disco mientras inicializa la GPU, logrando aperturas casi instantáneas.
- **Cuentas seguras y backend escalable**: verificación **2FA por correo**, contraseñas Argon2id no bloqueantes, alertas instantáneas al añadir miembros a un grupo, timestamps convertidos a tu zona horaria local y servidor sobre **PostgreSQL 16** autoalojable con **0 puertos abiertos** (Cloudflare Tunnel).
- **Vínculos y calendario compartido**: directorio de amigos por `@usuario`, horarios recurrentes, prevención de solapamientos y anti-spam al ocupar fechas (contra eventos puntuales y horarios semanales) y semáforo exacto (**verde** libre, **amarillo** parcialmente ocupado, **rojo** día completo ocupado individual o combinado).

### Actualizaciones sin esfuerzo
- Cuando se publica una nueva versión en GitHub, Echo te avisa dentro de la propia aplicación.
- Con un clic descarga la nueva versión, verifica su huella `SHA-256`, sustituye el ejecutable de forma segura y reinicia la aplicación automáticamente manteniendo tu sesión y tus ajustes.

---

## Cómo empezar

### Descargar la aplicación (Windows)
1. Accede a la sección **[Releases](../../releases/latest)** de este repositorio.
2. Descarga `echo-chat.exe` y ejecútalo en la carpeta que prefieras.
3. Crea tu cuenta con verificación por correo o inicia sesión. A partir de ahí, las nuevas versiones se actualizarán directamente desde la aplicación.

### Compilar desde el código fuente
Si prefieres compilar el cliente tú mismo, solo necesitas tener instalado [Rust](https://www.rust-lang.org/):

```bash
git clone https://github.com/Edsonbs/Echo-Chat.git
cd Echo-Chat
cargo run --release --bin echo-chat
```

El ejecutable compilado se genera en `target/release/echo-chat.exe`.

---

## Estructura del proyecto

| Carpeta | Contenido |
| :--- | :--- |
| [`crates/`](./crates/README.md) | Aplicación de escritorio en Rust y módulos internos del cliente. |
| [`servidor/`](./servidor/README.md) | Backend autoalojable de alta concurrencia en Rust + PostgreSQL 16 listo para Docker con 0 puertos abiertos. |
| [`Web-Echo-Chat/`](./Web-Echo-Chat/index.html) | Página web oficial bilingüe (ES/EN) de presentación y descarga directa de Echo Chat. |

---

<div align="center">

<sub>Hecho con calma y atención al detalle · Echo Chat</sub>

</div>
