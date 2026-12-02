<div align="center">

<br/>

# e c h o - m e d i a

*Audio en llamadas 2D/3D, tonos personalizados, notas de voz, cámara y compartición de pantalla.*

<br/>

[← Todos los módulos](../README.md) &nbsp;·&nbsp; [Inicio](../../README.md)

<br/>

</div>

---

Agrupa la captura, codificación y reproducción multimedia del cliente.

## Qué contiene

- **Motor de audio y tonos** (`audio.rs`, `spatial_codec.rs`, `assets/`): captura de micrófono de alta fidelidad (48 kHz / 24-bit), mezcla 2D y espacial 3D, tono de llamada embebido en bucle (`call_ringtone.wav`), sonido de notificación sensible al foco (`notification.wav`), silenciado/ensordecido y notas de voz con cambio de velocidad sin microcortes (NCC-WSOLA).
- **Captura de vídeo y pantalla** (`capture.rs`): detección de monitores y cámaras web, captura de pantalla de alto rendimiento y perfiles de calidad configurables (resolución, FPS y bitrate).
