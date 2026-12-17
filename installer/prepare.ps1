# Run from Setup's private temp directory with 64-bit Windows PowerShell.
param([Parameter(Mandatory)][string]$InstallDir)
$ErrorActionPreference = 'Stop'

$trustedSids = @('S-1-5-18', 'S-1-5-32-544', # SYSTEM, Administrators, TrustedInstaller
    'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')

function Assert-TrustedOwner([IO.FileSystemInfo]$Item) {
    if ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Link: $Item" }
    $acl = $Item.GetAccessControl()
    $sid = [Security.Principal.SecurityIdentifier]
    if ($acl.GetOwner($sid).Value -notin $trustedSids) { throw "Untrusted owner: $Item" }
}

function Test-OrphanedAccountSid([Security.Principal.SecurityIdentifier]$Identity) {
    if (!$Identity.Value.StartsWith('S-1-5-21-', [StringComparison]::OrdinalIgnoreCase)) { return $false }
    try {
        [void]$Identity.Translate([Security.Principal.NTAccount])
        return $false
    } catch [Security.Principal.IdentityNotMappedException] {
        return $true
    }
}

# LocalSystem must never start a file that another user can replace.
function Assert-ProtectedPath([IO.FileSystemInfo]$Item, [bool]$ParentOnly, [bool]$RequireProtected = $false) {
    if ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Link: $Item" }
    $acl = $Item.GetAccessControl()
    $sid = [Security.Principal.SecurityIdentifier]
    if ($acl.GetOwner($sid).Value -notin $trustedSids) { throw "Untrusted owner: $Item" }
    if ($RequireProtected -and !$acl.AreAccessRulesProtected) { throw "Inherited ACL: $Item" }
    $deny = [Security.AccessControl.FileSystemRights]'DeleteSubdirectoriesAndFiles,ChangePermissions,TakeOwnership'
    if ($Item -is [IO.FileInfo] -or $Item.Parent) { $deny = $deny -bor [Security.AccessControl.FileSystemRights]::Delete }
    if (!$ParentOnly) { $deny = $deny -bor [Security.AccessControl.FileSystemRights]::Write }
    foreach ($rule in $acl.GetAccessRules($true, $true, $sid)) {
        if ($rule.AccessControlType -ne 'Allow' -or $rule.IdentityReference.Value -in $trustedSids) { continue }
        if ($rule.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly) { continue }
        if ($ParentOnly -and (Test-OrphanedAccountSid $rule.IdentityReference)) { continue }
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
$dirSddl = 'O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)'
$fileSddl = 'O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;BU)'
$configFiles = @('fans.json', 'lighting.json', 'cherry-keyboard.json', 'logitech-keyboard.json')
if (!$dir.Exists) {
    $acl = [Security.AccessControl.DirectorySecurity]::new()
    $acl.SetSecurityDescriptorSddlForm($dirSddl)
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

# Validate the machine config directory (%ProgramData%\MyDeviceCenter) before stopping the service.
$programData = [Environment]::GetFolderPath('CommonApplicationData')
if (!$programData) { exit 25 }
$configPath = [IO.Path]::Combine($programData, 'MyDeviceCenter')
$configDir = [IO.DirectoryInfo]::new($configPath)
for ($parent = $configDir.Parent; $parent; $parent = $parent.Parent) {
    if ($parent.Exists) {
        try { Assert-ProtectedPath $parent $true } catch { exit 25 }
    }
}
if ([IO.File]::Exists($configPath)) { exit 25 }
if ($configDir.Exists) {
    try { Assert-TrustedOwner $configDir } catch { exit 25 }
    foreach ($name in $configFiles) {
        $fp = [IO.Path]::Combine($configDir.FullName, $name)
        if ([IO.Directory]::Exists($fp)) { exit 25 }
        if ([IO.File]::Exists($fp)) {
            $fi = [IO.FileInfo]::new($fp)
            try { Assert-TrustedOwner $fi } catch { exit 25 }
        }
    }
    foreach ($entry in $configDir.EnumerateFileSystemInfos('*.tmp')) {
        if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) { exit 25 }
    }
}

function Protect-ConfigDir([IO.DirectoryInfo]$Target) {
    if (!$Target.Exists) {
        $acl = [Security.AccessControl.DirectorySecurity]::new()
        $acl.SetSecurityDescriptorSddlForm($dirSddl)
        [void][IO.Directory]::CreateDirectory($Target.FullName, $acl)
        $Target.Refresh()
    } else {
        $Target.Refresh()
        Assert-TrustedOwner $Target
        foreach ($entry in $Target.EnumerateFileSystemInfos('*.tmp')) {
            if ($entry -is [IO.FileInfo] -and -not ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                $entry.Delete()
            }
        }
        $acl = [Security.AccessControl.DirectorySecurity]::new()
        $acl.SetSecurityDescriptorSddlForm($dirSddl)
        $Target.SetAccessControl($acl)
        foreach ($name in $configFiles) {
            $fp = [IO.Path]::Combine($Target.FullName, $name)
            if ([IO.File]::Exists($fp)) {
                $fi = [IO.FileInfo]::new($fp)
                Assert-TrustedOwner $fi
                $facl = [Security.AccessControl.FileSecurity]::new()
                $facl.SetSecurityDescriptorSddlForm($fileSddl)
                $fi.SetAccessControl($facl)
                Assert-ProtectedPath $fi $false $true
            }
        }
    }
    Assert-ProtectedPath $Target $false $true
}

# Return the pre-upgrade state. Do not take over an unrelated service.
$key = 'HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Services\MyDeviceCenter'
$image = [Microsoft.Win32.Registry]::GetValue($key, 'ImagePath', '')
$exitCode = 0
if ($image) {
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
    if ($service.Status -eq 'Stopped') {
        $exitCode = 10
    } elseif ($service.Status -ne 'Running') {
        exit 24
    } else {
        $service.Stop()
        $service.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(25))
        $exitCode = 11
    }
}

# Harden %ProgramData%\MyDeviceCenter after the old service is stopped and before the new service starts.
try {
    Protect-ConfigDir $configDir
} catch {
    if ($exitCode -eq 11) {
        try { Start-Service -Name MyDeviceCenter } catch { }
    }
    exit 25
}
exit $exitCode
