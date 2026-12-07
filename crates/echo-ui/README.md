<div align="center">

<br/>

# e c h o - u i

*Interfaz gráfica, animaciones a hercios nativos y experiencia de escritorio de Echo Chat.*

<br/>

[← Todos los módulos](../README.md) &nbsp;·&nbsp; [Inicio](../../README.md)

<br/>

</div>

---

Este módulo es el punto de entrada de la aplicación (`echo-chat`) y reúne todo lo que el usuario ve e interactúa en pantalla.

## Qué contiene

- **Vistas principales** (`src/views/`): pantalla de acceso con 2FA, barra superior flotante con píldora de llamada animada, lista de conversaciones con menú contextual por clic derecho, sala de chat con envío optimista y vuelo curvo sin recortes, contactos y solicitudes con *hero-morph* exacto, calendarios personal/1v1/grupal con semáforo verde/amarillo/rojo y panel directo de eventos, sala de llamadas 2D/3D con mosaico animado, ganancia propia de micrófono al 200% y toggle de supresión de ruido inteligente, visor de imágenes y streams a pantalla completa con zoom-in/out suave y ventanas emergentes con *hero-morph* anidado para perfiles dentro de grupos.
- **Animaciones adaptativas al monitor** (`spring.rs`, `physics_widgets.rs`, `tactile_button.rs`): física de resortes y transiciones fluidas sincronizadas automáticamente a la tasa de refresco real de la pantalla (60 Hz hasta 500 Hz+).
- **Catálogo de emojis y estilo visual** (`emoji_catalog.rs`, `theme.rs`, `icons.rs`, `responsive.rs`): repertorio completo de emojis con buscador, paleta oscura *Echo Glass*, iconografía vectorial y diseño adaptable.
- **Arranque instantáneo e icono nativo** (`session.rs`, `build.rs`, `assets/`): restauración directa de sesión sin parpadeo de login e incrustación del icono oficial (`echo-icon.ico`) en el ejecutable de Windows.
- **Actualizador integrado** (`updater.rs`): comprobación de nuevas releases en GitHub, validación `SHA-256` y reinicio automático limpio.
