# Compatibility entry point for restoring the exact checked-in version.
param([switch]$Offline)
& "$PSScriptRoot/update-lhm.ps1" -Offline:$Offline
