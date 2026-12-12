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
    $vendor = 'vendor/LibreHardwareMonitor'
    $manifest = Get-Content -LiteralPath "$vendor/SHA256SUMS"
    $names = foreach ($line in $manifest) {
        if ($line -notmatch '^([a-f0-9]{64})  ([\w.-]+\.dll)$') { throw "Invalid checksum: $line" }
        $name = $Matches[2]
        if ((Get-FileHash -LiteralPath "$vendor/libs/$name").Hash -ne $Matches[1]) {
            throw "Invalid DLL checksum: $name"
        }
        $name
    }
    $files = Get-ChildItem -LiteralPath "$vendor/libs" -Filter '*.dll' -File -Force
    if (!$names -or (Compare-Object $names $files.Name)) { throw 'Unexpected vendor DLL set.' }
    if ((Get-FileHash -LiteralPath "$vendor/modules/SmbusI801.bin").Hash -ne
        '76b082a144027244fe7bbf3ca0e987e7dfa279aa87e0ccc2a6a918e10e2038e1') {
        throw 'Invalid I801 module checksum.'
    }
    & "$PSScriptRoot/build-desktop.ps1" -Release | Out-Host
    $meta = cargo metadata --locked --offline --format-version 1 --no-deps | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Cannot resolve Cargo metadata.' }
    $version = ($meta.packages | Where-Object { $_.name -eq 'mdc-desktop' }).version
    $release = Join-Path $meta.target_directory 'release'
    $exe = [IO.BinaryReader]::new([IO.File]::OpenRead((Join-Path $release 'mdc-desktop.exe')))
    try {
        $exe.BaseStream.Position = 0x3c
        $exe.BaseStream.Position = $exe.ReadInt32() + 4
        if ($exe.ReadUInt16() -ne 0x8664) { throw 'Expected an x64 executable.' }
    } finally { $exe.Dispose() }
    & $Iscc "/DAppVersion=$version" "/DReleaseDir=$release" 'installer/MyDeviceCenter.iss'
    if ($LASTEXITCODE) { throw "ISCC failed with exit code $LASTEXITCODE." }
    Get-Item -LiteralPath "$release/MyDeviceCenter-$version-x64-Setup.exe"
} finally {
    Pop-Location
}
