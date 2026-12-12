![Android Control](img/banner%20github.jpeg)

# Android Control — Ver y controlar Android desde el PC

**Android Control** es un programa para Windows que muestra la pantalla de tu móvil
Android en el ordenador y te permite controlarlo desde ahí, con el ratón
y el teclado, como si lo tuvieras en la mano. Es parecido a scrcpy.

No hace falta instalar nada en el móvil: no se instala ninguna app, no
necesita root y, cuando cierras el programa, no queda nada corriendo en
el teléfono.

## ¿Qué hace?

1. Conectas el móvil al PC (por cable USB o por Wi-Fi).
2. Ves la pantalla del móvil en una ventana del ordenador, en tiempo real.
3. Controlas el móvil con el ratón y el teclado: tocar, arrastrar,
   escribir, hacer scroll, copiar y pegar, etc.
4. Puedes grabar lo que pasa en la pantalla y pasar archivos al móvil
   soltándolos en la ventana.

Sirve, por ejemplo, para usar el móvil sin cogerlo, probar apps, grabar
la pantalla o trabajar con varias ventanas a la vez.

## Características

- **Espejo en tiempo real** de la pantalla del móvil en el PC.
- **Control completo**: clic = toque, arrastrar, rueda = scroll,
  clic derecho = botón Atrás, clic central = Inicio.
- **Teclado del PC** para escribir en el móvil, con soporte de texto en
  cualquier idioma.
- **Copiar y pegar** entre el PC y el móvil con `Ctrl+V`.
- **Arrastrar archivos** a la ventana: se copian a la carpeta
  `Download` del móvil, y si son APK se instalan directamente.
- **Conexión por USB o por Wi-Fi** (la primera vez por USB, luego puede
  seguir por Wi-Fi).
- **Panel gráfico sencillo** (`ac-gui`) con conexión en 3 pasos:
  elegir dispositivo → tipo de equipo (móvil o TV) → nivel de calidad.
  Las opciones avanzadas quedan ocultas tras un check.
- **Ajustes de calidad**: fps, resolución, bitrate y códec (H.264, H.265
  o AV1), con presets como «Latencia mínima» o «Fluido 120 fps».
- **Grabación** de la pantalla mientras la usas.
- **Atajos de teclado configurables** desde el panel gráfico (por
  defecto: `Alt+H` Inicio, `Alt+B` Atrás, `Alt+S` Recientes,
  `F11` pantalla completa, `Ctrl+Q` salir).
- **Decodificación por hardware** cuando está disponible, para ver el
  vídeo fluido.
- **Modo demo** sin móvil (`--demo`), útil para probar el programa.
- Si la conexión se corta, **vuelve a conectar solo**.

> Nota: por ahora **no hay audio** (solo se ve y se controla la
> pantalla).

## Instalación

El programa se compila desde el código fuente. Necesitas:

