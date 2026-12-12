# Android Control — Revisión de seguridad Rust (básica)

- **Skill**: `rust-review` (Trail of Bits) — instalada desde skills.sh, 3,9K installs, repo 8,8K★, audits Pass.
- **Ejecución**: adaptación a OpenCode (la skill trae de serie plugin de Claude Code con `uv` y subagentes propios, no disponibles aquí; se han seguido sus clases de bugs con probes `ripgrep` y lectura directa del código).
- **Modelo de amenazas**: REMOTE + LOCAL_UNPRIVILEGED · **Severidad**: todas · **Alcance**: `crates/` + `xtask/` (Rust). Fuera de alcance: servidor Java (`server/`, se anota una observación), scripts (solo cadena de suministro), dependencias (`cargo audit` no está instalado).

## Resumen

La app es en general defensiva: el protocolo acota longitudes antes de asignar, el PC no escucha en LAN (solo conecta a `127.0.0.1` vía `adb forward`), y los comandos a `adb shell` se construyen solo con números/enums ya parseados. Los riesgos reales están en la frontera FFI de Media Foundation y en fiarse de las dimensiones que anuncia el dispositivo.

| Sev | Hallazgo |
|---|---|
| Media | F1. `read_nv12` copia con las dimensiones del `VideoConfig` remoto, no con las del buffer real del decodificador (DXGI/MF2D) → lectura fuera de límites en `unsafe` |
| Media-baja | F2. Dimensiones `u16` del dispositivo sin validar (0 y 65535 válidos) → asignación masiva/OOM |
| Baja | F3. `lock().unwrap()` en todas las rutas → cascada de panics si un mutex se envenena |
| Baja | F4. `adb`/`ffmpeg` resueltos por nombre pelado (PATH/cwd) → binary planting local |
| Baja (aviso) | F5. `--wifi` deja `adbd` en TCP 5555 sin autenticar en la LAN y nunca lo revierte |
| Baja | F6. El instalador descarga `platform-tools` sin verificar hash/firma |
| Info | F7. `AGENTS.md` dice «ningún `unsafe` en Rust propio», pero `mf.rs` es FFI extensiva |

## Hallazgos

### F1 — Copia FFI con dimensiones remotas (Media, memory-safety)

`crates/video/src/mf.rs:433-440` (ruta DXGI) y `:457-465` (MF2D): `copy_plane` recibe `w`/`h` de `self.width/self.height`, que vienen del `VideoConfig` anunciado por el dispositivo (`create`, mf.rs:213), mientras que el buffer real puede tener otro tamaño (`desc.Width/Height`, mf.rs:405) y otro pitch. El contrato de `copy_plane` (mf.rs:135-139) exige que la región origen tenga `rows * |pitch|` bytes; si el decodificador entrega una imagen menor que la anunciada (servidor del dispositivo modificado/maligno, o driver con comportamiento inesperado), la copia lee fuera del buffer mapeado/locked: UB en `unsafe`, crash o filtración de memoria al frame mostrado.

La ruta de buffer lineal sí comprueba `len` (mf.rs:480, 508-519) — usar el mismo criterio ahí: validar `desc.Width/Height` y `pitch >= w` contra el tamaño real antes de copiar, y fallar el frame si no cuadran.

**Corregido**: la ruta DXGI exige `desc.Width/Height >= config` y `RowPitch >= desc.Width` antes de copiar (y descarta el frame si no cuadra); la ruta MF2D exige `pitch >= config.width` (lo que también rechaza pitches negativos) y que `GetMaxLength()` cubra `pitch * (h + h/2)`. Verificado con bench demo (207/207 frames, ruta software MF); la ruta HW/DXGI no es ejercitable en la máquina de desarrollo.

### F2 — Dimensiones remotas sin acotar (Media-baja, panic/OOM DoS)

`decode_video_config` (`crates/protocol/src/lib.rs:304-321`) acepta cualquier `u16` (incluido 0 y 65535). Esas dimensiones alimentan asignaciones sin comprobar: `PixelFormat::frame_size` (`crates/video/src/lib.rs:146-151`; NV12 máx. ≈6,4 GB, RGBA ≈17 GB), `vec![0u8; …]` en mf.rs:378 y `rgba_to_nv12` (gpu.rs:102). Un dispositivo/servidor rogue (relevante en modo `--host`/`--wifi` contra IPs arbitrarias) puede pedir 65535×65535 y tumbar el PC por OOM/abort al primer frame. Recomendación: validar en `decode_video_config` o al crear el decodificador (p. ej. 1..=7680 × 1..=4320, pares) y rechazar el resto.

**Corregido**: `decode_video_config` rechaza dimensiones 0, >8192 por lado o >33,2 Mpx (8K) con el nuevo `ProtocolError::InvalidDimensions` (con tests); `MfDecoder::create` repite la validación como defensa en profundidad antes de crear recursos.

