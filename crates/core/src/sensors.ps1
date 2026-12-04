# Embedded by mdc-core. Only the CPU and motherboard groups are enabled.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
try {
    $path = if ($env:MDC_SENSOR_ARCHIVE) { $env:MDC_SENSOR_ARCHIVE } else { 'target/LibreHardwareMonitor-0.9.6.zip' }
    if (!(Test-Path -LiteralPath $path)) {
        throw 'Run scripts/fetch-lhm.ps1 from the workspace root first.'
    }
    Add-Type -AssemblyName System.IO.Compression
    $file = [IO.File]::OpenRead((Resolve-Path -LiteralPath $path).Path)
    try {
        $hash = (Get-FileHash -Algorithm SHA256 -InputStream $file).Hash
        if ($hash -ne '086d9f1b5a99e643edc2cfaaac16051685b551e4c5ac0b32a57c58c0e529c001') {
            throw 'LibreHardwareMonitor ZIP SHA-256 mismatch.'
        }
        $file.Position = 0
        $zip = [IO.Compression.ZipArchive]::new($file)
        # Load the pinned .NET Framework assemblies from the same verified file.
        foreach ($name in @(
            'System.Runtime.CompilerServices.Unsafe', 'System.Numerics.Vectors',
            'System.Buffers', 'System.Memory', 'BlackSharp.Core', 'HidSharp',
            'RAMSPDToolkit-NDD', 'DiskInfoToolkit', 'LibreHardwareMonitorLib'
        )) {
            $stream = $zip.GetEntry($name + '.dll').Open()
            $data = [IO.MemoryStream]::new()
            try {
                $stream.CopyTo($data)
                [void][Reflection.Assembly]::Load($data.ToArray())
            } finally {
                $data.Dispose()
                $stream.Dispose()
            }
        }
    } finally {
        if ($zip) { $zip.Dispose() }
        $file.Dispose()
    }

    $principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
    $units = @{ Temperature = 'C'; Fan = 'RPM'; Voltage = 'V' }
    $computer = [LibreHardwareMonitor.Hardware.Computer]::new()
    $computer.IsCpuEnabled = $true
    $computer.IsMotherboardEnabled = $true
    function Read-Sample {
        $report = [ordered]@{
            elevated = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
            cpu_package_c = $null
            motherboard = ''
            channels = @()
        }
        foreach ($hardware in $computer.Hardware) {
            $hardware.Update()
            if ($hardware.HardwareType -eq 'Cpu') {
                foreach ($s in $hardware.Sensors) {
                    if ($s.SensorType -eq 'Temperature' -and $s.Name -eq 'CPU Package') {
                        $report.cpu_package_c = $s.Value
                    }
                }
            }
            if ($hardware.HardwareType -ne 'Motherboard') { continue }
            $report.motherboard = $hardware.Name
            foreach ($chip in $hardware.SubHardware) {
                $chip.Update()
                foreach ($s in $chip.Sensors) {
                    $unit = $units[$s.SensorType.ToString()]
                    if (!$unit -or $null -eq $s.Value) { continue }
                    $report.channels += [ordered]@{
                        chip = $chip.Name
                        id = $s.Identifier.ToString()
                        name = $s.Name
                        unit = $unit
                        value = $s.Value
                    }
                }
            }
        }
        return $report
    }
    function Test-InvalidBoardSample($sample) {
        # On this NCT6701D a failed read returns the full-scale 0xff Vcore
        # (255 * 8 mV) together with zero on every tachometer.
        $fans = @($sample.channels | Where-Object { $_.chip -eq 'Nuvoton NCT6701D' -and $_.unit -eq 'RPM' })
        if ($fans.Count -ne 7 -or ($fans | Where-Object { $_.value -ne 0 })) { return $false }
        $vcore = $sample.channels | Where-Object { $_.chip -eq 'Nuvoton NCT6701D' -and $_.name -eq 'Vcore' }
        return $null -ne $vcore -and [Math]::Abs($vcore.value - 2.04) -lt 0.001
    }
    try {
        $computer.Open()
        do {
            $sample = Read-Sample
            if (Test-InvalidBoardSample $sample) {
                $computer.IsMotherboardEnabled = $false
                $computer.IsMotherboardEnabled = $true
                $sample = Read-Sample
                if (Test-InvalidBoardSample $sample) {
                    $sample.channels = @($sample.channels | Where-Object { $_.chip -ne 'Nuvoton NCT6701D' })
                }
            }
            [Console]::WriteLine((ConvertTo-Json -InputObject $sample -Depth 4 -Compress))
        } while ($env:MDC_SENSOR_ARCHIVE -and [Console]::ReadLine() -eq 'next')
    } finally {
        $computer.Close()
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.GetBaseException().Message)
    exit 1
}
