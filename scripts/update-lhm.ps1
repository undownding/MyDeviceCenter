# Update a source checkout. Builds and installed applications never call this.
[CmdletBinding(DefaultParameterSetName='Pinned')]
param(
    [Parameter(Mandatory, ParameterSetName='Version')]
    [ValidatePattern('^v?\d+\.\d+\.\d+$')][string]$Version,
    [Parameter(Mandatory, ParameterSetName='Latest')][switch]$Latest,
    [Parameter(ParameterSetName='Version')]
    [ValidatePattern('^[0-9a-fA-F]{64}$')][string]$Sha256,
    [Parameter(ParameterSetName='Pinned')][switch]$Offline,
    [switch]$Check
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = Split-Path -Parent $PSScriptRoot
$vendor = Join-Path $root 'vendor/LibreHardwareMonitor'
$target = Join-Path $root 'target'
$manifest = Get-Content -LiteralPath "$vendor/manifest.json" -Raw -Encoding utf8 | ConvertFrom-Json
$release = $null
$repo = $manifest.repository
$asset = $manifest.asset
if ($repo -notmatch '^[\w.-]+/[\w.-]+$' -or $asset -notmatch '^[\w.-]+\.zip$') { throw 'Invalid release source' }

function Get-LhmRelease([string]$Selector) {
    $path = "repos/$repo/releases/$Selector"
    # Use an existing gh login when available, otherwise use the public API.
    if (Get-Command gh.exe -ErrorAction SilentlyContinue) {
        try {
            $json = gh.exe api $path 2>$null
            if ($LASTEXITCODE -eq 0) { return ($json -join [Environment]::NewLine | ConvertFrom-Json) }
        } catch { Write-Verbose 'GitHub CLI unavailable. Trying the public API.' }
    }
    Invoke-RestMethod -Uri "https://api.github.com/$path" -Headers @{'User-Agent'='MyDeviceCenter'} -TimeoutSec 30
}

function Get-LhmHash([string]$Path) {
    (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Write-LhmManifest($Data) {
    $json = $Data | ConvertTo-Json -Depth 8
    [IO.File]::WriteAllText("$stage/manifest.json", $json.TrimEnd() + [Environment]::NewLine, [Text.UTF8Encoding]::new($false))
}

if ($Latest) {
    $release = Get-LhmRelease 'latest'
    if ($release.draft -or $release.prerelease -or $release.tag_name -notmatch '^v(\d+\.\d+\.\d+)$') {
        throw 'Expected a stable vMAJOR.MINOR.PATCH release.'
    }
    $Version = $Matches[1]
} elseif ($Version) {
    $Version = $Version -replace '^v',''
    if (!$Sha256) { $release = Get-LhmRelease "tags/v$Version" }
} else {
    $Version = $manifest.version
}
if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw 'Invalid version' }
if ($release) {
    $assets = @($release.assets | Where-Object { $_.name -ceq $asset })
    if ($assets.Count -ne 1) { throw "Expected exactly one $asset in v$Version." }
    if ($assets[0].digest -match '^sha256:([a-f0-9]{64})$') { $Sha256 = $Matches[1] }
}
$restore = $Version -eq $manifest.version
if ($restore) {
    if ($Sha256 -and $Sha256 -ne $manifest.sha256) { throw 'The published digest changed for the pinned version.' }
    $Sha256 = $manifest.sha256
}
if ($Sha256 -notmatch '^[a-f0-9]{64}$') {
    throw "No published SHA-256. Verify the release independently and use -Version $Version -Sha256 <digest>."
}
Write-Host "LibreHardwareMonitor $($manifest.version) -> $Version"
$archive = Join-Path $target "LibreHardwareMonitor-$Version.zip"
if ($Offline -and !(Test-Path -LiteralPath $archive -PathType Leaf)) { throw "Missing archive: $archive" }

# All writes go to a private staging tree until verification succeeds.
$work = Join-Path $target ('lhm-' + [guid]::NewGuid().ToString('N'))
$stage = Join-Path $work 'candidate'
$backup = Join-Path $work 'previous'
New-Item -ItemType Directory -Path "$stage/libs","$stage/modules" -Force | Out-Null
try {
    if (!$Offline -and (!(Test-Path -LiteralPath $archive -PathType Leaf) -or (Get-LhmHash $archive) -ne $Sha256)) {
        $url = "https://github.com/$repo/releases/download/v$Version/$asset"
        Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile "$work/download.zip" -TimeoutSec 120
        if ((Get-LhmHash "$work/download.zip") -ne $Sha256) { throw 'Release download SHA-256 mismatch.' }
        Copy-Item -LiteralPath "$work/download.zip" -Destination $archive -Force
        Remove-Item -LiteralPath "$work/download.zip"
    }

    $oldVersion = $manifest.version
    $oldFiles = @($manifest.libraries) + @($manifest.modules)
    $manifest.version = $Version
    $manifest.sha256 = $Sha256.ToLowerInvariant()
    Write-LhmManifest $manifest
    $shell = Join-Path $env:SystemRoot 'System32/WindowsPowerShell/v1.0/powershell.exe'
    & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PSScriptRoot/expand-lhm.ps1" -Archive $archive -Directory $stage
    if ($LASTEXITCODE -ne 0) { throw 'Dependency extraction or assembly load test failed.' }
    $inspection = Get-Content -LiteralPath "$work/inspection.json" -Raw -Encoding utf8 | ConvertFrom-Json
    $names = $inspection.names
    foreach ($message in $inspection.warnings) { Write-Warning "Optional type load failure in $message" }

    if ($restore) {
        # Restoration must never bless changed files by regenerating their pins.
        if (($names -join ',') -cne ($manifest.libraries.name -join ',')) { throw 'Pinned assembly order changed.' }
        Copy-Item -LiteralPath "$vendor/manifest.json" -Destination "$stage/manifest.json" -Force
    } else {
        $manifest.libraries = @(foreach ($name in $names) {
            [ordered]@{name=$name; sha256=(Get-LhmHash "$stage/libs/$name")}
        })
        $manifest.modules = @(foreach ($module in $manifest.modules) {
            [ordered]@{name=$module.name; resource=$module.resource; sha256=(Get-LhmHash "$stage/modules/$($module.name)")}
        })
        Write-LhmManifest $manifest
    }
    & "$PSScriptRoot/verify-lhm.ps1" -Directory $stage

    $newFiles = @($manifest.libraries) + @($manifest.modules)
    foreach ($item in $newFiles) {
        $old = $oldFiles | Where-Object { $_.name -eq $item.name }
        if (!$old) { Write-Host "Added   $($item.name)" }
        elseif ($old.sha256 -ne $item.sha256) { Write-Host "Changed $($item.name)  $($old.sha256) -> $($item.sha256)" }
    }
    foreach ($item in $oldFiles) {
        if ($item.name -notin $newFiles.name) { Write-Host "Removed $($item.name)" }
    }
    Copy-Item -LiteralPath "$vendor/licenses" -Destination "$stage/licenses" -Recurse
    if (!$restore) {
        $notice = "$stage/licenses/NOTICE.txt"
        $text = [IO.File]::ReadAllText($notice).Replace($oldVersion, $Version)
        [IO.File]::WriteAllText($notice, $text, [Text.UTF8Encoding]::new($false))
        foreach ($pair in @{'LICENSE'='MPL-2.0.txt'; 'THIRD-PARTY-NOTICES.txt'='LHM-third-party.txt'}.GetEnumerator()) {
            $url = "https://raw.githubusercontent.com/$repo/v$Version/$($pair.Key)"
            Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile "$stage/licenses/$($pair.Value)" -TimeoutSec 30
        }
        Write-Warning 'Review third-party versions and licenses, module changes and hardware compatibility before merging.'
    }
    if ($Check) { Write-Host 'Preview only. The vendor directory was not changed.'; return }
    if ($restore) {
        try {
            & "$PSScriptRoot/verify-lhm.ps1" -Directory $vendor
            Write-Host 'Already up to date.'
            return
        } catch { Write-Host "Restoring pinned files. $($_.Exception.Message)" }
    }

    # Directory renames keep the previous checkout intact if promotion fails.
    [IO.Directory]::Move($vendor, $backup)
    try { [IO.Directory]::Move($stage, $vendor) }
    catch {
        [IO.Directory]::Move($backup, $vendor)
        throw
    }
    Write-Host "Updated $vendor. Previous directory: $backup"
} finally {
    # Keep backups for recovery. Clean only this invocation's temporary files.
    if (!(Test-Path -LiteralPath $backup)) {
        $resolved = (Resolve-Path -LiteralPath $work).ProviderPath
        if ((Split-Path -Parent $resolved) -eq $target -and (Split-Path -Leaf $resolved) -match '^lhm-[0-9a-f]{32}$') {
            Remove-Item -LiteralPath $resolved -Force -Recurse
        }
    }
}
