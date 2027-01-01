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

- **Cliente HTTP** (`client.rs`): autenticación con 2FA por correo, sincronización de conversaciones y buzón efímero (*Store-and-Forward* con confirmaciones `ACK`), clave de copias cifradas por cuenta, subida deduplicada por SHA-256 y descarga de avatares y adjuntos.
- **Tiempo real** (`ws.rs`, `protocol.rs`): recepción instantánea de mensajes, expiraciones de entrega, presencia, avisos/señalización de llamada, registro de duración (`CALL_LOG`) y relevo de sincronización redundante de historial E2EE.
- **Conexiones directas P2P** (`p2p.rs`): transporte UDP directo Dual-Stack (**IPv6 + IPv4**) con STUN, diagnóstico automático de NAT/CGNAT y *hole punching* (Birthday-Paradox), cifrado extremo a extremo (`X25519 + ChaCha20-Poly1305` AEAD), **pacer Token-Bucket continuo**, **control de congestión AIMD con prioridad a la voz**, reensamblador deslizante con retención NACK y PLI con cooldown, y telemetría de pico en ventana deslizante de 15 s.
