# Build the native GPUI desktop.
param([switch]$Release)

$ErrorActionPreference = 'Stop'
$originalFxc = $env:GPUI_FXC_PATH
Push-Location (Join-Path $PSScriptRoot '..')
try {
    $profile = if ($Release) { 'release' } else { 'debug' }
    $buildArgs = @('build', '--locked', '-p', 'mdc-desktop', '-p', 'mdc-service')
    if ($Release) {
        $buildArgs += '--release'
        $fxc = Join-Path $PWD 'target/tools/fxc/fxc.exe'
        if (!$originalFxc -and (Test-Path -LiteralPath $fxc -PathType Leaf)) {
            $env:GPUI_FXC_PATH = $fxc
        }
    }
    cargo @buildArgs
    if ($LASTEXITCODE) { throw 'Desktop build failed.' }
    $meta = cargo metadata --locked --offline --format-version 1 --no-deps | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Cannot resolve the desktop dependencies.' }
    $out = Join-Path $meta.target_directory $profile
    Get-Item -LiteralPath (Join-Path $out 'mdc-service.exe')
    Get-Item -LiteralPath (Join-Path $out 'mdc-desktop.exe')
} finally {
    $env:GPUI_FXC_PATH = $originalFxc
    Pop-Location
}
