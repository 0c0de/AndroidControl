# Bloqueado / no verificado

## Requiere al usuario
- **Dispositivo físico real**: en esta sesión solo había un emulador
  (`Medium_Phone_API_35`). Todo lo marcado abajo como verificado lo está sobre
  emulador; el comportamiento en hardware real (encoders concretos, permisos
  OEM tipo `INJECT_EVENTS`, Wi-Fi) es **NO VERIFICADO**.
- **Audio**: `AudioPlaybackCapture` exige un token de `MediaProjection`
  obtenido con consentimiento interactivo del usuario en el dispositivo.
  Sin ese token no hay captura de audio del sistema sin root. Queda fuera;
  el canal de vídeo/control no se ve afectado.
- **Comparativa contra scrcpy en este PC**: scrcpy no está instalado. Se puede
  descargar la release oficial de Windows desde GitHub; no se hizo en esta
  sesión por tiempo (la build y verificación propia ocuparon la sesión).
  Método listo en BENCHMARKS.md; la comparativa queda **NO VERIFICADA** hasta
  ejecutarla en un dispositivo real con ambos.

- **Portapapeles dispositivo→PC en API 35**: `ClipboardManager` rechaza al
  uid shell (`Package android does not belong to 2000`) pese al wrapper de
  paquete (su ctor hidden `(Context)` no existe en API 35). El poll se
  autodesactiva con log. PC→dispositivo sí funciona (fallback: tecleo del
  texto vía KeyCharacterMap). En hardware de otros fabricantes puede variar.
- **Rotación, Wi-Fi, arrastrar ficheros y teclado**: implementados y con
  tests de protocolo/mapeo, pero no ejercitados contra dispositivo real
  en esta sesión (solo emulador, y ahí solo se ejercitó el toque).

## Limitaciones técnicas (no bloqueos de usuario)
- Cero-copia GPU extremo a extremo: la decodificación HW (d3d11va) entrega
  frames por pipe a CPU (copia en ffmpeg). Ruta futura: libavcodec enlazado o
  interop DXGI↔wgpu.
- Texto Unicode de entrada: vía `KeyCharacterMap.getEvents` por carácter; IME
  complejos (composición en el propio dispositivo) no se emulan carácter a
  carácter igual que un teclado físico UHID.
