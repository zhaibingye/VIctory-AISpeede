#requires -Version 7.4
<#
.SYNOPSIS
Package an already built and tested Windows x64 Release; no build, launch, download or upload.
.DESCRIPTION
Run the script IN the clean worktree at ExpectedCommit. Supply the SHA-256 recorded for the
reviewed/tested victory.exe (do not derive the expected hash from a new untested binary).
PackageRoot is an existing, dedicated local output directory. Cache is the pinned AMD
cache (docs/fidelityfx-runtime.md); AgilityCache is the pinned NuGet cache
(docs/agility-sdk.md). PowerShell 7.4+ is only a packager dependency.
.EXAMPLE
.\scripts\pack\release-windows.ps1 -Version 0.1.33 -ExpectedCommit $sourceCommit -Exe $testedExe -ExpectedExeSha256 $testedSha -PackageRoot $packageRoot -Cache $amdCache -AgilityCache $agilityCache
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('\A(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}\z')][string]$Version,
    [Parameter(Mandatory)][ValidatePattern('\A[0-9a-fA-F]{40}\z')][string]$ExpectedCommit,
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][ValidatePattern('\A[0-9a-fA-F]{64}\z')][string]$ExpectedExeSha256,
    [Parameter(Mandatory)][string]$PackageRoot,
    [Parameter(Mandatory)][string]$Cache,
    [Parameter(Mandatory)][string]$AgilityCache
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Windows required for offline AMD signature verification.' }
$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$notes = "docs/release-$Version.md"

