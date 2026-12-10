# Skills utilizadas

## Fase de skills (SPEC §2)

- Revisadas las skills disponibles localmente (se cargó el registro con la
  herramienta `skill`): ninguna cubre Rust+ADB+MediaCodec+wGPU de forma
  específica (hay de Godot/Unity/Unreal/Roblox, no aplicables).
- Búsqueda con `npx --yes skills find "rust android adb"` (1 consulta):
  candidatos devueltos: `mkulariya/zapclaw@local-android-control-rust-termux-adb`
  (1 instalación), `httprunner/skills@android-adb` (1.1k),
  `po4yka/rust-skills@rust-android-build` (25),
  `rasy007/android-skills@android-adb-toolkit` (35),
  `robbin/android-adb-control@android-adb-control` (11).
  **No se instaló ninguna**: instalaciones marginales y/o enfoque Termux/ejecución
  de comandos adb opacos sin leer antes su `SKILL.md` completo con evidencia de
  seguridad; el valor era bajo frente a construir directamente sobre la
  documentación oficial de Android y las APIs de crates (verificadas con
  `cargo search` y leyendo fuentes del registry local al fijar versiones).
- Escrita a mano la skill que faltaba: `.opencode/skills/perf-latencia/SKILL.md`
  (método de medición de latencia por etapas, percentiles, anti-colas).

## Activas en este proyecto

| Skill | Origen | Por qué |
|---|---|---|
| `perf-latencia` | propia (`.opencode/skills/perf-latencia/`) | Instrumentación por etapas y percentiles p50/p95/p99; sin colas crecientes |
| Documentación oficial Android (MediaCodec, VirtualDisplay, InputManager) | developer.android.com | APIs del servidor; varias son @SystemApi y requieren reflexión |
| Repo oficial de scrcpy (lectura) | github.com/Genymobile/scrcpy | Arquitectura de referencia (canales separados, HW decode, latest-frame). No se copia código ni se usa su servidor |
