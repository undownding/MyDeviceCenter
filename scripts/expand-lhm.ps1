# Private update worker. Use a fresh Windows PowerShell 5.1 process to match
# the collector's .NET Framework and avoid assemblies cached by the caller.
param(
    [Parameter(Mandatory)][string]$Archive,
    [Parameter(Mandatory)][string]$Directory
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
$lock = Get-Content -LiteralPath "$Directory/manifest.json" -Raw -Encoding utf8 | ConvertFrom-Json
$framework = [Runtime.InteropServices.RuntimeEnvironment]::GetRuntimeDirectory()
$visiting = @{}
$loaded = @{}
$order = [Collections.Generic.List[string]]::new()

function Import-LhmLibrary([string]$Name) {
    if ($loaded.ContainsKey($Name)) { return }
    if ($Name -notmatch '^[a-z0-9_.-]+\.dll$') { throw "Invalid assembly name: $Name" }
    if ($visiting[$Name]) { throw "Circular assembly dependency: $Name" }
    $visiting[$Name] = $true
    $entry = $zip.GetEntry($Name)
    if (!$entry) { throw "Required assembly missing from release: $Name" }
    $stream = $entry.Open()
    $buffer = [IO.MemoryStream]::new()
    try {
        $stream.CopyTo($buffer)
        $bytes = $buffer.ToArray()
    } finally {
        $stream.Dispose()
        $buffer.Dispose()
    }
    $assembly = [Reflection.Assembly]::ReflectionOnlyLoad($bytes)
    if ($assembly.GetName().Name + '.dll' -cne $Name) { throw "Assembly identity mismatch: $Name" }

    # Follow references, preferring the previous order among sibling dependencies.
    # Only platform DLLs actually supplied by .NET Framework can be omitted.
    $dependencies = foreach ($reference in $assembly.GetReferencedAssemblies()) {
        $file = $reference.Name + '.dll'
        if (!$zip.GetEntry($file) -and [IO.File]::Exists([IO.Path]::Combine($framework, $file))) {
            [void][Reflection.Assembly]::Load($reference)
            continue
        }
        $file
    }
    foreach ($dependency in @($lock.libraries.name) + @($dependencies)) {
        if ($dependency -and $dependency -in $dependencies) { Import-LhmLibrary $dependency }
    }

    [IO.File]::WriteAllBytes("$Directory/libs/$Name", $bytes)
    $loaded[$Name] = [Reflection.Assembly]::Load($bytes)
    $order.Add($Name)
}

$file = [IO.File]::OpenRead($Archive)
try {
    if ((Get-FileHash -Algorithm SHA256 -InputStream $file).Hash -ne $lock.sha256) {
        throw "Release archive failed SHA-256 validation: $Archive"
    }
    $file.Position = 0
    $zip = [IO.Compression.ZipArchive]::new($file)
    Import-LhmLibrary 'LibreHardwareMonitorLib.dll'
    $root = $loaded['LibreHardwareMonitorLib.dll']
    $actual = $root.GetName().Version.ToString(3)
    if ($actual -ne $lock.version) { throw "Expected LHM $($lock.version), found $actual" }

    # Resolve the types used by the collector without opening hardware.
    [void]$root.GetTypes()
    $computer = [LibreHardwareMonitor.Hardware.Computer]::new()
    $computer.IsCpuEnabled = $true
    $computer.IsMotherboardEnabled = $true
    foreach ($module in $lock.modules) {
        if ($module.name -notmatch '^[a-z0-9_.-]+\.bin$') { throw 'Invalid module name' }
        $stream = $root.GetManifestResourceStream($module.resource)
        if (!$stream) { throw "Missing embedded module: $($module.resource)" }
        try {
            $output = [IO.File]::Create("$Directory/modules/$($module.name)")
            try { $stream.CopyTo($output) } finally { $output.Dispose() }
        } finally { $stream.Dispose() }
    }
    # Optional types can refer to older assembly versions even in the official
    # package. Surface these separately from failures in the collector itself.
    $warnings = foreach ($name in $order) {
        if ($loaded[$name] -eq $root) { continue }
        try { [void]$loaded[$name].GetTypes() }
        catch [Reflection.ReflectionTypeLoadException] {
            $errors = $_.Exception.GetBaseException().LoaderExceptions
            foreach ($errorText in ($errors.Message | Sort-Object -Unique)) {
                "${name}: $errorText"
            }
        }
    }
    $result = @{names=$order.ToArray(); warnings=@($warnings)}
    [IO.File]::WriteAllText("$Directory/../inspection.json", ($result | ConvertTo-Json -Depth 4))
} finally {
    if ($zip) { $zip.Dispose() }
    $file.Dispose()
}
