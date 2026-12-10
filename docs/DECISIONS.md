# Decisiones

- **Cliente Rust + servidor Java mínimo vía `app_process`** (sin APK, sin root).
  Alternativa Rust+NDK descartada: MediaCodec/VirtualDisplay/InputManager son
  APIs Java; JNI añadiría complejidad sin beneficio medible en el path crítico.
- **Dos sockets TCP separados** (video / control) vía `adb forward` a sockets
  abstractos del dispositivo, para que el vídeo nunca retrase la entrada.
  Protocolo binario propio versionado (`crates/protocol`), framing
  `[kind u8][len u32 BE][payload]`, tope 16 MiB.
- **Hilos del SO + canales acotados** en vez de tokio: rutas predecibles de
  latencia, sin overhead de runtime en el path de frames. (El SPEC pedía
  "Rust async y de bajo nivel" como tema de skills; se eligieron hilos por
  simplicidad verificable y coste cero en el hot path.)
- **Decodificación con ffmpeg como subproceso**: el SO no instala librerías de
  desarrollo de ffmpeg; usar el binario aporta d3d11va/vaapi/videotoolbox reales
  y fallback por software, a cambio de una copia CPU en la entrega de frames
  (`-f rawvideo rgba` por pipe). Interop D3D11VA→wgpu sin copia queda como
  trabajo futuro documentado (requiere enlazar libav* o DXVA2 directo).
  La sonda HW es real: genera un clip y lo *decodifica* con el backend.
- **Render wgpu 24 + winit 0.30** (versiones fijadas: API conocida y estable
  frente a wgpu 31, cuya API actual no se fijó por riesgo de ruptura).
  `desired_maximum_frame_latency = 1`.
- **Nunca se descartan paquetes comprimidos**; solo se sobrescriben frames ya
  decodificados en un slot de capacidad 1.
- **El servidor se mantiene como hijo `adb shell app_process` adjunto**
  (no `nohup &`: la sesión adb mata al proceso al cerrarse; verificado en
  emulador). Mismo modelo que scrcpy.
- **Audio: no implementado** — `AudioPlaybackCapture` (Android 10+) exige token
  de MediaProjection con consentimiento del usuario; sin él no hay captura de
  audio del sistema sin root. Ver BLOCKED.md.
- Relojes PC/móvil: ping/pong cada 2 s sobre el canal de control; offset por
  mediana de muestras; latencia captura→presentación estimada con ese offset.
- Hallazgos API 35 (emulador, verificados experimentalmente):
  - `createVirtualDisplay` exige que el paquete coincida con el uid shell
    (2000 → `com.android.shell`); se logra construyendo `DisplayManager` con
    su ctor hidden `(Context)` y un wrapper con ese paquete *antes* de que
    se inicialice `DisplayManagerGlobal`.
  - Sin flag `VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR` (16) el display virtual
    nace en blanco y el encoder no recibe frames.
  - `SurfaceControl.createDisplay` ya no existe en API 35.
- Hallazgos ffmpeg (este build, verificados):  - `d3d11va` + filtros de descarga no convierten; `dxva2` + `format=rgba`
    sí (por eso es el primer candidato en Windows, con sonda de frames reales).
  - `-fflags nobuffer` y `-aviobuffersize` en la entrada hacen que dxva2
    emita cero frames; no se usan. El retardo restante recv→decodificado
    (~100–150 ms a ~25 fps de emulador) es del parser por pipe: la mejora
    estructural es libavcodec por paquetes (como scrcpy), trabajo futuro.
- **Decodificador en proceso (Media Foundation)** en Windows, paquete a
  paquete y frames NV12: recv→decodificado pasa de ~62 ms (ffmpeg pipe)
  a ~1,5–6 ms medidos en hardware real. El decoder HW de MF es asíncrono
  (bucle de eventos IMFAsyncCallback) y no está implementado: se usa el
  de software de Microsoft; H.265 cae a ffmpeg. `--ffmpeg-decoder` fuerza
  la ruta subprocess.
- **Encoder en modo CQ** (`--enc-variant=2`, predeterminado): en el
  Qualcomm probado el modo por defecto/CBR retenía ~70 ms p50 de
  codificación y CQ ~10–20 ms, con bitrate real similar (~3 Mbps a
  calidad 85 y 1080p). El encoder declara `lowLatencyFeature=false`;
  baseline+VBR fue peor (~100 ms).
