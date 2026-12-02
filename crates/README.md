<div align="center">

<br/>

# C R A T E S

*Organización modular del cliente de escritorio de Echo Chat.*

<br/>

[Volver al inicio](../README.md) &nbsp;·&nbsp; [Servidor](../servidor/README.md)

<br/>

</div>

---

El cliente de **Echo Chat** está dividido en módulos pequeños con responsabilidades claras. Cada carpeta se encarga de una parte concreta de la experiencia para mantener el proyecto ordenado y fácil de evolucionar.

## Mapa de módulos

| Módulo | Responsabilidad |
| :--- | :--- |
| [`echo-ui`](./echo-ui/README.md) | Interfaz de escritorio, vistas, animaciones, temas y auto-actualizador. |
| [`echo-domain`](./echo-domain/README.md) | Reglas centrales: mensajes, permisos de grupo, audio espacial y calendario. |
| [`echo-application`](./echo-application/README.md) | Coordinación de casos de uso entre el dominio y los adaptadores. |
| [`echo-storage`](./echo-storage/README.md) | Persistencia local en SQLite y modelos de datos del cliente. |
| [`echo-net`](./echo-net/README.md) | Comunicación con el servidor, tiempo real y conexiones directas en llamadas. |
| [`echo-media`](./echo-media/README.md) | Audio de llamadas (2D/3D), tonos personalizados, notas de voz, cámara y pantalla. |
| [`echo-hwcodec`](./echo-hwcodec/README.md) | Integración nativa de Windows: vídeo GPU, notificaciones, tasa de refresco (Hz) y emojis. |
| [`echo-unfurl`](./echo-unfurl/README.md) | Tarjetas de vista previa para enlaces compartidos en el chat. |

---

<div align="center">

<sub><a href="../README.md">← Volver a Echo Chat</a></sub>

</div>
