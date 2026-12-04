# Package a previously built x64 Release and the two pinned monitoring components.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
Push-Location (Join-Path $PSScriptRoot '..')
try {
    & (Join-Path $PSScriptRoot 'prepare-smbus.ps1')
    $files = [ordered]@{
        'mdc-service.exe' = 'target/release/mdc-service.exe'
        'mdc-desktop.exe' = 'target/release/mdc-desktop.exe'
        'target/LibreHardwareMonitor-0.9.6.zip' = 'target/LibreHardwareMonitor-0.9.6.zip'
        'target/SmbusI801.bin' = 'target/SmbusI801.bin'
    }
    $destination = Join-Path $PWD 'target/release/MyDeviceCenter-win-x64.zip'
    $temp = Join-Path $PWD "target/release/MyDeviceCenter-$([guid]::NewGuid()).zip"
    $zip = [IO.Compression.ZipFile]::Open($temp, [IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($entry in $files.GetEnumerator()) {
            $path = (Resolve-Path -LiteralPath $entry.Value).Path
            [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $path, $entry.Key, [IO.Compression.CompressionLevel]::Fastest)
        }
    } finally { $zip.Dispose() }
    $check = [IO.Compression.ZipFile]::OpenRead($temp)
    try {
        if ($check.Entries.Count -ne $files.Count) { throw 'Incorrect file count.' }
        foreach ($entry in $check.Entries) {
            $stream = $entry.Open()
            try {
                if ((Get-FileHash -InputStream $stream).Hash -ne (Get-FileHash -LiteralPath $files[$entry.FullName]).Hash) {
                    throw "Package verification failed for $($entry.FullName)"
                }
                Write-Output "Verified $($entry.FullName)"
            } finally { $stream.Dispose() }
        }
    } finally { $check.Dispose() }
    Move-Item -LiteralPath $temp -Destination $destination -Force
    Get-Item -LiteralPath $destination
} finally {
    Pop-Location
}
