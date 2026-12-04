# Embedded by mdc-core. Only motherboard controls are eligible for fan requests.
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
    $units = @{ Temperature = 'C'; Fan = 'RPM'; Voltage = 'V'; Clock = 'MHz'; Load = '%' }
    $computer = [LibreHardwareMonitor.Hardware.Computer]::new()
    $computer.IsCpuEnabled = $true
    $computer.IsMotherboardEnabled = $true
    function Add-Channel($report, $chip, $sensor, $name = $sensor.Name) {
        $unit = $units[$sensor.SensorType.ToString()]
        $value = $sensor.Value
        if (!$unit -or $null -eq $value -or [float]::IsNaN($value) -or [float]::IsInfinity($value)) { return }
        $report.channels += [ordered]@{
            chip = $chip.Name
            id = $sensor.Identifier.ToString()
            name = $name
            unit = $unit
            value = $value
        }
    }
    function Read-Sample {
        $report = [ordered]@{
            elevated = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
            cpu_package_c = $null
            motherboard = ''
            channels = @()
            controls = @()
            applied = $null
            control_error = $null
        }
        $dimm = 0
        foreach ($hardware in $computer.Hardware) {
            if ($hardware.HardwareType -like 'Gpu*' -or $hardware.HardwareType -eq 'Memory') {
                # Optional adapters and DIMMs may disappear independently of the board.
                try { $hardware.Update() } catch { continue }
                if ($hardware.HardwareType -eq 'Memory') {
                    foreach ($s in $hardware.Sensors) {
                        if ($s.SensorType -eq 'Temperature') {
                            $dimm++
                            Add-Channel $report $hardware $s "DRAM #$dimm"
                        }
                    }
                } else {
                    foreach ($s in $hardware.Sensors) {
                        if ($s.SensorType -in 'Clock','Temperature','Fan','Voltage' -or
                            ($s.SensorType -eq 'Load' -and $s.Name -in 'GPU Core','D3D 3D')) {
                            Add-Channel $report $hardware $s
                        }
                    }
                }
                continue
            }
            $hardware.Update()
            if ($hardware.HardwareType -eq 'Cpu') {
                foreach ($s in $hardware.Sensors) {
                    if ($s.SensorType -eq 'Temperature' -and $s.Name -eq 'CPU Package') {
                        $report.cpu_package_c = $s.Value
                    } elseif ($s.SensorType -in 'Clock','Voltage' -or
                              ($s.SensorType -eq 'Temperature' -and $s.Name -in 'Core Average','CPU Core')) {
                        Add-Channel $report $hardware $s
                    }
                }
            }
            if ($hardware.HardwareType -ne 'Motherboard') { continue }
            $report.motherboard = $hardware.Name
            foreach ($chip in $hardware.SubHardware) {
                $chip.Update()
                foreach ($s in $chip.Sensors) {
                    # Only the five independent control banks in the TX firmware.
                    # No header is listed for channel 4. Channel 5 (CPU_OPT) is RPM-only.
                    if ($hardware.Name -match '^(ASUS )?TX GAMING B860M WIFI$' -and
                        $chip.Name -eq 'Nuvoton NCT6701D' -and $s.SensorType -eq 'Control' -and
                        $null -ne $s.Control -and $s.Identifier.ToString() -match '^/lpc/nct6701d/0/control/([0-3]|6)$') {
                        $idx = [int]$Matches[1]
                        $controls[$idx] = $s.Control
                        $report.controls += $idx
                    }
                    if ($s.SensorType -in 'Temperature','Fan','Voltage','Clock') {
                        Add-Channel $report $chip $s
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
    $controls = @{}
    $owned = $null
    $request = '255,0'
    $reader = [IO.StreamReader]::new([Console]::OpenStandardInput())
    try {
        $computer.Open()
        try { $computer.IsGpuEnabled = $true } catch { }
        try { $computer.IsMemoryEnabled = $true } catch { }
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
            if ($null -ne $owned -and !$request.StartsWith("$owned,")) {
                $controls[$owned].SetDefault()
                $owned = $null
            }
            if ($request -match '^([0-6]),([0-9]{2,3})$') {
                $index = [int]$Matches[1]
                $duty = [int]$Matches[2]
                $rpm = @($sample.channels | Where-Object { $_.id -eq "/lpc/nct6701d/0/fan/$index" -and $_.value -gt 0 })
                $temp = $sample.cpu_package_c
                $control = $controls[$index]
                if (!$sample.elevated -or $sample.controls -notcontains $index -or $rpm.Count -ne 1 -or
                    $null -eq $temp -or !($temp -gt 0 -and $temp -lt 120) -or
                    $duty -lt 40 -or $duty -gt 100 -or $control.MaxSoftwareValue -lt 100) {
                    if ($null -ne $owned) { $controls[$owned].SetDefault(); $owned = $null }
                    $sample.control_error = 'Fan feedback or control unavailable'
                } else {
                    $duty = [Math]::Max([double]$duty, [double]$control.MinSoftwareValue)
                    if ($temp -ge 85) { $duty = 100 } elseif ($temp -ge 75) { $duty = [Math]::Max(75.0, $duty) }
                    $owned = $index
                    $control.SetSoftware([single]$duty)
                    $sample.applied = @($index, [int]$duty)
                }
            }
            [Console]::WriteLine((ConvertTo-Json -InputObject $sample -Depth 5 -Compress))
            if (!$env:MDC_SENSOR_ARCHIVE) { break }
            # Stop driving the channel if the host stops sending its heartbeat.
            $next = $reader.ReadLineAsync()
            if (!$next.Wait(6000)) { break }
            $request = $next.Result
        } while ($request -and $request -match '^(255,0|[0-6],[0-9]{2,3})$')
    } finally {
        try { if ($null -ne $owned) { $controls[$owned].SetDefault() } }
        finally { $computer.Close() }
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.GetBaseException().Message)
    exit 1
}
