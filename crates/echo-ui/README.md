<div align="center">

<br/>

# e c h o - u i

*Interfaz gráfica, animaciones y experiencia de escritorio de Echo Chat.*

<br/>

[← Todos los módulos](../README.md) &nbsp;·&nbsp; [Inicio](../../README.md)

<br/>

</div>

---

Este módulo es el punto de entrada de la aplicación (`echo-chat`) y reúne todo lo que el usuario ve e interactúa en pantalla.

## Qué contiene

- **Vistas principales** (`src/views/`): pantalla de acceso, barra superior flotante, lista de conversaciones, sala de chat, contactos y solicitudes, calendario personal y compartido, sala de llamadas, visor de imágenes y ventanas emergentes.
- **Animaciones y transiciones**: física de resortes (`spring.rs`), transiciones deslizantes entre chats y pestañas (`slide_transition.rs`) y morphing suave al abrir perfiles o menús.
- **Estilo visual** (`theme.rs`, `icons.rs`, `responsive.rs`): paleta oscura *Echo Glass*, iconografía vectorial y diseño adaptable a distintos tamaños de ventana.
- **Actualizador integrado** (`updater.rs`): comprobación de nuevas versiones, descarga segura con verificación de integridad y reinicio automático limpio.
