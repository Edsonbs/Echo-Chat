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

- **Motor de audio y tonos** (`audio.rs`, `spatial_codec.rs`, `assets/`): captura de micrófono de alta fidelidad (48 kHz / 24-bit) con **supresión de ruido neural inteligente** opcional (`nnnoiseless` RNNoise GRU con protección de finales de frase, filtro anti-teclado y bypass de 0% CPU), ganancia propia hasta el 200%, mezcla 2D y espacial 3D binaural, códec de audio de pantalla multicanal discreto (`2.0` / `5.1` / `7.1` con virtualización binaural HRTF 360°), tonos embebidos (`call_ringtone.wav`, `notification.wav`) y sonidos personalizados del usuario, silenciado/ensordecido y notas de voz con cambio de velocidad sin microcortes (NCC-WSOLA).
- **Captura de vídeo y pantalla** (`capture.rs`): detección de monitores y cámaras web, captura de pantalla GPU *zero-copy* con perfiles configurables (resolución nativa, 24–120 FPS y 6–100 Mbps), ajuste adaptativo de bitrate bajo congestión sin reconstruir el codificador y decodificación hardware paralela por stream.
