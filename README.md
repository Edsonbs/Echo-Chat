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
- **Notificaciones inteligentes**: sonido de notificación personalizado únicamente cuando llega un mensaje en un chat distinto al que estás mirando, y tono de llamada en bucle para llamadas entrantes.

### Llamadas y compartición de pantalla (100% P2P)
- **Voz de alta fidelidad (48 kHz / 24-bit) y vídeo** con control individual de volumen por participante (0%–200%), ganancia propia de micrófono hasta el 200% (con clic derecho sobre ti mismo o desde el desplegable de micrófono), **supresión de ruido neural inteligente activable/desactivable** (RNNoise GRU en Rust puro con protección de finales de frase y filtro anti-teclado de bajísimo consumo, <0,4% CPU), selección de dispositivos y controles rápidos de silenciar o ensordecer.
- **Dos modos de escucha**: modo clásico **2D** o **sala espacial 3D** con atenuación natural calibrada para mantener voces claras y nítidas en todo el radar.
- **Compartir pantalla zero-copy acelerado por GPU** (AV1, H.265/HEVC y H.264 en AMD, NVIDIA e Intel) con cambio de resolución, FPS y bitrate **en caliente sin cortes**, negociación automática de códec con GPUs sin AV1, recuperación NACK/PLI, visor a pantalla completa negro sin bordes con **animación suave de zoom-in/zoom-out** desde el mosaico y vista previa blurreada opt-in.
- **Audio de retransmisión sin eco**: captura WASAPI por proceso en Windows 10/11 que excluye automáticamente el audio de la propia aplicación Echo Chat y de Discord para evitar que nadie se escuche a sí mismo al comentar un directo.
- **Señalización de llamadas blindada y píldora flotante**: limpieza automática de sesiones fantasma, resolución de llamadas simultáneas y píldora animada en la barra superior con acceso directo a la sala y controles rápidos desde cualquier pestaña.

### Rendimiento, privacidad y calendario compartido
- **Fluidez nativa en cualquier monitor**: las animaciones y físicas de resortes (vuelo curvo de mensajes desde el campo de texto, *hero-morph* de perfiles —incluso anidado al abrir miembros dentro de la configuración de un grupo/conversación manteniendo el panel detrás—, zoom-in/out de streams a pantalla completa y caída con mini-rebote en el mosaico) se adaptan automáticamente a la tasa de refresco real de tu pantalla (60 Hz, 144 Hz, 240 Hz, 360 Hz, 500 Hz+).
- **Arranque instantáneo**: apertura directa a tus chats sin parpadeo de la pantalla de inicio de sesión cuando ya estás autenticado, con icono nativo en Windows.
- **Cuentas seguras y backend escalable**: verificación **2FA por correo**, contraseñas Argon2id no bloqueantes, 1 cuenta por correo con unicidad estricta insensible a mayúsculas, fotos de perfil normalizadas y sincronizadas en tiempo real y servidor sobre **PostgreSQL 16** autoalojable con **0 puertos abiertos** (Cloudflare Tunnel) y borrado físico real de archivos eliminados.
- **Vínculos y calendario compartido**: directorio de amigos por `@usuario`, horarios recurrentes, días ocupados y calendarios personales, 1v1 y grupales con semáforo exacto (**verde** libre, **amarillo** parcialmente ocupado, **rojo** día completo ocupado individual o combinado) y panel directo de eventos del día seleccionado.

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

---

<div align="center">

<sub>Hecho con calma y atención al detalle · Echo Chat</sub>

</div>
