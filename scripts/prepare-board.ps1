# Optional local artwork for the design preview. Do not redistribute this asset.
[CmdletBinding()]
param([string]$InstallLocation)

$ErrorActionPreference = 'Stop'
if (!$InstallLocation) {
    $package = Get-AppxPackage -Name 'B9ECED6F.ArmouryCrate' |
        Sort-Object Version -Descending | Select-Object -First 1
    if (!$package) {
        throw 'Armoury Crate was not found. The preview will use the built-in SVG.'
    }
    $InstallLocation = $package.InstallLocation
}

$source = Join-Path $InstallLocation 'ArmouryCrate.Console.Uwp.CommonControl\Assets\ROG\06_Devices\ac_device default_img_motherboard.png'
if (!(Test-Path -LiteralPath $source -PathType Leaf) -or (Get-Item -LiteralPath $source).Length -eq 0) {
    throw "No readable motherboard artwork at $source"
}
$assets = Join-Path $PSScriptRoot '../design/assets'
New-Item -Path $assets -ItemType Directory -Force | Out-Null
$destination = Join-Path $assets 'board.png'
Copy-Item -LiteralPath $source -Destination $destination
if ((Get-FileHash -LiteralPath $source).Hash -ne (Get-FileHash -LiteralPath $destination).Hash) {
    throw 'The copied PNG does not match the source.'
}
Get-Item -LiteralPath $destination | Select-Object FullName, Length
