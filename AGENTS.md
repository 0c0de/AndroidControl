# AGENTS.md

## Comandos
```powershell
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
powershell -ExecutionPolicy Bypass -File scripts\build-server.ps1   # genera server/build/ac-server.dex
cargo build --release -p ac-app
cargo build-installer           # compila todo + instalador dist\android-control-<ver>-setup.exe con adb (alias .cargo/config.toml -> xtask -> scripts\build-installer.ps1; requiere Inno Setup 6)

# Uso (con dispositivo/emulador conectado y autorizado en adb)
target\release\ac-gui.exe                  # panel gráfico separado (dispositivos, opciones, hotkeys)
target\release\ac.exe                      # ventana de mirroring
target\release\ac.exe --fps=60 --bitrate=8M --max-size=1920 --record=out.h264
target\release\ac.exe --wifi               # adb tcpip + conexión por IP
target\release\ac.exe --demo               # patrón sintético sin dispositivo
target\release\ac.exe --demo --bench 10    # bench headless sintético
target\release\ac.exe --bench 15           # bench contra dispositivo real
```

## Convenciones
- Workspace: `ac-protocol`, `ac-adb`, `ac-video`, `ac-input`, `ac-app`.
- Protocolo v1 en `docs/ARCHITECTURE.md`; cualquier cambio de framing exige
  bump de `PROTOCOL_VERSION` y tests de truncado en `crates/protocol`.
- Nunca descartar paquetes comprimidos; solo frames decodificados (slot cap. 1).
- Todo `unsafe` lleva justificación en comentario (actualmente: ninguno en
  Rust propio; el servidor Java usa reflexión para APIs @SystemApi).
- Prohibido: `todo!()`, stubs que fingen funcionar, cifras sin método.
- Servidor: `server/src/com/acserver/Main.java`, proceso efímero en
  `/data/local/tmp/ac-server.dex` (no deja nada instalado).
- GUI: ejecutable separado `ac-gui` (`crates/gui`, egui/eframe) que lanza
  `ac` como hijo (junto a él, `target/{release,debug}` o `$AC_EXE`); hotkeys
  compartidos en el crate `ac-config` + `ac-hotkeys.conf` junto a los
  ejecutables (formato `accion=Mod+Tecla`). `ac` NO tiene modo GUI.
- Commits locales por avance verificado; no `git push`.