function Invoke-RepoGit {
    & git --no-optional-locks -C $repo @args
    if ($LASTEXITCODE -ne 0) { throw 'Cannot verify local Git worktree.' }
}
function Assert-Source {
    if ((Invoke-RepoGit rev-parse --is-inside-work-tree) -ne 'true' -or (Invoke-RepoGit rev-parse --show-prefix) -or
        (Invoke-RepoGit rev-parse HEAD) -ne $ExpectedCommit) { throw 'Run the committed script from the specified release worktree.' }
    if (@(Invoke-RepoGit status --porcelain=v1 --untracked-files=all --ignore-submodules=none).Count) { throw 'Dirty worktree; refusing to package.' }
    $null = Invoke-RepoGit ls-files --error-unmatch -- LICENSE Play-VIctory.cmd $notes scripts/pack/stage-paths.ps1 scripts/pack/stage-fidelityfx.ps1 scripts/pack/stage-agility.ps1 scripts/pack/release-windows.ps1
}
function Get-LocalInput([string]$Path, [bool]$Directory) {
    if ($Path -notmatch '^[a-z]:[\\/]' -or $Path.Substring(2) -match '[:*?"<>|]') { throw 'Supply absolute paths on local drives.' }
    $full = [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetFullPath($Path))
    if ($full -eq [IO.Path]::GetPathRoot($full) -or $full -match '(?:[. ](?:\\|$)|(?:^|\\)\.git(?:\\|$))' -or
        [IO.DriveInfo]::new($full.Substring(0, 3)).DriveType -eq 'Network') { throw 'Not an isolated local path.' }
    $item = Get-Item -LiteralPath $full -Force
    if ($item.PSIsContainer -ne $Directory) { throw 'Wrong input path type.' }
    for ($p = $full; $p; $p = [IO.Path]::GetDirectoryName($p)) {
        if ([IO.File]::GetAttributes($p) -band [IO.FileAttributes]::ReparsePoint) { throw 'Reparse points not allowed.' }
    }
    return $full
}
function Get-Sha([string]$Path) { (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant() }

Assert-Source
$short = Invoke-RepoGit rev-parse --short=7 HEAD
$base = "victory-xss-$short-beta.$Version-release"
$assets = "github-v$Version-beta"
$zipName = "Victory-AISpeed-XSS-beta.$Version-windows-x64.zip"
$Exe = Get-LocalInput $Exe $false
$PackageRoot = Get-LocalInput $PackageRoot $true
$Cache = Get-LocalInput $Cache $true
$AgilityCache = Get-LocalInput $AgilityCache $true
if ([IO.Path]::GetFileName($Exe) -ine 'victory.exe' -or (Get-Sha $Exe) -ne $ExpectedExeSha256) { throw 'Expected tested victory.exe and SHA-256 do not match.' }
# Never create even a temporary stage inside a previous package, cache, executable directory or this checkout.
foreach ($parent in @($repo, $Cache, $AgilityCache, [IO.Path]::GetDirectoryName($Exe))) {
    if (($PackageRoot + '\').StartsWith(($parent + '\'), [StringComparison]::OrdinalIgnoreCase)) { throw 'Use a separate package root.' }
}
if ($PackageRoot -match '(?:^|\\)victory-xss-[^\\]+-(?:release|diag)(?:\\|$)') { throw 'Output inside an existing package is forbidden.' }
$final = Join-Path $PackageRoot $base
if (Test-Path -LiteralPath $final) { throw 'Package already exists. No overwrite or repair.' }
foreach ($old in [IO.Directory]::EnumerateDirectories($PackageRoot, 'victory-xss-*-release')) {
    if ([IO.Path]::GetFileName($old) -match '^victory-xss-[0-9a-f]+-beta\.(\d+\.\d+\.\d+)-release$' -and
        [version]$Matches[1] -ge [version]$Version) { throw 'Release version must advance; keep existing packages unchanged.' }
}

# These are ZIP member names, not globs. Never archive a directory tree (even the staging directory).
$payload = @('victory.exe', 'Play-VIctory.cmd', 'LICENSE', 'README.md', 'build-info.txt',
    'D3D12/D3D12Core.dll', 'D3D12/d3d12SDKLayers.dll', 'D3D12/LICENSE.txt', 'D3D12/distributable-files.txt',
    'fidelityfx/amd_fidelityfx_loader_dx12.dll', 'fidelityfx/amd_fidelityfx_upscaler_dx12.dll',
    'fidelityfx/amd_fidelityfx_framegeneration_dx12.dll', 'fidelityfx/AMD-FSR-SDK-LICENSE.md',
    'fidelityfx/AMD-FidelityFX-LICENSE.md', 'fidelityfx/3rdpartynotice.md', 'fidelityfx/VERSION.txt')
$members = $payload + 'SHA256SUMS.txt'
$scratch = Join-Path $PackageRoot ('.victory-pack-' + [guid]::NewGuid().ToString('N'))
$out = Join-Path $scratch $assets
$bundle = Join-Path $out 'bundle'
$zip = Join-Path $out $zipName
$null = New-Item -ItemType Directory -Path $scratch  # exclusive; never clean up an existing directory
try {
    $null = [IO.Directory]::CreateDirectory($bundle)
    $amd = @{ Destination = (Join-Path $bundle 'fidelityfx'); Cache = $Cache; DownloadMissing = $false }
    & (Join-Path $PSScriptRoot 'stage-fidelityfx.ps1') @amd
    & (Join-Path $PSScriptRoot 'stage-agility.ps1') -Destination (Join-Path $bundle 'D3D12') -Cache $AgilityCache
    [IO.File]::Copy($Exe, (Join-Path $bundle 'victory.exe'))
    foreach ($name in 'Play-VIctory.cmd', 'LICENSE') { [IO.File]::Copy((Join-Path $repo $name), (Join-Path $bundle $name)) }
    [IO.File]::Copy((Join-Path $repo $notes), (Join-Path $bundle 'README.md'))
    $sha = $ExpectedExeSha256.ToLowerInvariant()
    [IO.File]::WriteAllText((Join-Path $bundle 'build-info.txt'), "commit=$($ExpectedCommit.ToLowerInvariant())`nversion=beta.$Version`nprofile=release`ntarget=x86_64-pc-windows-msvc`nexe_sha256=$sha`n")

    $hash = @{}
    $lines = foreach ($name in $payload) {
        $hash[$name] = Get-Sha (Join-Path $bundle $name)
        "$($hash[$name])  $name"
    }
    if ($hash['victory.exe'] -ne $sha) { throw 'Staged EXE differs from the tested binary.' }
    $sums = Join-Path $bundle 'SHA256SUMS.txt'
    [IO.File]::WriteAllLines($sums, [string[]]$lines)
    $hash['SHA256SUMS.txt'] = Get-Sha $sums
    $archive = [IO.Compression.ZipFile]::Open($zip, 'Create')
    try {
        foreach ($name in $members) {
            $entry = $archive.CreateEntry($name, [IO.Compression.CompressionLevel]::Optimal)
            $entry.LastWriteTime = [DateTimeOffset]::new(2000, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
            $dest = $entry.Open()
            try {
                $src = [IO.File]::OpenRead((Join-Path $bundle $name))
                try { $src.CopyTo($dest) } finally { $src.Dispose() }
            } finally { $dest.Dispose() }
        }
    } finally { $archive.Dispose() }

    # Reopen the finished ZIP, compare the exact name set (case-sensitive) and hash every inflated stream.
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $archive = [IO.Compression.ZipFile]::OpenRead($zip)
    try {
        foreach ($entry in $archive.Entries) {
            $name = $entry.FullName
            if ($members -cnotcontains $name -or -not $seen.Add($name)) { throw "Unexpected or duplicate ZIP member: $name" }
            if ($entry.Length -ne [IO.FileInfo]::new((Join-Path $bundle $name)).Length) { throw "ZIP size mismatch: $name" }
            $stream = $entry.Open()
            try { $digest = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($stream)) } finally { $stream.Dispose() }
            if ($digest -ne $hash[$name]) { throw "ZIP SHA-256 mismatch: $name" }
        }
        if ($seen.Count -ne $members.Length) { throw 'Missing ZIP member.' }
    } finally { $archive.Dispose() }
    $zipHash = Get-Sha $zip
    [IO.File]::WriteAllText((Join-Path $out 'SHA256SUMS.txt'), "$zipHash  $zipName`n")
    Assert-Source
    # Same-volume, no-clobber rename AFTER all validation. Never remove $final, even on error.
    [IO.Directory]::Move($scratch, $final)
} finally {
    if ([IO.Directory]::Exists($scratch)) { [IO.Directory]::Delete($scratch, $true) }
}
Write-Output "Verified $($members.Count) files: $(Join-Path $final $assets $zipName) (SHA-256 $zipHash)"
