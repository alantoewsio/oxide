# Builds the release and the installer: target\installer\oxide-<version>-setup.exe
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {
    cargo build --release
    if ($LASTEXITCODE) { throw 'cargo build failed' }
    $version = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).packages[0].version
    New-Item -ItemType Directory -Force target\installer | Out-Null
    cargo metadata --format-version 1 | python -I installer\notices.py target\installer\THIRD-PARTY-NOTICES.txt
    if ($LASTEXITCODE) { throw 'notices failed' }
    $iscc = (Get-Command iscc -ErrorAction SilentlyContinue).Source
    if (-not $iscc) { $iscc = "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe" }
    & $iscc "/DVersion=$version" "/DRoot=$root" installer\oxide.iss
    if ($LASTEXITCODE) { throw 'ISCC failed' }
} finally {
    Pop-Location
}
