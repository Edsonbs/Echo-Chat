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

- **Cliente HTTP** (`client.rs`): autenticación, sincronización de conversaciones, subida y descarga de avatares y adjuntos.
- **Tiempo real** (`ws.rs`, `protocol.rs`): recepción instantánea de mensajes, presencia y avisos de llamada.
- **Conexiones directas** (`p2p.rs`): transporte directo cifrado para voz, vídeo y pantalla compartida entre participantes.
