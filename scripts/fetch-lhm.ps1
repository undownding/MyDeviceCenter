# Maintainers only. Restore the pinned vendor files, never needed for builds.
param([switch]$Offline)
$ErrorActionPreference = 'Stop'
$dir = Join-Path $PSScriptRoot '../target'
New-Item -ItemType Directory -Path $dir -Force | Out-Null
$file = Join-Path $dir 'LibreHardwareMonitor-0.9.6.zip'
$url = 'https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/releases/download/v0.9.6/LibreHardwareMonitor.zip'
if (!$Offline) { Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $file }
Add-Type -AssemblyName System.IO.Compression
$vendor = Join-Path $PSScriptRoot '../vendor/LibreHardwareMonitor'
$file = [IO.File]::OpenRead($file)
try {
    if ((Get-FileHash -InputStream $file -Algorithm SHA256).Hash -ne '086d9f1b5a99e643edc2cfaaac16051685b551e4c5ac0b32a57c58c0e529c001') {
        throw 'Unexpected LibreHardwareMonitor package.'
    }
    $file.Position = 0
    $zip = [IO.Compression.ZipArchive]::new($file)
    New-Item -ItemType Directory -Force -Path "$vendor/libs", "$vendor/modules" | Out-Null
    foreach ($line in Get-Content -LiteralPath "$vendor/SHA256SUMS") {
        if ($line -notmatch '^([a-f0-9]{64})  ([\w.-]+\.dll)$') { throw "Invalid checksum: $line" }
        $name = $Matches[2]
        $stream = $zip.GetEntry($name).Open()
        $buffer = [IO.MemoryStream]::new()
        try {
            $stream.CopyTo($buffer)
            $buffer.Position = 0
            if ((Get-FileHash -InputStream $buffer).Hash -ne $Matches[1]) { throw "Invalid DLL: $name" }
            [IO.File]::WriteAllBytes("$vendor/libs/$name", $buffer.ToArray())
        } finally {
            $stream.Dispose()
            $buffer.Dispose()
        }
    }
    $dll = $zip.GetEntry('LibreHardwareMonitorLib.dll').Open()
    $bytes = [IO.MemoryStream]::new()
    $dll.CopyTo($bytes)
    $assembly = [Reflection.Assembly]::Load($bytes.ToArray())
    $module = $assembly.GetManifestResourceStream('LibreHardwareMonitor.Resources.PawnIo.SmbusI801.bin')
    if ((Get-FileHash -InputStream $module -Algorithm SHA256).Hash -ne '76b082a144027244fe7bbf3ca0e987e7dfa279aa87e0ccc2a6a918e10e2038e1') {
        throw 'Unexpected I801 module.'
    }
    $module.Position = 0
    $out = [IO.MemoryStream]::new()
    $module.CopyTo($out)
    [IO.File]::WriteAllBytes("$vendor/modules/SmbusI801.bin", $out.ToArray())
} finally {
    foreach ($stream in @($out, $module, $bytes, $dll, $zip, $file)) {
        if ($null -ne $stream) { $stream.Dispose() }
    }
}
