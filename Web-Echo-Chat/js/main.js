(() => {
  'use strict';

  const GITHUB_REPO = 'Edsonbs/Echo-Chat';
  const FALLBACK_VERSION = 'v1.9.1';
  const FALLBACK_DOWNLOAD_URL = `https://github.com/${GITHUB_REPO}/releases/latest/download/echo-chat.exe`;
  const RELEASE_CACHE_KEY = 'echo_chat_latest_release_v1';
  const RELEASE_CACHE_TTL_MS = 10 * 60 * 1000;
  const LANG_STORAGE_KEY = 'echo_web_lang';

  // =========================================================================
  // 0. Full Bilingual Dictionary (ES / EN) with automatic browser detection
  // =========================================================================
  const I18N = {
    es: {
      page_title: 'Echo Chat — Habla, juega y comparte pantalla a 120 FPS sin límites',
      page_desc:
        'Echo Chat es la aplicación de código abierto, nativa y ultraligera para Windows creada para tus grupos de amigos: chat cifrado, audio espacial 3D, supresión de ruido inteligente, retransmisiones GPU Zero-Copy a 120 FPS con mínimo consumo y calendario de grupo con semáforo.',
      'nav.features': 'Funciones',
      'nav.performance': 'Rendimiento',
      'nav.performance_long': 'Rendimiento ultraligero',
      'nav.security': 'Seguridad',
      'nav.security_long': 'Privacidad y código abierto',
      'nav.start': 'Cómo empezar',
      'nav.faq': 'Dudas',
      'nav.faq_long': 'Preguntas frecuentes',
      'nav.language': 'Idioma',
      'nav.download': 'Descargar .exe',
      'nav.download_long': 'Descargar Echo Chat (.exe)',
      'hero.free': '100% Gratis',
      'hero.opensource': 'Código Abierto',
      'hero.title':
        'Habla, juega y comparte pantalla <span class="text-gradient">sin límites ni lag.</span>',
      'hero.subtitle':
        '<strong>Echo Chat</strong> es una aplicación 100% nativa en Rust, de <strong>código abierto</strong> y ultraligera para Windows: mensajes y llamadas <strong>cifrados</strong>, <strong>audio espacial 3D</strong>, retransmisiones en GPU hasta <strong>120 FPS y 100 Mbps</strong> con impacto mínimo en tu PC y un calendario inteligente para quedar con tus amigos en segundos.',
      'hero.download_win': 'Descargar para Windows',
      'hero.preview': 'Ver la app por dentro',
      'hero.meta':
        'Descarga directa de <code>echo-chat.exe</code> <span class="meta-sep">·</span> <span class="js-size-badge">~25 MB</span> <span class="meta-sep">·</span> Código abierto verificable · Sin suscripciones · Auto-actualizable',
      'tabs.chat': 'Chat y Notas de Voz',
      'tabs.call3d': 'Llamadas y Audio 3D',
      'tabs.stream': 'Directos 120 FPS',
      'tabs.calendar': 'Calendario Semáforo',
      'showcase.zoom': 'Click para ampliar',
      'hi.1.title': 'Consumo ultraligero',
      'hi.1.desc': 'Nativa en Rust + GPU Zero-Copy: sin navegadores ocultos ni caídas de FPS al jugar.',
      'hi.2.title': 'Hasta 120 FPS y Audio 3D',
      'hi.2.desc': 'Vídeo nativo hasta 100 Mbps y sonido espacial inmersivo 3D / multicanal gratis.',
      'hi.3.title': 'Cifrado y Código Abierto',
      'hi.3.desc': 'Llamadas E2EE (X25519 + ChaCha20), mensajes cifrados y 100% código auditable.',
      'hi.4.title': 'Calendario Semáforo',
      'hi.4.desc': 'Verde, amarillo y rojo para encontrar al instante qué día estáis todos libres.',
      'feat.eyebrow': 'Todo en un solo lugar',
      'feat.title':
        'Diseñada para que todo funcione <span class="text-gradient">fluido, bonito y sin enredos.</span>',
      'feat.sub':
        'Ya sea para echar unas partidas, compartir proyectos en alta definición, charlar toda la tarde o cuadrar una quedada, Echo Chat cuida cada detalle sin pedirte conocimientos técnicos ni suscripciones.',
      'b1.chip': 'Retransmisión de pantalla',
      'b1.title': 'Comparte tu pantalla como si estuvieran frente a tu monitor',
      'b1.desc':
        'Elige resolución nativa (incluso monitores ultrawide <strong>3440×1440</strong>), de <strong>24 a 120 FPS</strong> y hasta <strong>100 Mbps</strong> en AV1, HEVC o H.264. Todo corre directamente dentro de tu tarjeta gráfica (<strong>Zero-Copy</strong>), sin copiar fotogramas a RAM ni restar fluidez a tus partidas.',
      'b1.li1':
        '<strong>Audio espacial inmersivo multicanal:</strong> compatible con sonido estéreo de alta fidelidad y audio envolvente discreto <strong>5.1 / 7.1</strong> para videojuegos y contenido multimedia.',
      'b1.li2':
        '<strong>Audio limpio y sin ecos:</strong> aísla automáticamente tu llamada del sonido del escritorio para que tus amigos solo escuchen lo que compartes con total nitidez.',
      'b1.li3':
        '<strong>Activación bajo demanda:</strong> cada amigo elige con un clic si quiere abrir tu directo en pantalla completa, ahorrando batería, GPU y datos cuando no lo está mirando.',
      'b1.badge': 'AV1 · 120 FPS · 0.00% pérdida',
      'b2.chip': 'Voz y Audio Espacial 3D',
      'b2.title': 'Escucha a cada amigo alrededor de ti, sin teclados de fondo',
      'b2.desc':
        'Activa el <strong>modo 3D</strong> y muévete por la sala con un clic para situar a tus amigos a izquierda, derecha o detrás con sensación realista de distancia, o vuelve al modo 2D clásico en cualquier instante.',
      'b2.li1':
        '<strong>Supresión de ruido inteligente:</strong> elimina golpes de teclado mecánico y ventiladores sin cortarte el principio ni el final de las frases.',
      'b2.li2':
        '<strong>Volúmenes que se recuerdan:</strong> ajusta a cada amigo o retransmisión hasta el 200% y Echo guarda tus preferencias automáticamente.',
      'b2.li3':
        '<strong>Una única llamada por grupo:</strong> si alguien se desconecta, vuelve a entrar en un clic con el botón verde <em>«Unirse»</em> sin molestar a nadie.',
      'b2.badge': 'Sala 3D Interactiva · P2P Directo',
      'b3.chip': 'Organización sin dramas',
      'b3.title': 'Calendario Semáforo para quedar con tus amigos',
      'b3.desc':
        'Guarda una sola vez tus horarios recurrentes (trabajo, clases, gimnasio) o días ocupados. Cuando abras cualquier grupo, Echo cruza los horarios de todos y colorea el mes al instante:',
      'b3.green': 'Verde · Todos libres',
      'b3.amber': 'Amarillo · Hueco parcial',
      'b3.red': 'Rojo · Día ocupado',
      'b4.chip': 'Mensajería y Personalización',
      'b4.title': 'Chat ágil, notas de voz de estudio y tus propios sonidos',
      'b4.desc':
        'Responde citando mensajes, pega fotos con <code>Ctrl + V</code>, envía <strong>notas de voz con calidad de estudio (hasta 48 kHz · 24 bits PCM sin compresión)</strong> que puedes acelerar sin roboteo, y personaliza el idioma (ES/EN), el tamaño de la interfaz y los sonidos a tu gusto.',
      'b4.c1': 'Notas de voz hasta 48 kHz · 24 bits',
      'b4.c2': 'Visor de fotos con zoom',
      'b4.c3': 'Sonidos personalizados',
      'b4.c4': 'Accesibilidad e idioma ES / EN',
      'perf.eyebrow': 'Ingeniería nativa en Rust',
      'perf.title':
        'Diseñada para no robarle <span class="text-gradient">ni un FPS a tu PC.</span>',
      'perf.sub':
        'A diferencia de aplicaciones basadas en navegadores web ocultos que devoran gigas de RAM y saturan el procesador, Echo Chat es un binario nativo en <strong>Rust</strong> con renderizado GPU bajo demanda y captura Zero-Copy.',
      'perf.1.title': 'En reposo y segundo plano',
      'perf.1.desc': 'La interfaz solo dibuja fotogramas cuando interactúas o hay animaciones activas.',
      'perf.2.title': '100% en memoria de GPU',
      'perf.2.desc': 'Captura DXGI, escalado y codificación AV1/HEVC/H.264 sin copiar vídeo por la RAM ni cargar la CPU.',
      'perf.3.val': 'Auto-Pausa',
      'perf.3.title': 'Ahorro al jugar en pantalla completa',
      'perf.3.desc': 'Al cambiar de ventana, la previsualización local se pausa automáticamente mientras sigues retransmitiendo a tope.',
      'perf.4.val': '100% Nativa',
      'perf.4.title': 'Sin Electron ni Chromium',
      'perf.4.desc': 'Arranque casi instantáneo, consumo mínimo de memoria y supresión de ruido ultraligera en tiempo real.',
      'sec.eyebrow': 'Privacidad, Seguridad y Transparencia',
      'sec.title':
        'Tus conversaciones, voz y pantalla, <span class="text-gradient">siempre cifradas y auditables.</span>',
      'sec.sub':
        'Cada capa de Echo Chat está protegida con criptografía moderna verificada y publicada como software de código abierto para que tengas tranquilidad total sobre lo que ejecuta tu PC.',
      'sec.1.title': 'Llamadas y pantallas cifradas de extremo a extremo',
      'sec.1.desc':
        'Al iniciar una llamada se negocian claves efímeras <strong>X25519</strong> y cada paquete de voz, cámara y pantalla viaja cifrado con <strong>ChaCha20-Poly1305 AEAD</strong> directamente entre los participantes (P2P).',
      'sec.2.title': 'Mensajes y adjuntos cifrados en tránsito y en reposo',
      'sec.2.desc':
        'Todo el chat circula sobre <strong>HTTPS / WSS (TLS)</strong> con almacenamiento efímero cifrado (<strong>ChaCha20-Poly1305</strong>): el servidor borra los mensajes automáticamente en cuanto se entregan en tu PC, y puedes proteger tu historial con copias cifradas <code>.echobackup</code> o sincronización E2EE con tu grupo.',
      'sec.3.title': 'Contraseñas Argon2id, 2FA y sesiones protegidas',
      'sec.3.desc':
        'Las contraseñas jamás se guardan en texto plano: usan hash <strong>Argon2id</strong> con sal criptográfica, verificación en dos pasos por correo, tokens de sesión <strong>SHA-256</strong> y defensa contra fuerza bruta.',
      'sec.4.title': 'Cero puertos abiertos y actualizaciones verificadas',
      'sec.4.desc':
        'Echo Chat nunca abre puertos en tu router ni expone tu red local. Además, cada actualización automática verifica su firma <strong>SHA-256</strong> y reemplaza el ejecutable de forma atómica y segura.',
      'oss.tag': '100% CÓDIGO ABIERTO · TRANSPARENCIA TOTAL',
      'oss.title': 'Sin secretos ni telemetría oculta: puedes auditar cada línea',
      'oss.desc':
        'Echo Chat es una aplicación <strong>100% código abierto</strong>. Tanto el cliente nativo en Rust como el servidor son completamente públicos en GitHub para que cualquier usuario o desarrollador pueda comprobar exactamente cómo se cifran tus datos, cómo funciona el audio P2P y verificar que no existe rastreo ni comportamiento oculto.',
      'oss.btn': 'Ver código fuente en GitHub',
      'p2p.title': 'Nota sobre conexiones directas P2P y operadoras de Internet',
      'p2p.desc':
        'Para ofrecer llamadas y retransmisiones de máxima calidad sin servidores intermedios ni abrir puertos en tu router, Echo Chat utiliza <strong>conexiones directas P2P</strong> entre participantes. Algunas operadoras de Internet aplican restricciones de red (como <strong>CGNAT</strong> o routers con <strong>NAT simétrica</strong> que cambian el puerto en cada envío) que pueden impedir el enlace directo con ciertos amigos. Si tu conexión tiene esta limitación, <strong>Echo Chat la detecta automáticamente al iniciarse</strong> y te avisa de forma clara para que sepas el motivo (y cómo solucionarlo activando IPv6 o pidiendo a tu operadora salir de CGNAT).',
      'steps.eyebrow': 'Fácil desde el primer clic',
      'steps.title': 'Empieza a usar Echo Chat en menos de 1 minuto.',
      'steps.sub': 'No necesitas instalar programas extra, ni abrir puertos en tu router, ni tocar configuraciones complicadas.',
      'steps.1.title': 'Descarga y abre <code>echo-chat.exe</code>',
      'steps.1.desc': 'Pulsa el botón de descarga para bajar el ejecutable más reciente. Es un único archivo listo para abrirse al momento.',
      'steps.1.tip':
        '<strong>¿Ves el aviso azul de Windows?</strong> Al ser una app independiente de código abierto, la primera vez pulsa <em>«Más información» → «Ejecutar de todas formas»</em>.',
      'steps.2.title': 'Crea tu perfil y añade a tus amigos',
      'steps.2.desc':
        'Elige idioma (Español o English), tu nombre, foto de perfil y tu <code>@usuario</code>. Envía solicitudes de amistad o crea un grupo con todos tus amigos en segundos.',
      'steps.2.tip':
        '<strong>Tip rápido:</strong> Abre el icono de <em>Ajustes (engranaje)</em> arriba para probar tu micro en directo, ajustar el tamaño de la interfaz y elegir tus sonidos.',
      'steps.3.title': 'Habla, retransmite o planea quedadas',
      'steps.3.desc':
        'Inicia una llamada con un clic, activa el audio espacial 3D, comparte tu pantalla hasta a 120 FPS o abre el calendario para ver qué días estáis todos libres.',
      'steps.3.tip':
        '<strong>Sin cortes:</strong> Si te sales de una llamada por error, vuelve a entrar cuando quieras desde el botón verde <em>«Unirse»</em>.',
      'faq.eyebrow': 'Preguntas frecuentes',
      'faq.title': 'Resolvemos tus dudas en segundos.',
      'faq.1.q': '¿Echo Chat es gratis y de código abierto de verdad?',
      'faq.1.a':
        'Sí, es <strong>100% gratis y de código abierto</strong>. Todas las funciones —compartir pantalla en resolución nativa hasta 120 FPS y 100 Mbps, audio espacial 3D, sonido multicanal inmersivo, notas de voz hasta 48 kHz · 24 bits y calendario grupal— están disponibles sin suscripciones, y todo el código fuente puede revisarse públicamente en GitHub.',
      'faq.2.q': '¿Por qué a veces una llamada P2P puede fallar con ciertas operadoras de Internet?',
      'faq.2.a':
        'Echo Chat conecta las llamadas y directos de forma <strong>100% directa entre ordenadores (P2P)</strong> sin servidores intermedios ni abrir puertos en tu router. En algunas compañías de Internet el router o la operadora aplica <strong>CGNAT</strong> o <strong>NAT simétrica</strong> (asignando un puerto aleatorio distinto en cada conexión), lo que puede impedir que dos usuarios se alcancen directamente. Si tu red tiene ese comportamiento, <strong>Echo Chat lo detecta automáticamente al abrirse</strong> y te avisa de inmediato para que sepas que se debe a la configuración de tu operadora y no a un fallo de la aplicación (suele resolverse activando IPv6 en el router o solicitando a tu operadora salir de CGNAT).',
      'faq.3.q': '¿Qué privacidad y cifrado ofrece Echo Chat?',
      'faq.3.a':
        'Todas las llamadas de voz, cámaras y retransmisiones P2P están cifradas de extremo a extremo con <strong>X25519 + ChaCha20-Poly1305 AEAD</strong>. Los mensajes y adjuntos viajan por <strong>TLS</strong>, solo permanecen cifrados en el servidor mientras un destinatario está desconectado (borrándose automáticamente al entregarse en tu bóveda local con soporte de copias cifradas <code>.echobackup</code>), y las contraseñas se protegen con <strong>Argon2id</strong> más verificación en dos pasos (2FA) por correo.',
      'faq.4.q': '¿Consume mucha RAM o quita FPS mientras juego?',
      'faq.4.a':
        'Al contrario: al estar programada de forma nativa en <strong>Rust</strong> (sin navegador web embebido), consume muy poca memoria, se mantiene cerca del <strong>0% de CPU en reposo</strong> y usa captura <strong>Zero-Copy</strong> directamente en el chip de vídeo de tu GPU. Además, al pasar a tu juego en pantalla completa, pausa la previsualización local para reservar el máximo rendimiento a tu partida.',
      'faq.5.q': '¿Por qué Windows puede mostrar un aviso de SmartScreen al abrirla por primera vez?',
      'faq.5.a':
        'Windows Defender SmartScreen muestra por defecto una alerta preventiva con cualquier aplicación independiente nueva que no pague un certificado corporativo anual. Como Echo Chat es <strong>100% código abierto</strong>, puedes revisar su código fuente completo en GitHub antes de ejecutarlo. La primera vez solo pulsa <strong>«Más información»</strong> → <strong>«Ejecutar de todas formas»</strong>; cada futura actualización verifica su firma criptográfica <strong>SHA-256</strong> automáticamente.',
      'faq.6.q': '¿Cómo actualizo Echo Chat cuando sale una nueva versión?',
      'faq.6.a':
        'No hace falta volver a descargar nada manualmente. La propia aplicación detecta cuando existe una versión nueva, te muestra un aviso discreto y, si aceptas, la descarga, comprueba su SHA-256 y se reinicia actualizada en pocos segundos conservando tu sesión y ajustes.',
      'cta.title': '¿Listo para hablar y ver a tus amigos como nunca?',
      'cta.desc':
        'Descarga ahora la última versión de Echo Chat para Windows y empieza a disfrutar de llamadas cristalinas, audio 3D y retransmisiones a 120 FPS sin coste y con total transparencia open source.',
      'cta.btn': 'Descargar echo-chat.exe',
      'cta.sha': 'Verificar SHA-256',
      'cta.github': 'Código en GitHub',
      'footer.tag': 'Mensajería cifrada, audio espacial 3D y retransmisiones open source en Rust.',
      'footer.source': 'Código abierto',
      'footer.download': 'Descargar última versión',
      'footer.version_prefix': 'Versión actual',
      'footer.love': 'Hecho en Rust de código abierto para tus grupos de amigos.',
      'lb.close': 'Cerrar',
      'toast.downloading': 'Descargando Echo Chat',
      'toast.desc':
        'Si Windows muestra SmartScreen la primera vez, pulsa <em>«Más información → Ejecutar de todas formas»</em>.',
    },
    en: {
      page_title: 'Echo Chat — Talk, game, and stream at 120 FPS without limits',
      page_desc:
        'Echo Chat is the open-source, native, ultra-lightweight Windows desktop app built for friend groups: encrypted chat, 3D spatial audio, smart noise suppression, Zero-Copy GPU 120 FPS screen sharing, and traffic-light group calendar.',
      'nav.features': 'Features',
      'nav.performance': 'Performance',
      'nav.performance_long': 'Ultra-lightweight performance',
      'nav.security': 'Security',
      'nav.security_long': 'Privacy & Open Source',
      'nav.start': 'Get Started',
      'nav.faq': 'FAQ',
      'nav.faq_long': 'Frequently asked questions',
      'nav.language': 'Language',
      'nav.download': 'Download .exe',
      'nav.download_long': 'Download Echo Chat (.exe)',
      'hero.free': '100% Free',
      'hero.opensource': 'Open Source',
      'hero.title':
        'Talk, game, and share your screen <span class="text-gradient">with zero limits or lag.</span>',
      'hero.subtitle':
        '<strong>Echo Chat</strong> is a 100% native Rust, <strong>open-source</strong>, ultra-lightweight desktop app for Windows: <strong>encrypted</strong> messages and calls, <strong>3D spatial audio</strong>, GPU screen sharing up to <strong>120 FPS &amp; 100 Mbps</strong> with minimal PC impact, and a smart group calendar to plan hangouts in seconds.',
      'hero.download_win': 'Download for Windows',
      'hero.preview': 'Explore the interface',
      'hero.meta':
        'Direct download of <code>echo-chat.exe</code> <span class="meta-sep">·</span> <span class="js-size-badge">~25 MB</span> <span class="meta-sep">·</span> Auditable Open Source · No subscriptions · Auto-updating',
      'tabs.chat': 'Chat & Voice Notes',
      'tabs.call3d': 'Calls & 3D Audio',
      'tabs.stream': '120 FPS Streams',
      'tabs.calendar': 'Traffic-Light Calendar',
      'showcase.zoom': 'Click to enlarge',
      'hi.1.title': 'Ultra-lightweight footprint',
      'hi.1.desc': 'Native Rust + GPU Zero-Copy: no hidden web browsers and zero FPS drops in games.',
      'hi.2.title': 'Up to 120 FPS & 3D Audio',
      'hi.2.desc': 'Native video up to 100 Mbps and immersive 3D / multi-channel spatial audio for free.',
      'hi.3.title': 'Encrypted & Open Source',
      'hi.3.desc': 'E2EE P2P calls (X25519 + ChaCha20), encrypted messages, and 100% auditable source code.',
      'hi.4.title': 'Traffic-Light Calendar',
      'hi.4.desc': 'Green, yellow, and red days show at a glance when everyone in the group is free.',
      'feat.eyebrow': 'Everything in one place',
      'feat.title':
        'Built so everything feels <span class="text-gradient">smooth, crisp, and effortless.</span>',
      'feat.sub':
        'Whether you are gaming with friends, sharing high-definition work, hanging out all evening, or scheduling your next meetup, Echo Chat nails every detail with zero subscriptions or setup headaches.',
      'b1.chip': 'Screen Sharing',
      'b1.title': 'Share your screen like friends are right in front of your monitor',
      'b1.desc':
        'Pick native resolution (including ultrawide <strong>3440×1440</strong>), <strong>24 to 120 FPS</strong>, and up to <strong>100 Mbps</strong> in AV1, HEVC, or H.264. Everything runs directly inside your GPU (<strong>Zero-Copy</strong>), without copying frames through system RAM or slowing down your games.',
      'b1.li1':
        '<strong>Immersive multi-channel spatial audio:</strong> supports high-fidelity stereo and discrete <strong>5.1 / 7.1</strong> surround sound for games and media.',
      'b1.li2':
        '<strong>Crystal-clear echo-free audio:</strong> automatically isolates your voice call from desktop sound so friends hear only your shared content cleanly.',
      'b1.li3':
        '<strong>On-demand viewing:</strong> each friend clicks to open your stream fullscreen whenever they want, saving GPU, battery, and bandwidth when not watching.',
      'b1.badge': 'AV1 · 120 FPS · 0.00% loss',
      'b2.chip': 'Voice & 3D Spatial Audio',
      'b2.title': 'Hear every friend around you, without keyboard noise',
      'b2.desc':
        'Switch on <strong>3D mode</strong> and move around the room with one click to position friends to your left, right, or behind with realistic distance attenuation—or jump back to classic 2D mode anytime.',
      'b2.li1':
        '<strong>Intelligent noise suppression:</strong> filters mechanical keyboards and PC fans cleanly without clipping the start or end of your sentences.',
      'b2.li2':
        '<strong>Remembered volumes:</strong> dial every friend or stream up to 200% and Echo automatically persists your preferences.',
      'b2.li3':
        '<strong>One unified call per group:</strong> if someone drops out, they rejoin in one click via the green <em>"Join"</em> pill without ringing everyone again.',
      'b2.badge': 'Interactive 3D Room · Direct P2P',
      'b3.chip': 'Effortless scheduling',
      'b3.title': 'Traffic-Light Calendar to plan hangouts with friends',
      'b3.desc':
        'Save your weekly routines (work, classes, gym) or busy dates once. Whenever you open any group, Echo merges everyone’s schedules and color-codes the month instantly:',
      'b3.green': 'Green · Everyone free',
      'b3.amber': 'Yellow · Partial availability',
      'b3.red': 'Red · Full day busy',
      'b4.chip': 'Messaging & Customization',
      'b4.title': 'Snappy chat, studio voice notes, and your own sounds',
      'b4.desc':
        'Quote replies, paste images with <code>Ctrl + V</code>, send <strong>studio-quality voice notes (up to 48 kHz · 24-bit uncompressed PCM)</strong> with pitch-preserved playback speed, and customize language (EN/ES), UI accessibility scale, and alert sounds.',
      'b4.c1': 'Voice notes up to 48 kHz · 24-bit',
      'b4.c2': 'Zoomable photo lightbox',
      'b4.c3': 'Custom app sounds',
      'b4.c4': 'Accessibility scale & EN / ES',
      'perf.eyebrow': 'Native Rust Engineering',
      'perf.title':
        'Engineered to steal <span class="text-gradient">zero FPS from your PC.</span>',
      'perf.sub':
        'Unlike apps wrapped in hidden web browsers that devour gigabytes of RAM and hog your CPU, Echo Chat is a native <strong>Rust</strong> binary with on-demand GPU rendering and Zero-Copy capture.',
      'perf.1.title': 'Idle & background efficiency',
      'perf.1.desc': 'The UI only draws frames when you interact or animations are actively running.',
      'perf.2.title': '100% inside GPU memory',
      'perf.2.desc': 'DXGI capture, scaling, and AV1/HEVC/H.264 encoding stay on-GPU with zero RAM copies.',
      'perf.3.val': 'Auto-Pause',
      'perf.3.title': 'Smart fullscreen gaming savings',
      'perf.3.desc': 'When you switch to a game window, local preview pauses automatically while your stream keeps broadcasting at full speed.',
      'perf.4.val': '100% Native',
      'perf.4.title': 'No Electron or Chromium',
      'perf.4.desc': 'Near-instant startup, tiny memory footprint, and ultra-lightweight real-time noise suppression.',
      'sec.eyebrow': 'Privacy, Security & Transparency',
      'sec.title':
        'Your messages, voice, and screen, <span class="text-gradient">always encrypted and auditable.</span>',
      'sec.sub':
        'Every layer of Echo Chat is backed by modern verified cryptography and published as open-source software so you have complete peace of mind about what runs on your PC.',
      'sec.1.title': 'End-to-end encrypted calls and streams',
      'sec.1.desc':
        'Every call negotiates ephemeral <strong>X25519</strong> keys and encrypts all voice, camera, and screen packets with <strong>ChaCha20-Poly1305 AEAD</strong> directly peer-to-peer (P2P).',
      'sec.2.title': 'Messages and attachments encrypted in transit and at rest',
      'sec.2.desc':
        'All chat traffic travels over <strong>HTTPS / WSS (TLS)</strong> with ephemeral encrypted relay (<strong>ChaCha20-Poly1305</strong>): the server automatically purges messages once delivered to your PC, and your history stays protected with encrypted <code>.echobackup</code> backups and redundant E2EE group sync.',
      'sec.3.title': 'Argon2id passwords, 2FA, and hardened sessions',
      'sec.3.desc':
        'Passwords are never stored in plaintext: they use salted <strong>Argon2id</strong> hashes, email 2FA codes, <strong>SHA-256</strong> session tokens, and brute-force protection.',
      'sec.4.title': 'Zero open router ports and verified updates',
      'sec.4.desc':
        'Echo Chat never opens ports on your router or exposes your home network. Every automatic update verifies its <strong>SHA-256</strong> checksum before atomically swapping the executable.',
      'oss.tag': '100% OPEN SOURCE · COMPLETE TRANSPARENCY',
      'oss.title': 'Zero secrets, zero hidden telemetry—inspect every single line',
      'oss.desc':
        'Echo Chat is <strong>100% open source</strong>. Both the native Rust desktop client and server are publicly available on GitHub so any user or security researcher can audit how data is encrypted, how direct P2P audio works, and verify there is zero tracking or hidden behavior.',
      'oss.btn': 'Inspect source on GitHub',
      'p2p.title': 'Note on direct P2P connections and ISP network policies',
      'p2p.desc':
        'To deliver maximum-quality voice and 120 FPS screen shares without relay servers or opening router ports, Echo Chat uses <strong>direct P2P connections</strong> between participants. Some ISPs enforce restrictive network policies (such as <strong>CGNAT</strong> or <strong>Symmetric NAT</strong> routers that randomize UDP ports on every packet) which can block direct links with certain friends. If your network has this restriction, <strong>Echo Chat automatically detects it on startup</strong> and alerts you clearly—along with easy fixes like enabling IPv6 or requesting CGNAT opt-out from your ISP.',
      'steps.eyebrow': 'Easy from the first click',
      'steps.title': 'Start using Echo Chat in under 1 minute.',
      'steps.sub': 'No heavy installers, no router port forwarding, and no complicated configuration required.',
      'steps.1.title': 'Download and run <code>echo-chat.exe</code>',
      'steps.1.desc': 'Click the download button to grab the latest executable. It is a single self-contained file ready to launch immediately.',
      'steps.1.tip':
        '<strong>See the blue Windows prompt?</strong> Because Echo Chat is an independent open-source app, click <em>"More info" → "Run anyway"</em> on first launch.',
      'steps.2.title': 'Create your profile and add friends',
      'steps.2.desc':
        'Pick your language (English or Español), name, profile photo, and <code>@username</code>. Send friend requests or create a group in seconds.',
      'steps.2.tip':
        '<strong>Quick tip:</strong> Open the top <em>Settings (gear)</em> tab to test your mic live, customize interface zoom, and pick custom alert sounds.',
      'steps.3.title': 'Talk, stream, or plan hangouts',
      'steps.3.desc':
        'Start a call with one click, toggle 3D spatial audio, share your screen up to 120 FPS, or check the calendar to see when everyone is free.',
      'steps.3.tip':
        '<strong>Zero interruptions:</strong> Accidentally left a call? Jump right back in anytime using the green <em>"Join"</em> button.',
      'faq.eyebrow': 'Frequently asked questions',
      'faq.title': 'Quick answers to common questions.',
      'faq.1.q': 'Is Echo Chat really free and open source?',
      'faq.1.a':
        'Yes—it is <strong>100% free and open source</strong>. Every feature—native-resolution 120 FPS / 100 Mbps screen sharing, 3D spatial audio, immersive multi-channel audio, studio voice notes up to 48 kHz · 24-bit, and group calendars—is available with no subscriptions, and the full source code is publicly auditable on GitHub.',
      'faq.2.q': 'Why can a direct P2P call sometimes fail with certain ISPs?',
      'faq.2.a':
        'Echo Chat connects calls and screen shares <strong>100% directly peer-to-peer (P2P)</strong> with zero relay servers and zero opened router ports. Some ISPs apply <strong>CGNAT</strong> or <strong>Symmetric NAT</strong> (assigning a different random port to every outgoing connection), which can prevent two peers from reaching each other directly. If your network behaves this way, <strong>Echo Chat detects it automatically at startup</strong> and notifies you so you know it is caused by your ISP/router rather than an app bug (usually resolved by enabling IPv6 or opting out of CGNAT).',
      'faq.3.q': 'What privacy and encryption does Echo Chat provide?',
      'faq.3.a':
        'All voice calls, webcams, and P2P screen shares are end-to-end encrypted with <strong>X25519 + ChaCha20-Poly1305 AEAD</strong>. Messages and attachments travel over <strong>TLS</strong> and are only held encrypted on the server while a recipient is offline—automatically purged upon delivery to your local vault (with encrypted <code>.echobackup</code> backups)—while passwords use <strong>Argon2id</strong> plus email 2FA.',
      'faq.4.q': 'Does it use lots of RAM or drop game FPS?',
      'faq.4.a':
        'Quite the opposite: built natively in <strong>Rust</strong> (no bundled web browser), it uses minimal memory, stays near <strong>0% CPU when idle</strong>, and encodes via <strong>Zero-Copy</strong> directly on your GPU’s video engine. Plus, when you switch to a fullscreen game, local preview pauses automatically to maximize gaming performance.',
      'faq.5.q': 'Why might Windows show a SmartScreen prompt on first launch?',
      'faq.5.a':
        'Windows Defender SmartScreen shows a precautionary warning for any new independent executable without an expensive annual corporate signing certificate. Because Echo Chat is <strong>100% open source</strong>, you can inspect the complete source code on GitHub before running it. On first launch click <strong>"More info"</strong> → <strong>"Run anyway"</strong>; every future update automatically verifies its <strong>SHA-256</strong> hash.',
      'faq.6.q': 'How do I update Echo Chat when a new version comes out?',
      'faq.6.a':
        'No manual re-downloading needed. Echo Chat detects new releases automatically, shows a subtle update prompt, verifies the SHA-256 signature, and restarts updated in seconds while keeping your session and preferences.',
      'cta.title': 'Ready to talk and stream with friends like never before?',
      'cta.desc':
        'Download the latest Windows release of Echo Chat now and enjoy crystal-clear calls, 3D spatial audio, and 120 FPS screen sharing—free and transparently open source.',
      'cta.btn': 'Download echo-chat.exe',
      'cta.sha': 'Verify SHA-256',
      'cta.github': 'Source on GitHub',
      'footer.tag': 'Encrypted messaging, 3D spatial audio, and open-source screen sharing in Rust.',
      'footer.source': 'Open Source',
      'footer.download': 'Download latest version',
      'footer.version_prefix': 'Current version',
      'footer.love': 'Built in open-source Rust for your friend groups.',
      'lb.close': 'Close',
      'toast.downloading': 'Downloading Echo Chat',
      'toast.desc':
        'If Windows shows SmartScreen on first launch, click <em>"More info → Run anyway"</em>.',
    },
  };

  // Catálogo bilingüe de capturas fieles a la interfaz real de Echo Chat
  const SHOTS_BY_LANG = {
    es: {
      chat: {
        src: './assets/screenshots/screen-chat.png',
        title: 'Chat y Notas de Voz con calidad de estudio',
        badge: 'Chat y Notas de Voz',
        alt: 'Interfaz de chat en grupo de Echo Chat mostrando notas de voz hasta 48 kHz 24-bit, fotos compartidas y píldora de llamada activa',
        caption:
          'Islas flotantes limpias, fotos con visor a pantalla completa, notas de voz con calidad de estudio (hasta 48 kHz · 24 bits PCM sin compresión) y botón verde unificado para unirte a la llamada del grupo al instante.',
      },
      call3d: {
        src: './assets/screenshots/screen-call-3d.png',
        title: 'Llamadas P2P y Audio Espacial 3D',
        badge: 'Audio Espacial 3D',
        alt: 'Sala de llamada en Echo Chat con mosaico de participantes, radar de audio espacial 3D y controles agrupados',
        caption:
          'Coloca a cada amigo alrededor de ti en la sala 3D interactiva, elimina el ruido del teclado sin cortar tu voz y elige con un clic qué retransmisiones quieres ver en directo para no gastar recursos cuando no las miras.',
      },
      stream: {
        src: './assets/screenshots/screen-stream-hq.jpg',
        title: 'Retransmisiones GPU Zero-Copy a 120 FPS',
        badge: 'AV1 · 120 FPS · Audio 5.1 / 7.1',
        alt: 'Retransmisión a pantalla completa en Echo Chat a 120 FPS en AV1 con menú superior centrado y estadísticas técnicas opacas',
        caption:
          'Comparte pantalla en resolución nativa hasta 120 FPS y 100 Mbps sin afectar al rendimiento de tu PC, con aceleración GPU Zero-Copy y audio espacial inmersivo multicanal.',
      },
      calendar: {
        src: './assets/screenshots/screen-calendar.png',
        title: 'Calendario Social con Semáforo',
        badge: 'Disponibilidad grupal',
        alt: 'Calendario social de Echo Chat con días en verde, amarillo y rojo para coordinar quedadas en grupo',
        caption:
          'Configura tus horarios semanales una sola vez y descubre al instante qué días estáis todos libres (verde), con hueco parcial (amarillo) o completamente ocupados (rojo).',
      },
    },
    en: {
      chat: {
        src: './assets/screenshots/screen-chat.png',
        title: 'Chat & Studio-Quality Voice Notes',
        badge: 'Chat & Voice Notes',
        alt: 'Echo Chat group chat interface showing 48 kHz 24-bit voice notes, shared photos, and active call pill',
        caption:
          'Clean floating islands, full-window photo viewer, studio-quality voice notes (up to 48 kHz · 24-bit uncompressed PCM), and a unified green button to join the active group call instantly.',
      },
      call3d: {
        src: './assets/screenshots/screen-call-3d.png',
        title: 'P2P Calls & 3D Spatial Audio',
        badge: '3D Spatial Audio',
        alt: 'Echo Chat call room with participant mosaic, interactive 3D spatial audio radar, and grouped controls',
        caption:
          'Position every friend around you inside the interactive 3D room, strip away mechanical keyboard noise without clipping your voice, and choose with one click which live streams to open so you save GPU and bandwidth.',
      },
      stream: {
        src: './assets/screenshots/screen-stream-hq.jpg',
        title: 'Zero-Copy GPU 120 FPS Screen Sharing',
        badge: 'AV1 · 120 FPS · 5.1 / 7.1 Audio',
        alt: 'Fullscreen 120 FPS AV1 stream in Echo Chat with centered top HUD and opaque technical telemetry overlay',
        caption:
          'Share your native resolution up to 120 FPS and 100 Mbps without sacrificing PC performance, powered by Zero-Copy GPU acceleration and immersive multi-channel spatial audio.',
      },
      calendar: {
        src: './assets/screenshots/screen-calendar.png',
        title: 'Traffic-Light Social Calendar',
        badge: 'Group Availability',
        alt: 'Echo Chat social calendar with green, yellow, and red days to coordinate group hangouts',
        caption:
          'Set your weekly routines once and immediately see which days everyone is free (green), partially available (yellow), or completely booked (red).',
      },
    },
  };

  const SHOT_ORDER = ['chat', 'call3d', 'stream', 'calendar'];
  let activeShotKey = 'chat';
  let currentReleaseVersion = FALLBACK_VERSION;
  let currentLang = 'es';

  function detectInitialLanguage() {
    try {
      const params = new URLSearchParams(window.location.search);
      const qLang = (params.get('lang') || '').toLowerCase();
      if (qLang === 'es' || qLang === 'en') return qLang;
    } catch {
      // Ignore query parse issues
    }
    try {
      const saved = (localStorage.getItem(LANG_STORAGE_KEY) || '').toLowerCase();
      if (saved === 'es' || saved === 'en') return saved;
    } catch {
      // Ignore localStorage restrictions
    }
    const navLangs = Array.isArray(navigator.languages) && navigator.languages.length
      ? navigator.languages
      : [navigator.language || 'es'];
    for (const raw of navLangs) {
      const lower = String(raw || '').toLowerCase();
      if (lower.startsWith('es')) return 'es';
      if (lower.startsWith('en')) return 'en';
    }
    return 'en';
  }

  function currentShots() {
    return SHOTS_BY_LANG[currentLang] || SHOTS_BY_LANG.es;
  }

  function applyLanguage(lang, persist) {
    currentLang = lang === 'en' ? 'en' : 'es';
    const dict = I18N[currentLang];
    document.documentElement.lang = currentLang;
    document.title = dict.page_title;
    const descMeta = document.querySelector('meta[name="description"]');
    if (descMeta) descMeta.setAttribute('content', dict.page_desc);

    document.querySelectorAll('[data-i18n]').forEach((el) => {
      const key = el.getAttribute('data-i18n');
      if (key && key in dict) {
        el.textContent = dict[key];
      }
    });
    document.querySelectorAll('[data-i18n-html]').forEach((el) => {
      const key = el.getAttribute('data-i18n-html');
      if (key && key in dict) {
        el.innerHTML = dict[key];
      }
    });

    document.querySelectorAll('.js-lang-btn').forEach((btn) => {
      const active = btn.getAttribute('data-lang') === currentLang;
      btn.classList.toggle('is-active', active);
      btn.setAttribute('aria-pressed', active ? 'true' : 'false');
    });

    // Sync active hero showcase text and lightbox title
    const shot = currentShots()[activeShotKey];
    if (shot) {
      if (heroShotImg) heroShotImg.alt = shot.alt;
      if (heroShotBadge) heroShotBadge.textContent = shot.badge;
      if (heroShotCaption) heroShotCaption.textContent = shot.caption;
    }
    if (lightbox && !lightbox.hidden && lbTitle) {
      const lbShot = currentShots()[lbShotKey];
      if (lbShot) lbTitle.textContent = lbShot.title;
    }

    if (persist) {
      try {
        localStorage.setItem(LANG_STORAGE_KEY, currentLang);
      } catch {
        // Ignore storage errors
      }
    }
  }

  // =========================================================================
  // 1. Descarga directa del .exe más reciente + actualización de badge en vivo
  // =========================================================================
  function formatMegabytes(bytes) {
    if (!bytes || Number.isNaN(bytes) || bytes <= 0) return '~25 MB';
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }

  function applyReleaseMetadata(meta) {
    if (!meta) return;
    const version = meta.tag || FALLBACK_VERSION;
    const downloadUrl = meta.downloadUrl || FALLBACK_DOWNLOAD_URL;
    const sizeText = meta.sizeBytes ? formatMegabytes(meta.sizeBytes) : '~25 MB';
    const fileName = meta.assetName || 'echo-chat.exe';

    currentReleaseVersion = version;

    document.querySelectorAll('.js-download-exe').forEach((link) => {
      link.setAttribute('href', downloadUrl);
      link.setAttribute('download', fileName);
    });
    document.querySelectorAll('.js-version-badge, .js-version-tag').forEach((el) => {
      el.textContent = version;
    });
    document.querySelectorAll('.js-size-badge').forEach((el) => {
      el.textContent = sizeText;
    });
  }

  async function resolveLatestRelease() {
    try {
      const cachedRaw = sessionStorage.getItem(RELEASE_CACHE_KEY);
      if (cachedRaw) {
        const cached = JSON.parse(cachedRaw);
        if (cached && Date.now() - cached.ts < RELEASE_CACHE_TTL_MS) {
          applyReleaseMetadata(cached.data);
          return;
        }
      }
    } catch {
      // Ignore restricted sessionStorage
    }

    try {
      const res = await fetch(`https://api.github.com/repos/${GITHUB_REPO}/releases/latest`, {
        headers: { Accept: 'application/vnd.github+json' },
      });
      if (!res.ok) return;
      const json = await res.json();
      const assets = Array.isArray(json.assets) ? json.assets : [];
      const exeAsset =
        assets.find((a) => typeof a.name === 'string' && a.name.toLowerCase() === 'echo-chat.exe') ||
        assets.find((a) => typeof a.name === 'string' && a.name.toLowerCase().endsWith('.exe'));

      const data = {
        tag: typeof json.tag_name === 'string' && json.tag_name.trim() ? json.tag_name.trim() : FALLBACK_VERSION,
        downloadUrl: exeAsset && exeAsset.browser_download_url ? exeAsset.browser_download_url : FALLBACK_DOWNLOAD_URL,
        assetName: exeAsset && exeAsset.name ? exeAsset.name : 'echo-chat.exe',
        sizeBytes: exeAsset && typeof exeAsset.size === 'number' ? exeAsset.size : 0,
      };

      applyReleaseMetadata(data);
      try {
        sessionStorage.setItem(RELEASE_CACHE_KEY, JSON.stringify({ ts: Date.now(), data }));
      } catch {
        // Ignore storage issues
      }
    } catch {
      // Static href already points to /releases/latest/download/echo-chat.exe
    }
  }

  const toastEl = document.getElementById('downloadToast');
  const toastTitleEl = document.getElementById('toastTitle');
  const toastCloseBtn = document.getElementById('toastClose');
  let toastTimer = null;

  function showDownloadToast() {
    if (!toastEl) return;
    if (toastTitleEl) {
      const prefix = I18N[currentLang]['toast.downloading'] || 'Downloading Echo Chat';
      toastTitleEl.textContent = `${prefix} ${currentReleaseVersion}…`;
    }
    toastEl.hidden = false;
    window.clearTimeout(toastTimer);
    toastTimer = window.setTimeout(() => {
      toastEl.hidden = true;
    }, 9500);
  }

  if (toastCloseBtn && toastEl) {
    toastCloseBtn.addEventListener('click', () => {
      toastEl.hidden = true;
      window.clearTimeout(toastTimer);
    });
  }

  document.querySelectorAll('.js-download-exe').forEach((link) => {
    link.addEventListener('click', () => {
      showDownloadToast();
    });
  });

  // =========================================================================
  // 2. Selector interactivo de capturas en el Hero
  // =========================================================================
  const heroShotImg = document.getElementById('heroShotImg');
  const heroShotBadge = document.getElementById('heroShotBadge');
  const heroShotCaption = document.getElementById('heroShotCaption');
  const tabButtons = Array.from(document.querySelectorAll('.showcase-tabs .tab-btn'));

  function selectHeroShot(key) {
    const shot = currentShots()[key];
    if (!shot || !heroShotImg) return;
    activeShotKey = key;

    tabButtons.forEach((btn) => {
      const selected = btn.dataset.shot === key;
      btn.classList.toggle('is-active', selected);
      btn.setAttribute('aria-selected', selected ? 'true' : 'false');
    });

    heroShotImg.classList.add('is-switching');
    window.setTimeout(() => {
      const freshShot = currentShots()[key] || shot;
      heroShotImg.src = freshShot.src;
      heroShotImg.alt = freshShot.alt;
      if (heroShotBadge) heroShotBadge.textContent = freshShot.badge;
      if (heroShotCaption) heroShotCaption.textContent = freshShot.caption;
      heroShotImg.classList.remove('is-switching');
    }, 110);
  }

  tabButtons.forEach((btn) => {
    btn.addEventListener('click', () => {
      if (btn.dataset.shot) {
        selectHeroShot(btn.dataset.shot);
      }
    });
  });

  // =========================================================================
  // 3. Lightbox a pantalla completa estilo Echo Chat (Zoom >= 100%, teclado)
  // =========================================================================
  const lightbox = document.getElementById('lightbox');
  const lbImg = document.getElementById('lbImg');
  const lbTitle = document.getElementById('lbTitle');
  const lbZoomVal = document.getElementById('lbZoomVal');
  const lbZoomIn = document.getElementById('lbZoomIn');
  const lbZoomOut = document.getElementById('lbZoomOut');
  const lbPrev = document.getElementById('lbPrev');
  const lbNext = document.getElementById('lbNext');
  const lbClose = document.getElementById('lbClose');
  const lbStage = document.getElementById('lbStage');

  let lbShotKey = 'chat';
  let lbZoom = 1.0;

  function applyLightboxZoom() {
    lbZoom = Math.min(2.5, Math.max(1.0, Math.round(lbZoom * 100) / 100));
    if (lbImg) {
      lbImg.style.transform = `scale(${lbZoom})`;
    }
    if (lbZoomVal) {
      lbZoomVal.textContent = `${Math.round(lbZoom * 100)}%`;
    }
  }

  function renderLightboxShot(key) {
    const shots = currentShots();
    const shot = shots[key] || shots.chat;
    lbShotKey = key in shots ? key : 'chat';
    lbZoom = 1.0;
    if (lbImg) {
      lbImg.src = shot.src;
      lbImg.alt = shot.alt;
    }
    if (lbTitle) {
      lbTitle.textContent = shot.title;
    }
    applyLightboxZoom();
  }

  function openLightbox(key) {
    if (!lightbox) return;
    renderLightboxShot(key || activeShotKey);
    lightbox.hidden = false;
    document.body.style.overflow = 'hidden';
  }

  function closeLightbox() {
    if (!lightbox) return;
    lightbox.hidden = true;
    document.body.style.overflow = '';
  }

  function stepLightbox(delta) {
    const idx = SHOT_ORDER.indexOf(lbShotKey);
    const nextIdx = (idx + delta + SHOT_ORDER.length) % SHOT_ORDER.length;
    renderLightboxShot(SHOT_ORDER[nextIdx]);
  }

  const heroZoomBtn = document.getElementById('heroZoomBtn');
  if (heroZoomBtn) {
    heroZoomBtn.addEventListener('click', () => openLightbox(activeShotKey));
  }

  document.querySelectorAll('.js-open-lightbox').forEach((trigger) => {
    trigger.addEventListener('click', () => {
      openLightbox(trigger.dataset.shot || 'chat');
    });
  });

  if (lbClose) lbClose.addEventListener('click', closeLightbox);
  if (lbPrev) lbPrev.addEventListener('click', () => stepLightbox(-1));
  if (lbNext) lbNext.addEventListener('click', () => stepLightbox(1));
  if (lbZoomIn) lbZoomIn.addEventListener('click', () => { lbZoom += 0.25; applyLightboxZoom(); });
  if (lbZoomOut) lbZoomOut.addEventListener('click', () => { lbZoom -= 0.25; applyLightboxZoom(); });

  if (lbStage) {
    lbStage.addEventListener('click', (ev) => {
      if (ev.target === lbStage) {
        closeLightbox();
      }
    });
    lbStage.addEventListener(
      'wheel',
      (ev) => {
        if (!lightbox || lightbox.hidden) return;
        ev.preventDefault();
        lbZoom += ev.deltaY < 0 ? 0.15 : -0.15;
        applyLightboxZoom();
      },
      { passive: false }
    );
  }

  document.addEventListener('keydown', (ev) => {
    if (!lightbox || lightbox.hidden) return;
    if (ev.key === 'Escape') closeLightbox();
    if (ev.key === 'ArrowRight') stepLightbox(1);
    if (ev.key === 'ArrowLeft') stepLightbox(-1);
    if (ev.key === '+' || ev.key === '=') { lbZoom += 0.25; applyLightboxZoom(); }
    if (ev.key === '-') { lbZoom -= 0.25; applyLightboxZoom(); }
  });

  // =========================================================================
  // 4. Navbar móvil, idioma, scroll y revelación progresiva
  // =========================================================================
  document.querySelectorAll('.js-lang-btn').forEach((btn) => {
    btn.addEventListener('click', () => {
      const target = btn.getAttribute('data-lang');
      if (target === 'es' || target === 'en') {
        applyLanguage(target, true);
      }
    });
  });

  const siteHeader = document.getElementById('siteHeader');
  const mobileMenuBtn = document.getElementById('mobileMenuBtn');
  const mobileDrawer = document.getElementById('mobileDrawer');

  function updateHeaderScroll() {
    if (!siteHeader) return;
    siteHeader.classList.toggle('is-scrolled', window.scrollY > 24);
  }
  window.addEventListener('scroll', updateHeaderScroll, { passive: true });
  updateHeaderScroll();

  if (mobileMenuBtn && mobileDrawer) {
    mobileMenuBtn.addEventListener('click', () => {
      const willOpen = mobileDrawer.hidden;
      mobileDrawer.hidden = !willOpen;
      mobileMenuBtn.setAttribute('aria-expanded', willOpen ? 'true' : 'false');
    });
    mobileDrawer.querySelectorAll('a').forEach((a) => {
      a.addEventListener('click', () => {
        mobileDrawer.hidden = true;
        mobileMenuBtn.setAttribute('aria-expanded', 'false');
      });
    });
  }

  const revealEls = document.querySelectorAll('.reveal');
  if ('IntersectionObserver' in window && !window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
    document.documentElement.classList.add('js-reveal');
    const observer = new IntersectionObserver(
      (entries) => {
        entries.forEach((entry) => {
          if (entry.isIntersecting) {
            entry.target.classList.add('is-visible');
            observer.unobserve(entry.target);
          }
        });
      },
      { threshold: 0.05, rootMargin: '0px 0px -20px 0px' }
    );
    revealEls.forEach((el) => observer.observe(el));
  } else {
    revealEls.forEach((el) => el.classList.add('is-visible'));
  }

  const yearEl = document.getElementById('currentYear');
  if (yearEl) {
    yearEl.textContent = String(new Date().getFullYear());
  }

  // Apply detected visitor language (ES for Spanish speakers, EN for English speakers)
  applyLanguage(detectInitialLanguage(), false);
  resolveLatestRelease();
})();
