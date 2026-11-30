<div align="center">

<br/>

# E C H O &nbsp; C H A T

*Un espacio tranquilo, cuidado y privado para conversar, hablar en llamada y organizar planes con los tuyos.*

<br/>

[Características](#características) &nbsp;·&nbsp; [Cómo empezar](#cómo-empezar) &nbsp;·&nbsp; [Estructura](#estructura-del-proyecto) &nbsp;·&nbsp; [Servidor propio](./servidor/README.md)

<br/>

</div>

---

**Echo Chat** es una aplicación de escritorio pensada para el día a día con amigos y grupos pequeños. Reúne mensajería, notas de voz, llamadas, videollamadas, compartición de pantalla y un calendario de disponibilidad compartida dentro de una interfaz oscura, limpia y con transiciones suaves.

Todo está diseñado para que abrir una conversación, saltar a una llamada o cuadrar una quedada resulte natural y sin distracciones.

---

## Características

### Mensajería y grupos
- **Chats privados y grupos** con gestión de roles (*Propietario*, *Admin* y *Miembro*), información editable e historial organizado por días.
- **Respuestas con contexto**: al pulsar sobre un mensaje citado te lleva directamente al mensaje original y lo resalta brevemente.
- **Menciones y etiquetas**: autocompletado con `@usuario` y filtrado rápido por `#etiquetas` dentro de cada conversación.
- **Notas de voz completas**: grabación directa desde la barra de escritura con forma de onda en vivo, selector de velocidad (`×1` hasta `×2,5`) y barra interactiva para adelantar o retroceder al punto exacto.
- **Imágenes, GIFs y archivos**: pega capturas desde el portapapeles, envía archivos adjuntos, visualiza GIFs en bucle y abre imágenes a pantalla completa con zoom y desplazamiento suave.
- **Detalles pensados para escritorio**: selección automática de la barra de escritura al abrir un chat, soporte para el selector de emojis de Windows (`Win` + `.`) y desplazamiento tipo navegador al pulsar la rueda del ratón.

### Llamadas y compartición de pantalla
- **Voz y vídeo** con control individual del volumen de cada participante, selección de micrófono y cámara, y opción para silenciarse o ensordecerse.
- **Dos formas de escuchar**: modo clásico estándar o **sala espacial 3D**, donde puedes moverte y situar a tus amigos a tu alrededor.
- **Compartir pantalla** con vista previa ampliable a pantalla completa.
- **Controles siempre a mano**: mientras estás en una llamada, una píldora dedicada en la barra superior te permite volver a la sala, silenciarte, ensordecerte o colgar desde cualquier pestaña.

### Vínculos y calendario compartido
- **Directorio de amigos** por identificador público (`@usuario`), con gestión de solicitudes entrantes y enviadas.
- **Tu calendario personal**: define tus horarios semanales habituales y marca días u horas ocupadas.
- **Disponibilidad en común**: desde el perfil de cualquier amigo o grupo puedes consultar los días y franjas horarias en los que todos estáis libres, sin exponer detalles innecesarios.

### Actualizaciones sin esfuerzo
- Cuando se publica una nueva versión en GitHub, Echo te avisa dentro de la propia aplicación.
- Con un clic descarga la nueva versión, comprueba su integridad, sustituye el ejecutable de forma segura y reinicia la aplicación automáticamente manteniendo tu sesión y tus ajustes.

---

## Cómo empezar

### Descargar la aplicación (Windows)
1. Accede a la sección **[Releases](../../releases/latest)** de este repositorio.
2. Descarga `echo-chat.exe` y ejecútalo en la carpeta que prefieras.
3. Crea tu cuenta o inicia sesión. A partir de ahí, las nuevas versiones se actualizarán directamente desde la aplicación.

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
| [`crates/`](./crates/README.md) | Aplicación de escritorio y módulos internos del cliente. |
| [`servidor/`](./servidor/README.md) | Servidor autoalojable listo para desplegar con Docker o en Linux. |

---

<div align="center">

<sub>Hecho con calma y atención al detalle · Echo Chat</sub>

</div>