- [Rust](https://www.rust-lang.org/tools/install) (edition 2021)
- Un JDK (para compilar la parte que se ejecuta en el móvil)
- El SDK de Android, con `adb` en el PATH o la variable
  `ANDROID_SDK_ROOT` definida
- `ffmpeg` en el PATH (recomendado; usado como decodificador de respaldo
  y para convertir las grabaciones, p. ej. a MP4)
- Un móvil Android (o un emulador) con la **depuración USB** activada y
  autorizada en el PC. Puedes comprobarlo con:

```powershell
adb devices
```

En la lista debe salir tu dispositivo con el estado `device`.

### Compilar

Desde la carpeta del proyecto, en PowerShell:

```powershell
# 1. Compilar el pequeño servidor que corre temporalmente en el móvil
powershell -ExecutionPolicy Bypass -File scripts\build-server.ps1

# 2. Compilar el programa del PC (ventana de espejo + panel gráfico)
cargo build --release
```

Al terminar tendrás los ejecutables en `target\release\`:

- `ac-gui.exe` — el panel gráfico (el que usarás normalmente)
- `ac.exe` — la ventana de espejo, también usable desde la consola

### Instalador para Windows

Si no quieres compilar, puedes generar (o usar) el instalador
`dist\android-control-0.1.0-setup.exe`:

- Se instala **sin pedir permisos de administrador**, en
  `%LocalAppData%\Programs\Android Control`, y crea accesos en el menú Inicio
  («Panel gráfico» y «Espejo», dentro de la carpeta «Android Control») y, si lo marcas, en el
  escritorio. Se puede desinstalar desde «Aplicaciones» de Windows.
- Incluye `ac-gui.exe`, `ac.exe`, el servidor temporal para el móvil
  (`ac-server.dex`) y `adb.exe` cuando está disponible al generarlo.
- El móvil sigue necesitando la depuración USB activada (ver arriba).

Para compilar el programa **y** generar el instalador de una vez (con
`adb` incluido; si no está en el PC, se descarga el paquete oficial de
Google), desde la raíz del proyecto:

```powershell
cargo build-installer
# opciones del script: -Version 0.2.0  |  -SkipBuild (reusar binarios)
```

Equivale a ejecutar a mano `scripts\build-installer.ps1`. Requiere
[Inno Setup](https://jrsoftware.org/isinfo.php); si no lo tienes,
`winget install --id JRSoftware.InnoSetup -e`. La definición del
instalador está en `installer\ac.iss`.

> `cargo build --release` a secas sigue sirviendo para compilar solo
> los binarios durante el desarrollo, sin generar el instalador.

## Uso

### Con el panel gráfico (recomendado)

```powershell
target\release\ac-gui.exe
```

El panel te guía en tres pasos: elige el dispositivo, indica si es un
móvil o una TV, y elige la calidad. Luego pulsa **Conectar** y se abre
la ventana con la pantalla del móvil. Desde el panel también puedes
ajustar la calidad, grabar, conectar por Wi-Fi y cambiar los atajos de
teclado (en «Opciones avanzadas»).

### Desde la consola

```powershell
target\release\ac.exe                                    # uso normal
target\release\ac.exe --fps=60 --bitrate=8M --max-size=1920
target\release\ac.exe --video-codec=h265 --record=out.h265
target\release\ac.exe --wifi                             # conectar por Wi-Fi
target\release\ac.exe --host 192.168.1.42                # móvil ya en modo Wi-Fi
target\release\ac.exe --demo                             # sin móvil (pantalla de prueba)
target\release\ac.exe --bench 15                         # medir rendimiento 15 s
target\release\ac.exe --help                             # ver todas las opciones
```

### Controles en la ventana de espejo

| Acción | Cómo |
|---|---|
| Tocar / arrastrar | Clic izquierdo y arrastrar |
| Desplazarse | Rueda del ratón |
| Botón Atrás | Clic derecho |
| Inicio | Clic central, o `Alt+H` |
| Escribir | Escribe con el teclado (desde el PC) |
| Pegar texto del PC | `Ctrl+V` |
| Pantalla completa | `F11` |
| Salir | `Ctrl+Q` |
| Pasar archivos al móvil | Arrastra el archivo a la ventana |

### Grabación

Con `--record=out.h264` se guarda el vídeo tal cual llega del móvil.
Si quieres verlo como un MP4 normal:

```powershell
ffmpeg -i out.h264 -c copy out.mp4
```

## Estructura del proyecto

```
android-control/
├── crates/                  # El programa del PC, en Rust
│   ├── app/                 # ac.exe — la ventana de espejo
│   ├── gui/                 # ac-gui.exe — el panel gráfico
│   ├── adb/                 # Conexión con el móvil (buscarlo, USB/Wi-Fi)
│   ├── video/               # Captura y decodificación del vídeo
│   ├── input/               # Traduce ratón/teclado a toques en el móvil
│   ├── protocol/            # Mensajes entre el PC y el móvil
│   └── config/              # Atajos de teclado configurables
├── server/                  # El pequeño programa que corre en el móvil
│   └── src/com/acserver/
│       └── Main.java        # Captura la pantalla y recibe los toques
├── xtask/                   # `cargo build-installer`: compila + genera el instalador
├── scripts/
│   ├── build-server.ps1     # Compila la parte del móvil (ac-server.dex)
│   └── build-installer.ps1  # Genera dist\android-control-<versión>-setup.exe (con adb)
├── installer/
│   └── ac.iss               # Definición del instalador de Windows (Inno Setup)
└── docs/                    # Arquitectura, progreso y notas técnicas
```

La idea es sencilla: en el móvil corre temporalmente un programa
muy pequeño que captura la pantalla y la envía al PC; el PC la muestra
y te devuelve tus clics y teclas como si tocaras la pantalla. Al
cerrar, ese programa también se detiene.

## Más información

- `docs/PROGRESS.md` — qué está hecho y qué falta.
- `docs/ARCHITECTURE.md` — cómo funciona por dentro.
- `docs/BENCHMARKS.md` — mediciones de rendimiento reales.

Algunas funciones dependen del fabricante del móvil: en ciertos
modelos (p. ej. algunos Xiaomi) el sistema puede bloquear el control
remoto o la copia del móvil al PC. El programa avisa en la consola
cuando esto ocurre.
