# Loaded only on an explicit Apply. Use the vendor COM SDK, never raw HID reports.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$sdk = $null
$owned = $false
try {
    $mask = [int][Console]::ReadLine()
    if ($mask -lt 1 -or $mask -gt 15) { throw 'Invalid device selection' }
    $sdk = New-Object -ComObject 'aura.sdk.1'
    $sdk.SwitchMode()
    $owned = $true
    $devices = $sdk.Enumerate(0)
    $targets = @()
    $found = 0
    for ($i = 0; $i -lt $devices.Count; $i++) {
        $dev = $devices.Item($i)
        $bit = switch ([int]$dev.Type) {
            65536 { 1 }
            458752 { 2 }
            69632 { 4 }
            524288 { if ($dev.Name -match 'CHERRY.*MX\s*1\.1.*TKL') { 8 } else { 0 } }
            default { 0 }
        }
        if (($mask -band $bit) -eq 0) { continue }
        $lights = $dev.Lights
        if ($lights.Count -lt 1) { continue }
        $leds = @()
        for ($j = 0; $j -lt $lights.Count; $j++) { $leds += $lights.Item($j) }
        $targets += [pscustomobject]@{ Device = $dev; Leds = $leds }
        $found = $found -bor $bit
    }
    if (!$found) { throw 'No selected device exposed by Aura SDK' }
    $first = $true
    while ($null -ne ($line = [Console]::ReadLine())) {
        $colors = $line.Split(',')
        if ($colors.Count -ne 32) { throw 'Invalid light frame' }
        foreach ($target in $targets) {
            for ($j = 0; $j -lt $target.Leds.Count; $j++) {
                $index = [Math]::Floor($j * 32 / $target.Leds.Count)
                $target.Leds[$j].Color = [uint32]$colors[$index]
            }
            $target.Device.Apply()
        }
        if ($first) { [Console]::WriteLine("MDC:OK:$found"); $first = $false }
    }
} catch {
    [Console]::WriteLine("MDC:ERR:" + $_.Exception.GetBaseException().Message)
    exit 1
} finally {
    if ($owned) { $sdk.ReleaseControl(0) }
}
