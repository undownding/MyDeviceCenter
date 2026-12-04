# Extract only the signed I801 module from the verified LibreHardwareMonitor archive.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
$dir = Join-Path $PSScriptRoot '../target'
$file = [IO.File]::OpenRead((Join-Path $dir 'LibreHardwareMonitor-0.9.6.zip'))
try {
    if ((Get-FileHash -InputStream $file -Algorithm SHA256).Hash -ne '086d9f1b5a99e643edc2cfaaac16051685b551e4c5ac0b32a57c58c0e529c001') {
        throw 'Unexpected LibreHardwareMonitor package.'
    }
    $file.Position = 0
    $zip = [IO.Compression.ZipArchive]::new($file)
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
    [IO.File]::WriteAllBytes((Join-Path $dir 'SmbusI801.bin'), $out.ToArray())
} finally {
    foreach ($stream in @($out, $module, $bytes, $dll, $zip, $file)) {
        if ($null -ne $stream) { $stream.Dispose() }
    }
}
