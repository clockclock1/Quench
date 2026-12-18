# Build a resource-only PE for Windows Installer's advertised EXE shortcut.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('x64', 'arm64')][string]$Architecture,
    [Parameter(Mandatory)][string]$Output
)

$ErrorActionPreference = 'Stop'
$hostOrder = if ([Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq 'Arm64') {
    @('arm64', 'x64', 'x86')
} else {
    @('x64', 'x86')
}
$targetOrder = @($Architecture) + @('x64', 'arm64', 'x86')
$vswhere = Join-Path "${env:ProgramFiles(x86)}" 'Microsoft Visual Studio\Installer\vswhere.exe'
if (-not (Test-Path -LiteralPath $vswhere -PathType Leaf)) {
    throw 'Visual Studio Build Tools are required to build the MSI shortcut icon.'
}
$instances = @(& $vswhere -products '*' -property installationPath)
if ($LASTEXITCODE -ne 0) { throw 'Could not locate Visual Studio Build Tools.' }

$link = $null
foreach ($instance in $instances) {
    $toolsets = Get-ChildItem -LiteralPath (Join-Path $instance 'VC\Tools\MSVC') -Directory -ErrorAction SilentlyContinue |
        Sort-Object { [version]$_.Name } -Descending
    foreach ($toolset in $toolsets) {
        foreach ($hostArch in $hostOrder) {
            foreach ($toolArch in $targetOrder) {
                $candidate = Join-Path $toolset.FullName "bin\Host$hostArch\$toolArch\link.exe"
                if (Test-Path -LiteralPath $candidate -PathType Leaf) {
                    $link = $candidate
                    break
                }
            }
            if ($link) { break }
        }
        if ($link) { break }
    }
    if ($link) { break }
}
if (-not $link) { throw 'Could not locate the MSVC resource linker.' }

$sdkRoot = (Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots' -Name KitsRoot10).KitsRoot10
$sdks = Get-ChildItem -LiteralPath (Join-Path $sdkRoot 'bin') -Directory |
    Where-Object { $_.Name -match '^\d+\.\d+\.\d+\.\d+$' } |
    Sort-Object { [version]$_.Name } -Descending
$rc = $null
foreach ($sdk in $sdks) {
    foreach ($hostArch in $hostOrder) {
        $candidate = Join-Path $sdk.FullName "$hostArch\rc.exe"
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            $rc = $candidate
            break
        }
    }
    if ($rc) { break }
}
if (-not $rc) { throw 'Could not locate the Windows SDK resource compiler.' }

$outputPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
New-Item -ItemType Directory -Force -Path ([IO.Path]::GetDirectoryName($outputPath)) | Out-Null
$res = [IO.Path]::ChangeExtension($outputPath, 'res')
Push-Location $PSScriptRoot
try {
    & $rc /nologo /fo $res 'quench-ui.rc'
    if ($LASTEXITCODE -ne 0) { throw 'Could not compile the Quench shortcut icon.' }
    # The .res input is architecture-neutral; the available MSVC linker selects the
    # target PE machine without any C runtime or architecture-specific libraries.
    & $link /NOLOGO /DLL /NOENTRY /NODEFAULTLIB /BREPRO "/MACHINE:$($Architecture.ToUpperInvariant())" "/OUT:$outputPath" $res
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $outputPath -PathType Leaf)) {
        throw 'Could not link the Quench MSI resource-only icon.'
    }
} finally {
    Pop-Location
}
