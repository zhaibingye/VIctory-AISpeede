#requires -Version 7.4
# Windows x64 build-time operation only. The launcher does not download or install DirectX.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Destination,
    [Parameter(Mandatory)][string]$Cache,
    [switch]$DownloadMissing
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Windows required.' }
. (Join-Path $PSScriptRoot 'stage-paths.ps1')

# Keep the SDK ID/directory in apps/victory/src/agility.rs in sync with this pin.
$version = '1.620.2'
$id = 'microsoft.direct3d.d3d12'
$packageName = "$id.$version.nupkg"
$url = "https://api.nuget.org/v3-flatcontainer/$id/$version/$packageName"
$packageSha = '70489669C2BBEAF318B62D72B0AC3E753D521387BFC848C9763791C4E920BFCC'
# Extract only these exact, verified members, never the archive's directory tree.
$files = [ordered]@{
    'D3D12Core.dll' = 'build/native/bin/x64/D3D12Core.dll', '70A6D47D335B4A15180544C01A35B84474522A369DC582D85FE057313A3AEAA0'
    'd3d12SDKLayers.dll' = 'build/native/bin/x64/d3d12SDKLayers.dll', '3140822F550003D322B0A0681E0C40AF7364C561296A1D7EEB96B3258C9CD32D'
    'LICENSE.txt' = 'LICENSE.txt', 'C30B054818F141F016901BBB6260069BED3BDB0EE30BBAD52F389258EC1A50AF'
    'distributable-files.txt' = 'distributable files.txt', '18BE111795AF241547E17596A010CB7606AA8670D9A26096425BA46A0F76EF9E'
}

$Destination = Get-IsolatedPath $Destination
$Cache = Get-IsolatedPath $Cache
if ([IO.Path]::GetFileName($Destination) -cne 'D3D12') { throw 'Destination must be the D3D12 folder beside victory.exe.' }
Assert-DisjointPaths $Cache $Destination

function Assert-Hash([string]$Path, [string]$Expected) {
    Assert-NotLink $Path
    if (-not [IO.File]::Exists($Path) -or (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $Expected) {
        throw "Missing file or wrong SHA-256: $Path"
    }
}
function Assert-Runtime([string]$Path) {
    if (-not [IO.Directory]::Exists($Path) -or @(Get-ChildItem -LiteralPath $Path -Force).Count -ne $files.Count) {
        throw "Incomplete or unexpected D3D12 directory; not overwriting: $Path"
    }
    foreach ($name in $files.Keys) { Assert-Hash (Join-Path $Path $name) $files[$name][1] }
}

if (Test-Path -LiteralPath $Destination) {
    Assert-Runtime $Destination
    Write-Output "Already verified: $Destination"
    return
}

$package = Join-Path $Cache $packageName
Assert-NotLink $package
if (-not [IO.File]::Exists($package)) {
    if (-not $DownloadMissing) { throw "Missing $package; use -DownloadMissing to fetch it from NuGet." }
    $null = [IO.Directory]::CreateDirectory($Cache)
    $temp = Join-Path $Cache ('.agility-download-' + [guid]::NewGuid().ToString('N'))
    try {
        Invoke-WebRequest -Uri $url -OutFile $temp -MaximumRedirection 0 -TimeoutSec 180
        Assert-Hash $temp $packageSha
        [IO.File]::Move($temp, $package)
    } finally { [IO.File]::Delete($temp) }
}

# Validate and extract from the same read-locked package. Publish only after verifying
# all four files, using a sibling directory so the rename cannot merge or overwrite.
$source = [IO.File]::OpenRead($package)
try {
    $actual = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($source))
    if ($actual -ne $packageSha) { throw "Wrong Agility SDK package SHA-256: $package" }
    $source.Position = 0
    $archive = [IO.Compression.ZipArchive]::new($source, [IO.Compression.ZipArchiveMode]::Read, $true)
    try {
        $parent = [IO.Path]::GetDirectoryName($Destination)
        $null = [IO.Directory]::CreateDirectory($parent)
        $stage = Join-Path $parent ('.agility-stage-' + [guid]::NewGuid().ToString('N'))
        $null = New-Item -ItemType Directory -Path $stage
        try {
            foreach ($name in $files.Keys) {
                $entry = $archive.GetEntry($files[$name][0])
                if (-not $entry) { throw "Missing Agility SDK entry: $($files[$name][0])" }
                [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $stage $name), $false)
            }
            Assert-Runtime $stage
            [IO.Directory]::Move($stage, $Destination)
        } finally {
            if ([IO.Directory]::Exists($stage)) { [IO.Directory]::Delete($stage, $true) }
        }
    } finally { $archive.Dispose() }
} finally { $source.Dispose() }

Write-Output "Verified DirectX 12 Agility SDK $version (Windows x64): $Destination"
