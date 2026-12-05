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
    $computer = [LibreHardwareMonitor.Hardware.Computer]::new()
    $computer.IsCpuEnabled = $true
    $computer.IsMotherboardEnabled = $true
    $units = @{ Temperature = 'C'; Fan = 'RPM'; Voltage = 'V'; Clock = 'MHz'; Load = '%' }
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
    # The parent always overwrites this variable with its compiled-in catalog.
    $profiles = ConvertFrom-Json -InputObject $env:MDC_FAN_PROFILES
    function Get-FanProfile([string]$model) {
        foreach ($p in $profiles) {
            foreach ($alias in $p.models) {
                if ([string]::Equals($model.Trim(), $alias, [StringComparison]::OrdinalIgnoreCase)) { return $p }
            }
        }
    }
    function Read-Sample {
        $controls.Clear()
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
            $profile = Get-FanProfile $hardware.Name
            foreach ($chip in $hardware.SubHardware) {
                $chip.Update()
                foreach ($s in $chip.Sensors) {
                    if ($null -ne $profile -and $chip.Name -ceq $profile.chip -and
                        $s.SensorType -eq 'Control' -and $null -ne $s.Control) {
                        foreach ($slot in $profile.controls) {
                            $idx = [int]$slot
                            if ($profile.headers[$idx] -and $s.Identifier.ToString() -ceq "$($profile.device)/control/$idx") {
                                $controls[$idx] = $s.Control
                                $report.controls += $idx
                            }
                        }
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
        $p = Get-FanProfile $sample.motherboard
        if ($null -eq $p.failed_vcore) { return $false }
        $fans = @($sample.channels | Where-Object { $_.chip -ceq $p.chip -and $_.unit -eq 'RPM' })
        if ($fans.Count -ne $p.headers.Count -or ($fans | Where-Object { $_.value -ne 0 })) { return $false }
        $vcore = $sample.channels | Where-Object { $_.chip -ceq $p.chip -and $_.name -eq 'Vcore' }
        return $null -ne $vcore -and [Math]::Abs($vcore.value - $p.failed_vcore) -lt 0.001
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
                if ($null -ne $owned) { $owned.SetDefault(); $owned = $null }
                $computer.IsMotherboardEnabled = $false
                $computer.IsMotherboardEnabled = $true
                $sample = Read-Sample
                if (Test-InvalidBoardSample $sample) {
                    $badChip = (Get-FanProfile $sample.motherboard).chip
                    $sample.channels = @($sample.channels | Where-Object { $_.chip -cne $badChip })
                    $sample.controls = @()
                }
            }
            if ($null -ne $owned -and !$request.StartsWith("$ownedIndex,")) {
                $owned.SetDefault()
                $owned = $null
            }
            if ($request -ne '255,0' -and $request -match '^([0-9]{1,3}),([0-9]{1,3})$') {
                $index = [int]$Matches[1]
                $duty = [int]$Matches[2]
                $p = Get-FanProfile $sample.motherboard
                $rpm = @($sample.channels | Where-Object {
                    $_.chip -ceq $p.chip -and $_.unit -eq 'RPM' -and $_.id -ceq "$($p.device)/fan/$index"
                })
                $temp = $sample.cpu_package_c
                $control = $controls[$index]
                if (!$sample.elevated -or $null -eq $p -or $p.controls -notcontains $index -or
                    $sample.controls -notcontains $index -or $null -eq $control -or
                    $rpm.Count -ne 1 -or $rpm[0].value -le 0 -or
                    $null -eq $temp -or !($temp -gt 0 -and $temp -lt 120) -or
                    $duty -lt 0 -or $duty -gt 100 -or $control.MaxSoftwareValue -lt 100) {
                    if ($null -ne $owned) { $owned.SetDefault(); $owned = $null }
                    $sample.control_error = 'Fan feedback or control unavailable'
                } else {
                    $duty = [Math]::Max([double]$duty, [double]$control.MinSoftwareValue)
                    if ($temp -ge 85) { $duty = 100 } elseif ($temp -ge 75) { $duty = [Math]::Max(75.0, $duty) }
                    $ownedIndex = $index
                    $owned = $control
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
        } while ($request -and $request -match '^(255,0|[0-9]{1,3},[0-9]{1,3})$')
    } finally {
        try { if ($null -ne $owned) { $owned.SetDefault() } }
        finally { $computer.Close() }
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.GetBaseException().Message)
    exit 1
}
