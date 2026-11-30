<div align="center">

<br/>

# e c h o - d o m a i n

*Modelos y reglas fundamentales de Echo Chat.*

<br/>

[← Todos los módulos](../README.md) &nbsp;·&nbsp; [Inicio](../../README.md)

<br/>

</div>

---

Contiene la lógica central independiente de la interfaz y de la red.

## Qué define

- **Mensajes y formato** (`message.rs`): extracción de menciones, etiquetas y reconocimiento de plataformas en enlaces.
- **Permisos y grupos** (`permissions.rs`, `social.rs`): reglas de roles y acciones permitidas dentro de conversaciones y grupos.
- **Calendario compartido** (`calendar.rs`): cálculo de franjas libres comunes entre varios participantes.
- **Espacio acústico** (`spatial.rs`) y **multimedia** (`media.rs`): posicionamiento en la sala de llamadas 3D y perfiles de captura.
- **Contratos y tipos base** (`ids.rs`, `events.rs`, `ports.rs`, `error.rs`).
