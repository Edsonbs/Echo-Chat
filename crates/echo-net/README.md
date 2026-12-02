<div align="center">

<br/>

# e c h o - n e t

*Sincronización con el servidor, tiempo real y conexiones de llamada.*

<br/>

[← Todos los módulos](../README.md) &nbsp;·&nbsp; [Inicio](../../README.md)

<br/>

</div>

---

Encargado de toda la comunicación de red del cliente con el servidor y con otros participantes.

## Qué contiene

- **Cliente HTTP** (`client.rs`): autenticación con 2FA por correo, sincronización de conversaciones, subida deduplicada por SHA-256 y descarga de avatares y adjuntos.
- **Tiempo real** (`ws.rs`, `protocol.rs`): recepción instantánea de mensajes, presencia, avisos de llamada y registro de duración de llamadas.
- **Conexiones directas** (`p2p.rs`): transporte directo cifrado para voz, vídeo y pantalla compartida entre participantes.
