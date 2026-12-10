---
name: perf-latencia
description: Método de medición de latencia extremo a extremo en mirroring Android→PC: etapas captura, codificación, transporte, decodificación y presentación, percentiles y reglas anti-colas. Usar al optimizar cualquier pipeline de vídeo.
---

# perf-latencia

## Principio
Mide antes y después de cada cambio, una cosa cada vez. Si no mejora, revierte.
Nada de cifras sin método: toda afirmación de rendimiento lleva comando, duración,
resolución, códec, fps y tamaño de muestra.

## Etapas (relojes sincronizados)
Sincroniza el reloj del dispositivo con el del PC (ping/pong periódico sobre el
canal de control; offset = mediana de `server_ns - midpoint(client_send, client_recv)`).

1. **captura→recepción**: timestamp de captura del servidor vs instante de
   recepción en el PC (con offset aplicado).
2. **recepción→decodificado**: llegada del paquete vs fin de decodificación.
3. **decodificado→presentación**: fin de decodificación vs `present()` en pantalla.
4. **extremo a extremo**: captura→presentación.

Reporta siempre p50, p95, p99 y media en ms, con n.

## Reglas anti-colas
- Transmite siempre canales separados para vídeo y control.
- Nunca descartes paquetes comprimidos que otros frames necesiten como
  referencia (P-frames). Sí puedes sobrescribir frames *ya decodificados*.
- Slot de presentación de capacidad 1: el consumidor muestra el frame más
  reciente disponible; cuenta los sobrescritos como `dropped_decoded`.
- Colas de transporte acotadas y con política explícita (bloquear al productor
  de paquetes comprimidos es correcto; bloquear al de entrada no).

## Comparación externa
Para comparar con otra herramienta usa el mismo método externo para ambas
(p. ej. mismo banco de bench headless y mismos parámetros: códec, resolución,
bitrate, fps, decodificación HW). Si no se puede ejecutar la comparativa,
declárala NO VERIFICADA en vez de inventar números.

## Presupuesto de referencia (scrcpy publicado: 35–70 ms extremo a extremo)
Objetivo: p95 menor y CPU ≤ referencia, 60 fps estables (120 si el dispositivo
lo permite). En emulador los números NO son extrapolables a hardware real.
