# Arquitectura

## Vista general

```
Dispositivo Android                       PC (Windows/Linux/macOS)
┌──────────────────────────────┐          ┌────────────────────────────────────┐
│ ac-server (dex, app_process) │          │ ac (Rust)                          │
│  VirtualDisplay ──► Surface  │  video   │  TcpStream ─► Decoder (ffmpeg,     │
│  MediaCodec encoder (low-    │ ───────► │    d3d11va/vaapi/videotoolbox o    │
│    latency, sin B-frames)    │  socket  │    software) ─► LatestFrame slot   │
│  InputManager.inject*        │  control │  wgpu render (present latency=1)   │
│  ClipboardManager (poll)     │ ◄──────► │  winit input ─► ControlMsg         │
└──────────────┬───────────────┘          └────────────────────────────────────┘
        adb forward tcp:PUERTO → localabstract:acvideo / accontrol
```

## Workspace Rust
- `ac-protocol`: framing binario versionado (v1), Config/VideoFrame, mensajes
  de control (toque, tecla, scroll, texto Unicode, tecla Android, portapapeles,
  ping/pong, keyframe, resize de captura). Errores tipados; tests de truncado.
- `ac-adb`: búsqueda de `adb`, dispositivos, forward, push/install, tcpip/Wi-Fi.
- `ac-video`: `Decoder` (ffmpeg, sonda HW real + fallback software, pipe
  rawvideo RGBA), `LatestFrame` (capacidad 1), `Recorder` (Annex-B a fichero),
  `LatencyStats`/`StageStats` (percentiles), `SyntheticSource` (--demo/--bench).
- `ac-input`: mapeo puro ventana→dispositivo (letterbox), keycodes Android.
- `ac-app` (binario `ac`): CLI, pipeline de red (hilos), wgpu/winit, bench.

## Servidor Android (`server/src/com/acserver/Main.java`)
- `app_process` con classpath dex; sin instalar APK ni root.
- Captura: `DisplayManager.createVirtualDisplay` sobre el `Surface` de entrada
  de un `MediaCodec` encoder. Low-latency (`low-latency=1`), perfil High,
  CBR cuando el encoder lo acepta, I-frame cada 1 s, `requestSyncFrame()` bajo
  demanda (reflexión: no está en stubs de todos los niveles API).
- Rotación: se vigila el tamaño real del display; al cambiar se recrea
  encoder+virtual display y se envía un nuevo paquete `Config`.
- Entrada: `InputManager.injectInputEvent` (ASYNC) por reflexión (@SystemApi).
  Toque (MotionEvent con coordenadas re-escaladas al tamaño del display
  virtual), teclas, scroll (AXIS_V/HSCROLL), texto vía `KeyCharacterMap`.
- Portapapeles: set directo + poll de 700 ms hacia el PC (best-effort; puede
  estar restringido por permisos de la build del fabricante).

## Alternativas descartadas
- Servidor Rust+NDK: JNI para MediaCodec/InputManager sin ganancia en hot path.
- Enlazar libavcodec directamente: no hay libs de desarrollo en este entorno;
  ffmpeg como proceso da HW decode real con fallback.
- Un solo socket multiplexado: el vídeo retrasaría la entrada. Dos sockets.
- tokio: hilos dedicados dan latencias más predecibles aquí (ver DECISIONS.md).

## Limitaciones conocidas
- La entrega de frames decodificados pasa por pipe a ffmpeg (copia CPU tras el
  HW decode). Interop GPU directa (D3D11VA→wgpu) = trabajo futuro.
- Sin audio (requiere MediaProjection; ver BLOCKED.md).
- `INJECT_EVENTS` puede faltar en algunos OEM (p. ej. ciertos Xiaomi):
  la inyección falla con log único; se requiere ajuste del fabricante.
