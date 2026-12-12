; Instalador de ac (Android Control) — Inno Setup 6
; Compilar con:  powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1
; o directamente: ISCC.exe /DMyAppVersion=0.1.0 installer\ac.iss
; (el staging con los binarios lo prepara build-installer.ps1)

#define MyAppName "ac — Android Control"
#define MyAppExeName "ac-gui.exe"
#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif
#ifndef StagingDir
  #define StagingDir "staging"
#endif

[Setup]
; GUID fijo de la aplicación (no cambiar: identifica la app al actualizar/desinstalar)
AppId={{bf9c509e-df82-4a6d-b7b4-2bd4b9c4abec}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher=ac — Android Control
AppPublisherURL=
DefaultDirName={localappdata}\Programs\ac
DisableProgramGroupPage=yes
; Instalación por usuario (sin admin): la carpeta debe ser escribible
; porque ac guarda ahí ac-hotkeys.conf junto a los ejecutables.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=ac-{#MyAppVersion}-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
UninstallDisplayName={#MyAppName}
InfoBeforeFile=LEEME.txt

[Languages]
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
; Todo el staging: ac.exe, ac-gui.exe, (adb.exe si se incluyó), README.md
; y server\build\ac-server.dex (ruta que buscan el cliente y la GUI).
Source: "{#StagingDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\{#MyAppName}\ac — Panel gráfico"; Filename: "{app}\{#MyAppExeName}"; WorkingDir: "{app}"; Comment: "Ver y controlar Android desde el PC"
Name: "{autoprograms}\{#MyAppName}\ac — Espejo"; Filename: "{app}\ac.exe"; WorkingDir: "{app}"; Comment: "Ventana de espejo de ac (línea de comandos): ac.exe --wifi, ac.exe --demo, ..."
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,ac — Android Control}"; Flags: nowait postinstall skipifsilent
