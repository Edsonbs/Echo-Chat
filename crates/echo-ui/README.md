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

- **Vistas principales** (`src/views/`): pantalla de acceso con 2FA e importación directa de copias cifradas (`auth_view.rs`), barra superior flotante con píldora de llamada animada (`call_overlay.rs`), lista de conversaciones con menú contextual (`sidebar.rs`), sala de chat con envío optimista y vuelo curvo (`chat_feed.rs`), contactos y solicitudes con *hero-morph* (`friends_panel.rs`), calendarios personal/1v1/grupal con semáforo (`calendar_panel.rs`), sala de llamadas 2D/3D con mosaico animado y panel de estadísticas técnicas (`spatial_room.rs`), visor de imágenes/streams a pantalla completa (`media_overlay.rs`), panel de Ajustes por categorías con accesibilidad (`85%–145%`), sonidos propios y copias de seguridad (`settings_panel.rs`), y ventanas modales con *hero-morph* anidado (`modals.rs`).
- **Bóveda local, copias cifradas y sincronización E2EE** (`vault.rs`, `session.rs`): almacenamiento local persistente, exportación/importación atómica de archivos `.echobackup` cifrados con `ChaCha20-Poly1305` vinculados a tu cuenta y sincronización redundante de historial entre miembros conectados con relevo automático.
- **Animaciones adaptativas al monitor y virtualización** (`spring.rs`, `physics_widgets.rs`, `tactile_button.rs`, `slide_transition.rs`, `mosaic_layout.rs`, `viewport.rs`): física de resortes y transiciones sincronizadas automáticamente a los hercios reales de la pantalla (60–500 Hz+).
- **Internacionalización, emojis y estilo visual** (`i18n.rs`, `emoji_catalog.rs`, `theme.rs`, `icons.rs`, `responsive.rs`, `time_fmt.rs`): interfaz bilingüe Español / Inglés, repertorio completo de emojis con buscador, paleta oscura *Echo Glass*, iconografía vectorial y diseño adaptable.
- **Icono nativo y actualizador integrado** (`build.rs`, `assets/`, `updater.rs`): incrustación del icono oficial (`echo-icon.ico`) en Windows, comprobación de releases en GitHub, validación `SHA-256` y reinicio automático limpio.
