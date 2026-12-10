# Benchmarks

## Método
- Banco propio headless: `ac.exe --bench 12` (12 s) contra el emulador AVD
  `Medium_Phone_API_35` (Android 15, encoder software, GPU swiftshader),
  1280×800, H.264, 8 Mbps, 60 fps configurados. Durante el bench el cliente
  inyecta un swipe cada 800 ms por su propio canal de control para mantener
  la pantalla cambiando (el encoder software del emulador ignora
  `repeat-previous-frame-after` en pantallas estáticas).
- Relojes PC↔dispositivo sincronizados por ping/pong cada 2 s (offset =
  mediana). Etapas: captura→recepción, recepción→decodificado,
  decodificado→presentación, extremo a extremo. Percentiles p50/p95/p99.
- Variantes: decode HW (dxva2 vía ffmpeg, probado con frames reales) y
  `--no-hw-decode` (software). Build release.
- Modo demo (sintético, sin dispositivo): `ac.exe --demo --bench 8`.

## Resultados (release)

### Dispositivo (emulador, HW decode dxva2)
```
frames_received=289  frames_presented=284  presented_fps=23.65
capture->recv   n=289 p50=2.78  p95=5.95   p99=9.64   mean=8.11ms
recv->decoded   n=284 p50=133.23 p95=275.70 p99=333.46 mean=147.59ms
decoded->present n=284 p50=1.38 p95=3.76  p99=5.56   mean=1.68ms
end-to-end      n=284 p50=137.10 p95=283.73 p99=338.14 mean=157.46ms
```
### Dispositivo (emulador, decode software) — corrida equivalente
```
frames_received=324  frames_presented=321  presented_fps=26.72
capture->recv   n=324 p50=2.10  p95=5.57   p99=8.59   mean=2.52ms
recv->decoded   n=321 p50=96.57 p95=188.57 p99=234.66 mean=106.50ms
decoded->present n=321 p50=1.52 p95=4.85  p99=6.87   mean=1.88ms
end-to-end      n=321 p50=100.88 p95=193.78 p99=239.15 mean=110.87ms
```
### Demo sintético (release, 1280×720@60)
```
frames_received=507 frames_presented=480 presented_fps=59.99 dropped_decoded=2
decoded->present p50=1.27ms p95=2.13ms
```

## Lectura honesta
- El transporte es rápido (captura→recepción p50 ≈ 2–3 ms) y la presentación
  ≈ 1,4 ms. El grueso está en **recepción→decodificado** (100–150 ms): es el
  retardo del parser Annex-B + pipeline de ffmpeg alimentado por pipe
  (2–3 frames a la tasa del emulador ≈ 25 fps por pantalla casi estática).
  A 60 fps reales ese retardo por frames se reduce proporcionalmente.
  La vía de mejora conocida es alimentar libavcodec por paquetes como hace
  scrcpy, sin parser de stream: queda como trabajo futuro (ver DECISIONS.md).
- En este entorno, `-fflags nobuffer` y `-aviobuffersize` hacen que el decoder
  dxva2 de este ffmpeg emita **cero** frames (verificado); no se usan.
- FPS presentados en emulador (24–27) están limitados por el encoder software
  y por la tasa de cambios en pantalla, no por el cliente (demo sintético:
  60 fps sostenidos).

## Comparativa contra scrcpy
**NO VERIFICADA.** scrcpy no está instalado en este PC y no había dispositivo
físico. scrcpy publica 35–70 ms extremo a extremo en hardware real; los
números de arriba son de un emulador con encoder software y NO son
comparables directamente. Para cerrar la comparativa: instalar scrcpy
oficial, mismo dispositivo físico, mismo códec/resolución/bitrate/fps y
decode HW en ambos, con este mismo banco (--bench) y el de scrcpy.
CPU/GPU/RAM y tiempo de arranque: no medidos en esta sesión
(el bench headless no sale a ventana; medir con Contador de rendimiento
de Windows en la comparativa).

---

# Segunda tanda — dispositivo real por Wi-Fi (CPH2609, Android 16)

Cambios medidos: decodificador en proceso (Media Foundation; el de
hardware es asíncrono y cae al de software de Microsoft, el de H.265 cae
a ffmpeg), frames NV12 con color en GPU, sin keyframe forzado por clic,
keyframe cada 10 s, encoder en modo CQ (constante: calidad) tras medir
que el modo por defecto retenía ~70 ms y CQ ~10–20 ms en el Qualcomm.
Protocolo v2 con marcas reales de captura/fin de codificación.

Banco: `ac.exe --bench 8 --inject-swipes` (swipes propios cada 800 ms
para movimiento constante; también se midió en pasivo). Release/debug
dan lo mismo en estas etapas (el cuello ya no está en el PC).

| Configuración | encode p50 | transporte p50 | recv→decod. p50 | captura→pantalla p50 | toque→imagen p50 |
|---|---|---|---|---|---|
| 1080p H.264 CQ (latencia) | 10,1 ms | 5,6 ms | 2,5 ms | **19,4 ms** | 26,8 ms |
| 1080p H.264 CQ (otra corrida) | 20,5 ms | 4,3 ms | 1,4 ms | 31,8 ms | 93,8 ms* |
| 1920 H.264 CQ (calidad) | 15,7 ms | 6,2 ms | 6,5 ms | **31,0 ms** | 18,8 ms |
| Full H.265 16 Mbps (ffmpeg) | 23,1 ms | — | 336 ms | — | 383 ms |

\* p95 de toque→imagen sigue alto (130–150 ms) en algunas corridas:
la detección por cambio de imagen tarda cuando el gesto apenas comienza.

Comparativa anterior (emulador + ffmpeg/RGBA): captura→presentación
p50 137 ms y recv→decodificado 133 ms. En el móvil real con la ruta
nueva: **19–31 ms** de captura a pantalla. El tramo recepción→pantalla
en el PC queda en ~3–7 ms; el resto es el pipeline del codificador del
móvil (sin soporte de baja latencia declarado) y el transporte Wi-Fi.
