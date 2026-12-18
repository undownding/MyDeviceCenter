# Build the x64 installer from the locked workspace and vendored dependencies.
param([string]$Iscc = $env:ISCC_PATH)
$ErrorActionPreference = 'Stop'
Push-Location (Join-Path $PSScriptRoot '..')
try {
    if (!$Iscc) {
        $compiler = Get-Command ISCC.exe -CommandType Application -ErrorAction SilentlyContinue
        $Iscc = @(
            $compiler.Source
            'target/tools/inno/ISCC.exe'
            "$env:ProgramFiles\Inno Setup 7\ISCC.exe"
            "$env:LOCALAPPDATA\Programs\Inno Setup 7\ISCC.exe"
        ) | Where-Object { $_ -and (Test-Path -LiteralPath $_ -PathType Leaf) } | Select-Object -First 1
    }
    if (!$Iscc) { throw 'Install Inno Setup 7 or pass -Iscc <path to ISCC.exe>.' }
    $Iscc = (Resolve-Path -LiteralPath $Iscc).Path
    & "$PSScriptRoot/verify-lhm.ps1"
    & "$PSScriptRoot/build-desktop.ps1" -Release | Out-Host
    $meta = cargo metadata --locked --offline --format-version 1 --no-deps | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Cannot resolve Cargo metadata.' }
    $version = ($meta.packages | Where-Object { $_.name -eq 'mdc-desktop' }).version
    $release = Join-Path $meta.target_directory 'release'
    foreach ($binName in @('mdc-desktop.exe', 'mdc-sensors.exe')) {
        $exe = [IO.BinaryReader]::new([IO.File]::OpenRead((Join-Path $release $binName)))
        try {
            $exe.BaseStream.Position = 0x3c
            $exe.BaseStream.Position = $exe.ReadInt32() + 4
            if ($exe.ReadUInt16() -ne 0x8664) { throw "Expected an x64 executable: $binName" }
        } finally { $exe.Dispose() }
    }
    & $Iscc "/DAppVersion=$version" "/DReleaseDir=$release" 'installer/MyDeviceCenter.iss'
    if ($LASTEXITCODE) { throw "ISCC failed with exit code $LASTEXITCODE." }
    Get-Item -LiteralPath "$release/MyDeviceCenter-$version-x64-Setup.exe"
} finally {
    Pop-Location
}
