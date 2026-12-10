# ac — mirror Android desde el PC

Ver y controlar un dispositivo Android desde el PC, estilo scrcpy, con cliente
Rust y servidor Java efímero (sin instalar APK, sin root).

## Requisitos
- Rust (edition 2021), JDK, Android SDK (`adb` en PATH o `ANDROID_SDK_ROOT`).
- `ffmpeg` en PATH para decodificar (hardware si está disponible: d3d11va en
  Windows, vaapi en Linux, videotoolbox en macOS; si no, software).
- Dispositivo/emulador con depuración USB autorizada (`adb devices` = `device`).

## Build
```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-server.ps1
cargo build --release -p ac-app
```

## Panel gráfico (GUI) — ejecutable separado
```powershell
cargo build --release   # genera ac.exe (espejo) y ac-gui.exe (panel)
.\target\release\ac-gui.exe
```
`ac-gui.exe` es un programa independiente: al pulsar «Conectar» lanza
`ac.exe` como proceso hijo (lo busca junto a sí mismo, en `target/release`
o `target/debug`, o en la variable `AC_EXE`). El panel incluye: listado de
dispositivos (`adb devices`, botón Actualizar), presets de calidad/latencia
(«Latencia mínima», «Equilibrado», «Calidad máxima», «Fluido 120 fps»),
controles de códec/fps/bitrate/tamaño/puerto, decodificación HW, reconexión,
Wi-Fi, grabación, **editor de hotkeys** (texto o botón «Capturar» y pulsas la
tecla), conectar/desconectar, bench de 10 s y registro en vivo.
Los hotkeys se guardan en `ac-hotkeys.conf` (junto a los ejecutables) y la
ventana de espejo los lee al arrancar.

## Uso (línea de comandos)
```powershell
.\target\release\ac.exe                                   # espejo + control
.\target\release\ac.exe --max-size=1280 --fps=60 --bitrate=8M
.\target\release\ac.exe --video-codec=h265 --record=out.h265
.\target\release\ac.exe --wifi                            # por Wi-Fi (USB solo para el alta)
.\target\release\ac.exe --host 192.168.1.42               # dispositivo ya en tcpip
.\target\release\ac.exe --demo                            # sin dispositivo (patrón de prueba)
.\target\release\ac.exe --bench 15                        # benchmark sin ventana
.\target\release\ac.exe --help
```

### Controles
- Ratón izquierdo: toque/arrastre · rueda: scroll · clic derecho: Atrás ·
  clic medio: Inicio · arrastrar ficheros: se copian a `/sdcard/Download`
  (los APK se instalan).
- Teclado: texto Unicode directo; `Ctrl+V` pega el portapapeles del PC en el
  dispositivo (y el del dispositivo se copia al PC automáticamente).
- Atajos (configurables desde `ac-gui`, guardados en `ac-hotkeys.conf`):
  `Alt+H` Inicio, `Alt+B` Atrás, `Alt+S` Recientes, `Alt+N` Notificaciones,
  `Alt+P` Encendido, `Alt+↑/↓` volumen, `Ctrl+V` pegar, `F11` pantalla
  completa, `Ctrl+Q` salir.

### Grabación
`--record=out.h264` guarda el flujo Annex-B tal cual llega del dispositivo.
Para MP4: `ffmpeg -i out.h264 -c copy out.mp4`.

## Estado
Ver `docs/PROGRESS.md` (hitos), `docs/BENCHMARKS.md` (números medidos y método)
y `docs/BLOCKED.md` (lo no verificado: hardware real, audio, comparativa scrcpy).
