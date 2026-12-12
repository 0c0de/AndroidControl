# Builds dist\android-control-<Version>-setup.exe (Inno Setup installer for Windows).
# This is what `cargo build-installer` runs (alias in .cargo/config.toml):
# it compiles the program AND creates the installer, with adb included.
#
# Usage:
#   cargo build-installer                               # compile + installer (adb included)
#   powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1
#   scripts\build-installer.ps1 -Version 0.2.0          # custom version
#   scripts\build-installer.ps1 -SkipBuild              # reuse existing exes/dex
#   scripts\build-installer.ps1 -NoAdb                  # do not bundle adb.exe (not default)
#
# Requires Inno Setup 6 (ISCC.exe):  winget install --id JRSoftware.InnoSetup -e
param(
    [string]$Version = '0.1.0',
    [switch]$SkipBuild,
    [switch]$NoAdb
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

# 1) Build the binaries and the on-device server (unless told not to).
if (-not $SkipBuild) {
    Write-Host '== Compilando el servidor del móvil (ac-server.dex) =='
    & (Join-Path $root 'scripts\build-server.ps1')
    Write-Host '== Compilando ac.exe y ac-gui.exe (release) =='
    Push-Location $root
    try {
        & cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
    } finally { Pop-Location }
} else {
    Write-Host '== -SkipBuild: usando los binarios existentes =='
}

$rel = Join-Path $root 'target\release'
$acExe = Join-Path $rel 'ac.exe'
$guiExe = Join-Path $rel 'ac-gui.exe'
$dex = Join-Path $root 'server\build\ac-server.dex'
foreach ($f in @($acExe, $guiExe, $dex)) {
    if (-not (Test-Path $f)) { throw "Falta: $f (quita -SkipBuild o compila antes)" }
}

# 2) Stage the install tree. The dex MUST keep the server\build\ layout:
#    that is the path the app and the GUI search for (see crates/*/server.rs).
$staging = Join-Path $root 'installer\staging'
if (Test-Path $staging) { Remove-Item $staging -Recurse -Force }
New-Item -ItemType Directory -Force -Path (Join-Path $staging 'server\build') | Out-Null
Copy-Item $acExe $staging
Copy-Item $guiExe $staging
Copy-Item $dex (Join-Path $staging 'server\build')
$readme = Join-Path $root 'README.md'
if (Test-Path $readme) { Copy-Item $readme $staging }

# Bundle adb (exe + DLLs) next to the binaries: the app finds it in its own
# directory / via PATH, and the SDK need not be installed on the target PC.
# adb is REQUIRED unless -NoAdb: local copy first, official download last.
if (-not $NoAdb) {
    $adbDir = $null
    $adbSource = $null
    $adbCmd = Get-Command adb -ErrorAction SilentlyContinue
    if ($adbCmd) { $adbDir = Split-Path -Parent $adbCmd.Source; $adbSource = 'PATH' }
    if (-not $adbDir) {
        foreach ($var in @('ANDROID_SDK_ROOT', 'ANDROID_HOME')) {
            $sdkRoot = [Environment]::GetEnvironmentVariable($var)
            if ($sdkRoot) {
                $cand = Join-Path $sdkRoot 'platform-tools'
                if (Test-Path (Join-Path $cand 'adb.exe')) { $adbDir = $cand; $adbSource = $var; break }
            }
        }
    }
    if (-not $adbDir) {
        $cand = Join-Path $env:LOCALAPPDATA 'Android\Sdk\platform-tools'
        if (Test-Path (Join-Path $cand 'adb.exe')) { $adbDir = $cand; $adbSource = 'platform-tools local' }
    }
    if (-not $adbDir) {
        # Download Google's official platform-tools (cached under target\).
        $cache = Join-Path $root 'target\platform-tools-cache'
        $cachedExe = Join-Path $cache 'platform-tools\adb.exe'
        if (-not (Test-Path $cachedExe)) {
            New-Item -ItemType Directory -Force -Path $cache | Out-Null
            $zip = Join-Path $cache 'platform-tools-latest-windows.zip'
            Write-Host 'adb no encontrado: descargando platform-tools oficial de Google...'
            [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
            Invoke-WebRequest -Uri 'https://dl.google.com/android/repository/platform-tools-latest-windows.zip' -OutFile $zip
            Expand-Archive -Path $zip -DestinationPath $cache -Force
        }
        if (Test-Path $cachedExe) {
            $adbDir = Split-Path -Parent $cachedExe; $adbSource = 'descarga oficial (cache)'
        }
    }
    if (-not $adbDir) {
        throw 'adb no disponible (ni local ni en descarga). Instala platform-tools o usa -NoAdb.'
    }
    foreach ($n in @('adb.exe', 'AdbWinApi.dll', 'AdbWinUsbApi.dll')) {
        $src = Join-Path $adbDir $n
        if (Test-Path $src) { Copy-Item $src $staging }
        elseif ($n -eq 'adb.exe') { throw "Falta adb.exe en $adbDir" }
    }
    Write-Host "adb integrado ($adbSource): adb.exe + AdbWinApi.dll + AdbWinUsbApi.dll"
}

# 3) Locate Inno Setup's compiler.
$iscc = (Get-Command iscc -ErrorAction SilentlyContinue).Source
if (-not $iscc) {
    foreach ($p in @(
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe'),
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
    )) { if (Test-Path $p) { $iscc = $p; break } }
}
if (-not $iscc) {
    throw 'ISCC.exe no encontrado. Instala Inno Setup 6: winget install --id JRSoftware.InnoSetup -e'
}

# 4) Compile the installer.
$iss = Join-Path $root 'installer\ac.iss'
Write-Host "== Compilando instalador con $iscc =="
& $iscc "/DMyAppVersion=$Version" $iss
if ($LASTEXITCODE -ne 0) { throw "ISCC failed ($LASTEXITCODE)" }

$setup = Join-Path $root "dist\android-control-$Version-setup.exe"
if (-not (Test-Path $setup)) { throw "No se generó $setup" }
$item = Get-Item $setup
$hash = (Get-FileHash $setup -Algorithm SHA256).Hash
Write-Host ''
Write-Host "OK: $setup"
Write-Host ("Tamano: {0:N2} MB" -f ($item.Length / 1MB))
Write-Host "SHA256: $hash"
