# Construit l'installateur Windows dans target\paquets. Demande Inno Setup 6.
#   powershell -ExecutionPolicy Bypass -File packaging\windows\windows.ps1
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..\..')

$places = @(
    "$HOME\.innosetup\ISCC.exe"
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
)
$inno = $places | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $inno) { throw 'Inno Setup 6 est introuvable : https://jrsoftware.org/isdl.php' }

cargo build --release --locked -p daw-ui -p daw-agent
if ($LASTEXITCODE -ne 0) { throw 'La compilation a échoué.' }
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
& $inno /Q "/DAppVersion=$version" packaging\windows\rustudio.iss
if ($LASTEXITCODE -ne 0) { throw "L'installateur n'a pas pu être créé." }
Get-Item "target\paquets\Rustudio-$version-windows-x64.exe"
