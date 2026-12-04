$ErrorActionPreference = 'Stop'
$dir = Join-Path $PSScriptRoot '../target'
New-Item -ItemType Directory -Path $dir -Force | Out-Null
$file = Join-Path $dir 'LibreHardwareMonitor-0.9.6.zip'
$url = 'https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/releases/download/v0.9.6/LibreHardwareMonitor.zip'
Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $file
if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne '086d9f1b5a99e643edc2cfaaac16051685b551e4c5ac0b32a57c58c0e529c001') {
    throw 'LibreHardwareMonitor ZIP SHA-256 mismatch.'
}
& (Join-Path $PSScriptRoot 'prepare-smbus.ps1')
