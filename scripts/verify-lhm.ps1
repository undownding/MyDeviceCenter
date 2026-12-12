# Offline integrity check shared by the update and packaging commands.
param([string]$Directory = (Join-Path $PSScriptRoot '../vendor/LibreHardwareMonitor'))
$ErrorActionPreference = 'Stop'
$manifest = Get-Content -LiteralPath "$Directory/manifest.json" -Raw -Encoding utf8 | ConvertFrom-Json

function Test-LhmFiles($Subdir, $Entries, $Extension) {
    $files = @(Get-ChildItem -LiteralPath "$Directory/$Subdir" -Force)
    if (!$Entries -or !$files -or (Compare-Object @($Entries.name) @($files.Name) -CaseSensitive)) {
        throw "Unexpected file set in $Subdir."
    }
    foreach ($entry in $Entries) {
        if ($entry.name -notmatch '^[a-z0-9_.-]+$' -or [IO.Path]::GetExtension($entry.name) -ne $Extension) {
            throw "Invalid file name: $($entry.name)"
        }
        $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath "$Directory/$Subdir/$($entry.name)").Hash
        if ($entry.sha256 -cnotmatch '^[0-9a-f]{64}$' -or $hash -ne $entry.sha256) {
            throw "Invalid checksum: $($entry.name)"
        }
    }
}

Test-LhmFiles 'libs' $manifest.libraries '.dll'
Test-LhmFiles 'modules' $manifest.modules '.bin'
Write-Host "Verified LibreHardwareMonitor $($manifest.version) ($($manifest.libraries.Count) libraries, $($manifest.modules.Count) modules)."
