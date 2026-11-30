<div align="center">

<br/>

# e c h o - h w c o d e c

*Integración nativa del sistema para vídeo y entrada de texto.*

<br/>

[← Todos los módulos](../README.md) &nbsp;·&nbsp; [Inicio](../../README.md)

<br/>

</div>

---

Aísla las integraciones específicas del sistema operativo para mantener el resto del cliente limpio y seguro.

## Qué contiene

- **Vídeo nativo** (`win_dxgi_mf.rs`, `lib.rs`): soporte de captura y codificación/decodificación acelerada en Windows con respaldo automático.
- **Entrada de emojis del sistema** (`win_ime.rs`): integración nativa con el panel de emojis de Windows (`Win` + `.`) para escribir con total normalidad dentro del chat.
