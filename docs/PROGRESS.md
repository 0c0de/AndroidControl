# Progreso

Sesión única (autónoma). Entorno: Windows 11, Ryzen 5 3600X, RTX 5060 Ti,
Rust 1.100, JDK 23, SDK Android 35, ffmpeg con dxva2/d3d11va, emulador
`Medium_Phone_API_35` (sin dispositivo físico).

## Hecho y verificado
- [x] Fase skills (§2): revisión local + `npx skills find` (sin instalaciones
      opacas); skill propia `perf-latencia`. Ver `docs/SKILLS.md`.
- [x] Workspace Rust completo: `ac-protocol` (v1, tests de truncado),
      `ac-adb`, `ac-video` (decoder ffmpeg con sonda HW real, slot capacidad 1,
      recorder, stats), `ac-input` (mapeos puros), `ac-app` (winit+wgpu, CLI).
- [x] Servidor Android Java (`app_process`, dex efímero): VirtualDisplay
      AUTO_MIRROR + MediaCodec low-latency, inyección de entrada, ping/pong.
      Hallazgos API 35 resueltos: paquete del shell para DisplayManager
      (ctor hidden `(Context)` con wrapper antes de inicializar el global).
- [x] Hito 1: conexión adb + despliegue + handshake (DeviceInfo/Config v1)
      — verificado en emulador.
- [x] Hito 2: vídeo en ventana — bench presenta frames (289 recibidos /
      284 presentados); ventana smoke-test 9 s sin fallos.
- [x] Hito 3: toque verificado en emulador (swipes del bench generan frames);
      teclado/texto Unicode/scroll/botones Android implementados y con tests
      de protocolo/mapeo (verificación individual en dispositivo: pendiente).
- [x] Hito 4: decode HW real (dxva2; d3d11va no descarga en este ffmpeg —
      verificado) + fallback software, ambos medidos. Render wgpu.
- [x] Hito 5 (parcial): resize de ventana, reconexión implementada,
      Wi-Fi (`--wifi`/`--host`) implementado. Rotación/reconexión/Wi-Fi en
      hardware real: NO VERIFICADO (sin dispositivo físico).
- [x] Hito 6 (parcial): grabación verificada (ffprobe lee el .h264 grabado);
      portapapeles PC→dispositivo con fallback a tecleo; dispositivo→PC
      bloqueado por permisos en API 35 (ver BLOCKED.md); arrastrar
      ficheros/APK implementado (push+install), no probado en dispositivo.
- [x] Hito 7: CLI completa, README, build release (4,4 MB).
- [x] Calidad: `cargo fmt`, `cargo clippy -- -D warnings`, `cargo test`
      (13 tests) en verde.

## Después — GUI (segunda sesión)
- [x] Panel gráfico como **ejecutable separado** `ac-gui.exe` (crate
      `crates/gui`; hotkeys extraídos al crate compartido `ac-config`):
      listado de dispositivos con
      actualización, presets de calidad/latencia, opciones de vídeo
      (códec, fps, bitrate, tamaño, puerto, HW, reconexión, Wi-Fi, grabación),
      conectar/desconectar, bench 10 s y log en vivo (lanza el espejo como hijo).
- [x] Hotkeys configurables: nuevo `config.rs` + `ac-hotkeys.conf`; la GUI
      captura teclas o edita el binding (`Mod+Tecla`) y el espejo los lee al
      arrancar (antes estaban fijos en el código). 16 tests en verde.
- [x] Verificado: GUI renderiza (captura de pantalla), espejo demo sigue a
      59 fps tras el refactor, release 7,8 MB.

## Tercera sesión — dispositivo real del usuario (CPH2609, Android 16/API 36, Wi-Fi)
- [x] Bug de rutas: `ac-server.dex` no se encontraba al lanzar desde la GUI
      (cwd y carpeta del exe distintos). Fix: búsqueda por ancestros en el
      cliente + la GUI pasa `--server-dex` explícito y avisa si falta.
- [x] Bug stdin: el servidor moría al instante en ColorOS si el `adb shell`
      hijo tenía stdin cerrado (EOF). Fix: stdin pipe retenido por el Child.
- [x] Deadlock AB-BA entre `recv_times` y `stats` a 60 fps reales: el bench
      se quedaba colgado. Fix: orden de locks único + shutdown sin wait.
- [x] Verificado en el móvil: bench 10 s → 347 recibidos / 340 presentados,
      HW decode, captura→recepción p50 10 ms, extremo a extremo p50 74 ms.
      (Con la pantalla apagada la conexión puede fallar al instante: despertar
      el móvil antes de conectar.)

## Cuarta sesión — rendimiento (input lag)
- [x] Protocolo v2: timestamps reales de captura y fin de codificación;
      flag de paquete de configuración (no descuadra las marcas).
- [x] Decodificador en proceso (Media Foundation) con entrega directa
      paquete a paquete, frames NV12, conversión de color y nitidez en
      GPU. ffmpeg queda como respaldo (`--ffmpeg-decoder`). El HW de MF
      es asíncrono: no implementado (cae a software de Microsoft, que ya
      decodifica en ~1,5–6 ms). H.265 sin decoder MF: cae a ffmpeg.
- [x] Encoder: keyframes cada 10 s (ya no en cada clic), modo CQ
      (`--enc-variant`, 2 por defecto) tras medir: encode p50 70→10–20 ms
      en el Qualcomm del CPH2609.
- [x] Bench pasivo por defecto (`--inject-swipes` opcional), medida de
      toque→imagen por cambio de firma de luma, latencia en el título
      (`--stats`), nitidez GPU (`--sharpen`).
- [x] Verificado en dispositivo real por Wi-Fi: captura→pantalla p50
      19 ms (1080p) / 31 ms (1920p); recepción→decodificado 1,4–6,5 ms.
      Detalle y método en BENCHMARKS.md.

## Quinta sesión — GUI simple para usuario inexperto
- [x] Rediseño de `ac-gui`: vista simple en 3 pasos (dispositivo → tipo de
      equipo móvil/TV → calidad), botón grande de conectar, conexión por IP
      para Wi-Fi/TV/Firestick y ayuda paso a paso colapsable.
- [x] Todas las opciones avanzadas (códec, fps, puerto, decodificador,
      hotkeys, color, bench) tras el check «Mostrar opciones avanzadas»
      (desmarcado por defecto).

## En curso / siguiente
- Comparativa contra scrcpy en dispositivo físico (mismo bench).
- Reducir recv→decodificado alimentando libavcodec por paquetes (sin parser
  por pipe): principal deuda de latencia (~100–150 ms en emulador).
- Audio (requiere token MediaProjection del usuario): BLOCKED.
- Verificar en hardware real: rotación, Wi-Fi, teclado, portapapeles D→PC.

## Pendiente que requiere al usuario
Ver `docs/BLOCKED.md`.
