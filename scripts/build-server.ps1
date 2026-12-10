# Builds server/build/ac-server.dex from server/src (javac + d8).
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$sdk = if ($env:ANDROID_SDK_ROOT) { $env:ANDROID_SDK_ROOT }
       elseif ($env:ANDROID_HOME) { $env:ANDROID_HOME }
       else { Join-Path $env:LOCALAPPDATA 'Android\Sdk' }
$api = '35'
$androidJar = Join-Path $sdk "platforms\android-$api\android.jar"
if (-not (Test-Path $androidJar)) {
    $p = Get-ChildItem (Join-Path $sdk 'platforms') -Directory |
        Where-Object { $_.Name -like 'android-*' } | Sort-Object Name -Descending | Select-Object -First 1
    $androidJar = Join-Path $p.FullName 'android.jar'
}
$bt = Get-ChildItem (Join-Path $sdk 'build-tools') -Directory |
    Sort-Object Name -Descending | Select-Object -First 1
$d8 = Join-Path $bt.FullName 'd8.bat'
if (-not (Test-Path $d8)) { $d8 = Join-Path $bt.FullName 'd8' }
$out = Join-Path $root 'server\build'
$classes = Join-Path $out 'classes'
New-Item -ItemType Directory -Force -Path $classes | Out-Null
$sources = Get-ChildItem (Join-Path $root 'server\src') -Recurse -Filter *.java | ForEach-Object FullName
$ErrorActionPreference = 'Continue'
javac -cp $androidJar -d $classes $sources
if ($LASTEXITCODE -ne 0) { throw "javac failed" }
$ErrorActionPreference = 'Stop'
$classFiles = Get-ChildItem $classes -Recurse -Filter *.class | ForEach-Object FullName
$ErrorActionPreference = 'Continue'
& $d8 --output $out $classFiles
$ErrorActionPreference = 'Stop'
if ($LASTEXITCODE -ne 0) { throw "d8 failed" }
Write-Host "Built $out\classes.dex -> copy to ac-server.dex"
Copy-Item -Force (Join-Path $out 'classes.dex') (Join-Path $out 'ac-server.dex')
Write-Host "OK: $(Join-Path $out 'ac-server.dex')"
