<div align="center">

<br/>

# e c h o - s t o r a g e

*Persistencia local y modelos de datos del cliente.*

<br/>

[← Todos los módulos](../README.md) &nbsp;·&nbsp; [Inicio](../../README.md)

<br/>

</div>

---

Gestiona la base de datos SQLite local y las estructuras de datos compartidas para usuarios, conversaciones, mensajes, permisos, calendario y preferencias del dispositivo.

## Qué contiene

- **Esquema y repositorios** (`schema.rs`, `repository.rs`, `social_calendar_repo.rs`): lectura y guardado de preferencias locales y modelos relacionales.
- **Modelos de cliente** (`models.rs`): tipos listos para mostrar conversaciones, adjuntos, participantes, amigos y horarios en la interfaz.
