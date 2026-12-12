# Embedded by mdc-core. Only motherboard controls are eligible for fan requests.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
try {
    $dir = if ($env:MDC_SENSOR_LIBS) { $env:MDC_SENSOR_LIBS } else { 'vendor/LibreHardwareMonitor/libs' }
    if (!(Test-Path -LiteralPath $dir -PathType Container)) {
        throw 'Missing LibreHardwareMonitor libraries. Run from the workspace root or repair the installation.'
    }
    # The host embeds the ordered manifest. Hash and load the exact same bytes.
    $dir = (Resolve-Path -LiteralPath $dir).ProviderPath
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $manifest = ConvertFrom-Json -InputObject $env:MDC_SENSOR_MANIFEST
        foreach ($entry in $manifest.libraries) {
            $name = $entry.name
            $data = [IO.File]::ReadAllBytes([IO.Path]::Combine($dir, $name))
            if ([BitConverter]::ToString($sha.ComputeHash($data)).Replace('-', '') -ne $entry.sha256) {
                throw ('LibreHardwareMonitor SHA-256 mismatch: ' + $name)
            }
            [void][Reflection.Assembly]::Load($data)
        }
    } finally {
        $sha.Dispose()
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
            fan_pwms = @()
            applied = $null
            applied_fans = @()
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
                    if ($s.SensorType -eq 'Temperature' -and
                        $s.Name -in 'CPU Package','Core (Tctl/Tdie)','Core (Tctl)','Core (Tdie)') {
                        # LHM reports Zen control/die temperatures separately on offset CPUs.
                        # Use the hottest valid package/control reading, never individual CCDs.
                        if ($s.Value -gt 0 -and $s.Value -lt 120 -and
                            ($null -eq $report.cpu_package_c -or $s.Value -gt $report.cpu_package_c)) {
                            $report.cpu_package_c = $s.Value
                        }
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
                    if ($null -ne $profile -and $chip.Name -ceq $profile.chip -and $s.SensorType -eq 'Control') {
                        $sid = $s.Identifier.ToString()
                        $prefix = "$($profile.device)/control/"
                        if ($sid.StartsWith($prefix, [StringComparison]::Ordinal)) {
                            $suffix = $sid.Substring($prefix.Length)
                            if ($suffix -match '^(0|[1-9][0-9]*)$') {
                                $idx = [int]$suffix
                                if ($idx -lt $profile.headers.Count -and
                                    (!$profile.named -or $s.Name -eq $profile.headers[$idx])) {
                                    $val = $s.Value
                                    if ($null -ne $val -and ![float]::IsNaN($val) -and ![float]::IsInfinity($val)) {
                                        $report.fan_pwms += ,@($idx, [double]$val)
                                    }
                                    if ($null -ne $s.Control -and $profile.headers[$idx] -and $profile.controls -contains $idx) {
                                        # An ambiguous endpoint is never eligible for a write.
                                        if ($controls.ContainsKey($idx)) {
                                            $controls[$idx] = $null
                                            $report.controls = @($report.controls | Where-Object { $_ -ne $idx })
                                        } else {
                                            $controls[$idx] = $s.Control
                                            $report.controls += $idx
                                        }
                                    }
                                }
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
    function Reset-OwnedControls($owned) {
        foreach ($c in @($owned.Values)) {
            try { $c.SetDefault() } catch { }
        }
        $owned.Clear()
    }
    $controls = @{}
    $owned = @{}
    $request = '255,0'
    $reader = [IO.StreamReader]::new([Console]::OpenStandardInput())
    try {
        $computer.Open()
        try { $computer.IsGpuEnabled = $true } catch { }
        try { $computer.IsMemoryEnabled = $true } catch { }
        do {
            $sample = Read-Sample
            if (Test-InvalidBoardSample $sample) {
                Reset-OwnedControls $owned
                $computer.IsMotherboardEnabled = $false
                $computer.IsMotherboardEnabled = $true
                $sample = Read-Sample
                if (Test-InvalidBoardSample $sample) {
                    $badChip = (Get-FanProfile $sample.motherboard).chip
                    $sample.channels = @($sample.channels | Where-Object { $_.chip -cne $badChip })
                    $sample.controls = @()
                    $sample.fan_pwms = @()
                }
            }
            $desired = @{}
            if ($request -ne '255,0') {
                foreach ($part in ($request -split ';')) {
                    if ($part -match '^([0-9]{1,3}),([0-9]{1,3})$') {
                        $desired[[int]$Matches[1]] = [int]$Matches[2]
                    }
                }
            }
            foreach ($k in @($owned.Keys)) {
                if (!$desired.ContainsKey($k)) {
                    try { $owned[$k].SetDefault() } catch { }
                    $owned.Remove($k)
                }
            }
            if ($desired.Count -gt 0) {
                $p = Get-FanProfile $sample.motherboard
                $temp = $sample.cpu_package_c
                foreach ($index in (@($desired.Keys) | Sort-Object)) {
                    $duty = [int]$desired[$index]
                    $rpm = @($sample.channels | Where-Object {
                        $_.chip -ceq $p.chip -and $_.unit -eq 'RPM' -and $_.id -ceq "$($p.device)/fan/$index"
                    })
                    $control = $controls[$index]
                    if (!$sample.elevated -or $null -eq $p -or $p.controls -notcontains $index -or
                        $sample.controls -notcontains $index -or $null -eq $control -or
                        $rpm.Count -ne 1 -or $rpm[0].value -le 0 -or
                        ($p.named -and $rpm[0].name -ne $p.headers[$index]) -or
                        $null -eq $temp -or !($temp -gt 0 -and $temp -lt 120) -or
                        $duty -lt 0 -or $duty -gt 100 -or $control.MaxSoftwareValue -lt 100) {
                        if ($owned.ContainsKey($index)) {
                            try { $owned[$index].SetDefault() } catch { }
                            $owned.Remove($index)
                        }
                        $sample.control_error = 'Fan feedback or control unavailable'
                    } else {
                        $duty = [Math]::Max([double]$duty, [double]$control.MinSoftwareValue)
                        if ($temp -ge 85) { $duty = 100 } elseif ($temp -ge 75) { $duty = [Math]::Max(75.0, $duty) }
                        $owned[$index] = $control
                        $control.SetSoftware([single]$duty)
                        $sample.applied_fans += ,@($index, [int]$duty)
                    }
                }
                if ($sample.applied_fans.Count -gt 0) {
                    $sample.applied = $sample.applied_fans[0]
                }
            }
            [Console]::WriteLine((ConvertTo-Json -InputObject $sample -Depth 5 -Compress))
            if (!$env:MDC_SENSOR_LIBS) { break }
            # Stop driving the channels if the host stops sending its heartbeat.
            $next = $reader.ReadLineAsync()
            if (!$next.Wait(6000)) { break }
            $request = $next.Result
        } while ($request -and $request -match '^(255,0|[0-9]{1,3},[0-9]{1,3}(;[0-9]{1,3},[0-9]{1,3})*)$')
    } finally {
        try { Reset-OwnedControls $owned }
        finally { $computer.Close() }
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.GetBaseException().Message)
    exit 1
}
