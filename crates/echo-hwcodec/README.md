<div align="center">

<br/>

# e c h o - h w c o d e c

*Integración nativa de Windows para vídeo GPU, notificaciones, tasa de refresco y entrada IME.*

<br/>

[← Todos los módulos](../README.md) &nbsp;·&nbsp; [Inicio](../../README.md)

<br/>

</div>

---

Aísla las integraciones específicas del sistema operativo para mantener el resto del cliente en Rust 100% seguro (`#![forbid(unsafe_code)]`).

## Qué contiene

- **Vídeo acelerado por GPU** (`win_dxgi_mf.rs`, `lib.rs`): captura DXGI y codificación/decodificación por hardware (AV1, H.265/HEVC y H.264) en Windows con respaldo automático.
- **Notificaciones y pantalla** (`win_notify.rs`): notificaciones nativas de Windows silenciosas (delegando el sonido en el audio personalizado de Echo Chat) y consulta nativa de la tasa de refresco del monitor (Hz).
- **Entrada de emojis del sistema** (`win_ime.rs`): integración nativa con el panel de emojis de Windows (`Win` + `.`) dentro del chat.
