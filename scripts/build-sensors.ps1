# Build the x64 .NET Framework sensor collector helper (mdc-sensors.exe).
param([Parameter(Mandatory)][string]$OutPath)

$ErrorActionPreference = 'Stop'
Push-Location (Join-Path $PSScriptRoot '..')
try {
    $csc = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
    if (!(Test-Path -LiteralPath $csc -PathType Leaf)) {
        throw "Missing 64-bit .NET Framework C# compiler: $csc"
    }
    $outFull = [IO.Path]::GetFullPath($OutPath)
    $parent = [IO.Path]::GetDirectoryName($outFull)
    if ($parent) { [void][IO.Directory]::CreateDirectory($parent) }

    & $csc /nologo /target:exe /platform:x64 /optimize+ /warn:4 /warnaserror+ `
        "/out:$outFull" `
        /r:System.dll /r:System.Core.dll /r:System.Web.Extensions.dll `
        "/r:$(Resolve-Path 'vendor/LibreHardwareMonitor/libs/LibreHardwareMonitorLib.dll')" `
        "/r:$(Resolve-Path 'vendor/LibreHardwareMonitor/libs/HidSharp.dll')" `
        "$(Resolve-Path 'helpers/mdc-sensors/Program.cs')"
    if ($LASTEXITCODE) { throw "mdc-sensors.exe build failed with exit code $LASTEXITCODE." }

    $exe = [IO.BinaryReader]::new([IO.File]::OpenRead($outFull))
    try {
        $exe.BaseStream.Position = 0x3c
        $exe.BaseStream.Position = $exe.ReadInt32() + 4
        if ($exe.ReadUInt16() -ne 0x8664) { throw 'Expected an x64 mdc-sensors.exe executable.' }
    } finally { $exe.Dispose() }

    Get-Item -LiteralPath $outFull
} finally {
    Pop-Location
}