### F3 — Cascada de panics por mutex envenenado (Baja, panic-DoS)

Decenas de `lock().unwrap()` en `crates/app/src/pipeline.rs` (29), `crates/video/src/lib.rs` y `ffmpeg_cli.rs`. Si cualquier hilo entra en panic con un mutex cogido, todos los siguientes `lock().unwrap()` hacen panic en cadena y la app se congela/cae (incluido el hilo de UI). El orden de locks actual es consistente (sin AB-BA detectado en esta pasada, con su regla documentada en pipeline.rs:114-116), así que es solo robustez: un helper `lock_or_recover` con `into_inner()` evitaría la cascada.

### F4 — Resolución de `adb`/`ffmpeg` por nombre pelado (Baja, local)

`find_adb` devuelve el nombre pelado `adb.exe` si el probe por PATH funciona (`crates/adb/src/lib.rs:60-67`) y `find_ffmpeg` igual en `crates/video`. En Windows, `CreateProcess` busca también en el directorio de la app y el cwd: un `ffmpeg.exe`/`adb.exe` plantado en la carpeta desde la que se lance el programa se ejecuta con los privilegios del usuario. Es el comportamiento buscado para el `adb` integrado junto al exe, pero el cwd no debería estar en la lista. Recomendación: resolver a ruta absoluta (directorio del exe, o síntesis del PATH) y pasar esa ruta a `Command`.

### F5 — `adb tcpip` activo tras cerrar (Baja, aviso de diseño)

`--wifi` ejecuta `adb tcpip 5555` (pipeline.rs:482) y nada en el programa revierte a modo USB al desconectar (sin `adb usb`/`disconnect` en todo el árbol). Mientras el teléfono no se reinicie, `adbd` escucha en la LAN en el 5555 sin autenticación: cualquiera en la misma red Wi-Fi puede conectar con `adb connect` y tener control shell del dispositivo. Es el comportamiento estándar de adb (scrcpy avisa igual), pero la app debería advertirlo en la GUI y/o revertirlo al salir. El servidor de la app en sí usa `LocalServerSocket` de Android (no TCP), así que la exposición es la de adb, no la del protocolo propio.

### F6 — Descarga de `platform-tools` sin verificación (Baja, cadena de suministro)

`scripts/build-installer.ps1` descarga `platform-tools-latest-windows.zip` de Google por HTTPS sin comprobar hash ni firma, y ese `adb.exe` se redistribuye dentro del instalador. HTTPS lo hace razonablemente seguro, pero un hash fijado (publicado por Google junto a cada release) cerraría el vector. El resto del proceso (staging local) no presenta problemas.

### F7 — Documentación de seguridad desactualizada (Info)

`AGENTS.md` afirma «actualmente: ninguno [unsafe] en Rust propio», pero `crates/video/src/mf.rs` contiene FFI extensa (COM/D3D11/Media Foundation, `unsafe impl Send`, `copy_plane` con punteros crudos). Los bloques llevan comentarios SAFETY razonables salvo en F1. Conviene actualizar la convención.

## Áreas revisadas sin hallazgo

- **Protocolo** (`crates/protocol`): `MAX_PAYLOAD` (16 MiB) comprobado *antes* de asignar el payload; `Reader` acotado con errores tipados; enums validados; tests de truncado presentes. Los `unwrap()` de `try_into` son infalibles por contrato de `take(n)`.
- **Superficie de red del PC**: sin `TcpListener`; solo conexiones salientes a `127.0.0.1` (forwards de adb). Nada escucha en la LAN desde el PC.
- **Inyección de comandos**: el `adb shell` construido en `server.rs:72-78` interpola solo enteros ya parseados y un enum de códec con nombre fijo; el serial viaja como argumento argv separado, nunca dentro del string de shell.
- **Concurrencia**: orden de locks consistente (regla `recv_times`→`stats` documentada y respetada); `StageStats` acotado a 4096 muestras; `recv_times` se limpia al pasar 4096; mapeo de entrada protegido ante tamaños cero con tests.
- **Rutas**: la grabación y los ficheros de config los elige el usuario local; `File::create` en la ruta de `--record` es comportamiento esperado.

## Limitaciones de esta pasada

- Búsqueda **estática y básica** (como se pidió): sin fuzzing del protocolo, sin Miri, sin prueba dinámica con un servidor malicioso.
- **Dependencias sin auditar**: `cargo audit` no está instalado; no se ha comprobado la base de vulnerabilidades de `Cargo.lock`.
- **Servidor Java fuera del alcance de la skill** (solo se observó que usa `LocalServerSocket` sin comprobar credenciales del peer en la superficie vista; convendría una revisión propia si se quiere cubrir).
- El orden de locks y la correctitud FFI se han razonado sobre lectura de código, no con herramientas de análisis de concurrencia.
