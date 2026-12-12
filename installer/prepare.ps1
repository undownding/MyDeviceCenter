# Run from Setup's private temp directory with 64-bit Windows PowerShell.
param([Parameter(Mandatory)][string]$InstallDir)
$ErrorActionPreference = 'Stop'

# LocalSystem must never start a file that another user can replace.
function Assert-ProtectedPath([IO.FileSystemInfo]$Item, [bool]$ParentOnly) {
    if ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Link: $Item" }
    $trusted = @('S-1-5-18', 'S-1-5-32-544', # SYSTEM, Administrators, TrustedInstaller
        'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')
    $acl = $Item.GetAccessControl()
    $sid = [Security.Principal.SecurityIdentifier]
    if ($acl.GetOwner($sid).Value -notin $trusted) { throw "Untrusted owner: $Item" }
    $deny = [Security.AccessControl.FileSystemRights]'DeleteSubdirectoriesAndFiles,ChangePermissions,TakeOwnership'
    if ($Item -is [IO.FileInfo] -or $Item.Parent) { $deny = $deny -bor [Security.AccessControl.FileSystemRights]::Delete }
    if (!$ParentOnly) { $deny = $deny -bor [Security.AccessControl.FileSystemRights]::Write }
    foreach ($rule in $acl.GetAccessRules($true, $true, $sid)) {
        if ($rule.AccessControlType -ne 'Allow' -or $rule.IdentityReference.Value -in $trusted) { continue }
        if ($rule.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly) { continue }
        if ($rule.FileSystemRights -band $deny) { throw "Unsafe permissions: $Item" }
    }
}

if ($InstallDir -notmatch '^[a-z]:\\' -or $InstallDir.Contains('%')) { exit 20 }
$dir = [IO.DirectoryInfo]::new($InstallDir)
$drive = [IO.DriveInfo]::new($dir.Root.FullName)
if (!$dir.Parent -or $drive.DriveType -ne 'Fixed' -or $drive.DriveFormat -ne 'NTFS') { exit 20 }
$previous = [Microsoft.Win32.Registry]::GetValue('HKEY_LOCAL_MACHINE\Software\MyDeviceCenter', 'InstallDir', '')
if ($previous -and $previous -ne $dir.FullName) { exit 21 }

# Check existing ancestors before creating anything, including DELETE_CHILD.
for ($parent = $dir.Parent; $parent; $parent = $parent.Parent) {
    if ($parent.Exists) { Assert-ProtectedPath $parent $true }
}
if (!$dir.Exists) {
    $acl = [Security.AccessControl.DirectorySecurity]::new()
    $acl.SetSecurityDescriptorSddlForm('O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)')
    [void][IO.Directory]::CreateDirectory($dir.FullName, $acl)
    $dir.Refresh()
    for ($parent = $dir.Parent; $parent; $parent = $parent.Parent) {
        Assert-ProtectedPath $parent $true
    }
}
Assert-ProtectedPath $dir $false
foreach ($child in $dir.EnumerateFileSystemInfos()) {
    if (!$previous) { exit 22 }
    Assert-ProtectedPath $child $false
    if ($child.Name -in 'libs','modules','licenses' -and $child -is [IO.DirectoryInfo]) {
        foreach ($file in $child.EnumerateFileSystemInfos()) { Assert-ProtectedPath $file $false }
    }
}

# Return the pre-upgrade state. Do not take over an unrelated service.
$key = 'HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Services\MyDeviceCenter'
$image = [Microsoft.Win32.Registry]::GetValue($key, 'ImagePath', '')
if (!$image) { exit 0 }
$exe = [IO.Path]::Combine($dir.FullName, 'mdc-desktop.exe')
$legacy = [IO.Path]::Combine($env:ProgramFiles, 'MyDeviceCenter Service')
if ($image.StartsWith('"' + $legacy + '\', [StringComparison]::OrdinalIgnoreCase) -and [IO.Directory]::Exists($legacy)) {
    Assert-ProtectedPath ([IO.DirectoryInfo]::new($legacy)) $false
}
if ($image -notin @("""$exe"" --service", "$exe --service",
    """$legacy\mdc-desktop.exe"" --service", """$legacy\mdc-service.exe""", """$legacy\mdc-service.exe"" --service")) {
    exit 23
}
$service = Get-Service -Name MyDeviceCenter
if ($service.Status -eq 'Stopped') { exit 10 }
if ($service.Status -ne 'Running') { exit 24 }
$service.Stop()
$service.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(25))
exit 11
