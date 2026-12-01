#requires -Version 7.4
# Windows x64 build-time operation only. Do not call from the launcher.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Destination,
    [Parameter(Mandatory)][string]$Cache,
    [switch]$DownloadMissing
)
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'This stage requires Windows Authenticode.' }

$commit = '7539ae8b6568ad29ed78a753404351daf3b5cca7'
$base = "https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/$commit"
$bin = 'Kits/FidelityFX/signedbin'
# Flat stage/cache name => official upstream path and SHA-256 of the complete file.
$files = [ordered]@{
    'AMD-FSR-SDK-LICENSE.md' = 'docs/license.md', '410f9c138e766e846acf2dc93db768198def0293a017d7e3296815b451688dbe'
    'AMD-FidelityFX-LICENSE.md' = 'Kits/FidelityFX/docs/license.md', '32357259b965d6a8001e9e508ba60eda6034027c5923a7d226ffbaff813c2bfb'
    '3rdpartynotice.md' = '3rdpartynotice.md', '3b69b1a1011622557a81b55a9a211dd797d01b8160924a5ec51b4c3432d33a4f'
    'amd_fidelityfx_upscaler_dx12.dll' = "$bin/amd_fidelityfx_upscaler_dx12.dll", 'aad4fccccb29084a655f9a4f9f613bd22c8c03fb4a0f8840148cc6543b4ccace'
    'amd_fidelityfx_framegeneration_dx12.dll' = "$bin/amd_fidelityfx_framegeneration_dx12.dll", 'e6843252f58b0341a0d80f6a20bc0d840643ee95bc48c22cac08745344577bb6'
    'amd_fidelityfx_loader_dx12.dll' = "$bin/amd_fidelityfx_loader_dx12.dll", 'e2191d3c0828be45eb8affd4e3ec0378f2293adc345b772a7170edcf3b021ecb'
}
$manifest = "AMD FSR (FidelityFX) SDK v2.4.0 | Windows x64 DX12`nhttps://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/tree/$commit`n" +
    (($files.Keys | ForEach-Object { "$($files[$_][1])  $_  <- $($files[$_][0])" }) -join "`n") + "`n"

function Assert-NotLink([string]$Path) {
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction Ignore
    if ($item -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw "Reparse point: $Path" }
}
function Get-IsolatedPath([string]$Path) {
    if ($Path -notmatch '^[a-z]:[\\/]' -or $Path.Substring(2) -match '[:*?\"<>|]') { throw "Expected absolute local path: $Path" }
    $full = [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetFullPath($Path))
    if ($full -eq [IO.Path]::GetPathRoot($full) -or $full -match '(?:[. ](?:\\|$)|(?:^|\\)\.git(?:\\|$))') { throw "Invalid folder: $Path" }
    if ([IO.DriveInfo]::new($full.Substring(0, 3)).DriveType -eq 'Network') { throw "Not a local drive: $Path" }
    for ($dir = [IO.DirectoryInfo]::new($full); $dir; $dir = $dir.Parent) {
        Assert-NotLink $dir.FullName
        # The project's ignored dependency tree may contain BOTH build outputs and other worktrees.
        $project = Test-Path -LiteralPath (Join-Path $dir.FullName '.victory-root') -PathType Leaf
        if ($project -or (Test-Path -LiteralPath (Join-Path $dir.FullName '.git'))) {
            $deps = (Join-Path $dir.FullName '依赖') + '\'
            if (-not $project -or -not $full.StartsWith($deps, [StringComparison]::OrdinalIgnoreCase)) { throw "Inside source tree: $Path" }
        }
    }
    return $full
}
$Destination = Get-IsolatedPath $Destination
$Cache = Get-IsolatedPath $Cache
if ([IO.Path]::GetFileName($Destination) -ne 'fidelityfx') { throw 'Destination must be the fidelityfx folder beside the isolated build EXE.' }
foreach ($pair in @(@($Cache, $Destination), @($Destination, $Cache))) {
    if (($pair[0] + '\').StartsWith(($pair[1] + '\'), [StringComparison]::OrdinalIgnoreCase)) { throw 'Cache and destination must be disjoint.' }
}

# WinVerifyTrust's cache-only policy also prevents Windows fetching a certificate/CRL during
# offline staging. Check the embedded file signature (not a catalog) with the local trust store.
if (-not ('Victory.FfxOfflineTrust' -as [type])) {
    Add-Type -CompilerOptions '/unsafe' -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
namespace Victory {
    public static unsafe class FfxOfflineTrust {
        [StructLayout(LayoutKind.Sequential)] struct FileInfo {
            public uint size; public char* path; public IntPtr file, knownSubject;
        }
        [StructLayout(LayoutKind.Sequential)] struct TrustData {
            public uint size; public IntPtr policy, sip; public uint ui, revocation, choice;
            public FileInfo* file; public uint stateAction; public IntPtr state, url;
            public uint flags, context; public IntPtr settings;
        }
        [DllImport("wintrust.dll", ExactSpelling=true)]
        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        static extern int WinVerifyTrust(IntPtr hwnd, ref Guid action, ref TrustData data);
        public static int Verify(string path) {
            var action = new Guid("00AAC56B-CD44-11d0-8CC2-00C04FC295EE"); // GENERIC_VERIFY_V2
            fixed (char* p = path) {
                var file = new FileInfo { size = (uint)sizeof(FileInfo), path = p };
                var data = new TrustData { size = (uint)sizeof(TrustData), ui = 2, choice = 1,
                    file = &file, flags = 0x1000 }; // WTD_CACHE_ONLY_URL_RETRIEVAL; no UI or saved state
                return WinVerifyTrust(new IntPtr(-1), ref action, ref data);
            }
        }
    }
}
'@
}
function Assert-File([string]$Path, [string]$Name) {
    Assert-NotLink $Path
    if (-not [IO.File]::Exists($Path)) { throw "Missing $Name (offline by default)." }
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash -ne $files[$Name][1]) { throw "Wrong SHA-256: $Path" }
    if ($Name.EndsWith('.dll')) {
        $status = [Victory.FfxOfflineTrust]::Verify($Path)
        if ($status -ne 0) { throw ('Authenticode verification failed (0x{0:X8}): {1}' -f $status, $Path) }
        $cert = [Security.Cryptography.X509Certificates.X509Certificate]::CreateFromSignedFile($Path)
        try {
            # SHA-256 of the signing certificate of the three official DLLs (Advanced Micro Devices).
            if ($cert.GetCertHashString('SHA256') -ne 'fceadbb674068aed582464623313bd286e20ab481995d2003e5a9999ff9dfcda') { throw "Wrong AMD signer: $Path" }
        } finally { $cert.Dispose() }
    }
}
function Assert-Bundle {
    $version = Join-Path $Destination 'VERSION.txt'
    Assert-NotLink $version
    if (@(Get-ChildItem -LiteralPath $Destination -Force).Length -ne ($files.Count + 1) -or
        -not [IO.File]::Exists($version) -or [IO.File]::ReadAllText($version) -cne $manifest) { throw "Incomplete or unexpected destination; not overwriting: $Destination" }
    foreach ($name in $files.Keys) { Assert-File (Join-Path $Destination $name) $name }
}

if (Test-Path -LiteralPath $Destination) {
    Assert-Bundle
    Write-Output "Already verified: $Destination"
    return
}
foreach ($name in $files.Keys) {
    $source = Join-Path $Cache $name
    if ($DownloadMissing -and -not (Test-Path -LiteralPath $source)) {
        $null = [IO.Directory]::CreateDirectory($Cache)
        # Keep the real extension for embedded signature verification, never resume partial bytes.
        $temp = Join-Path $Cache ('.' + [guid]::NewGuid().ToString('N') + '-' + $name)
        try {
            Invoke-WebRequest -Uri "$base/$($files[$name][0])" -OutFile $temp -MaximumRedirection 0 -TimeoutSec 180
            Assert-File $temp $name
            [IO.File]::Move($temp, $source)
        } finally { [IO.File]::Delete($temp) }
    }
    Assert-File $source $name
}
# Validate all inputs before creating the exact new target. No merge, repair or recursive delete.
$null = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($Destination))
$null = New-Item -Path $Destination -ItemType Directory
$created = @()
try {
    foreach ($name in $files.Keys) {
        $out = Join-Path $Destination $name
        [IO.File]::Copy((Join-Path $Cache $name), $out, $false)
        $created += $out
    }
    $version = Join-Path $Destination 'VERSION.txt'
    [IO.File]::WriteAllText($version, $manifest)
    $created += $version
    Assert-Bundle
} catch {
    foreach ($path in $created) { [IO.File]::Delete($path) }
    [IO.Directory]::Delete($Destination, $false)
    throw
}
Write-Output "Verified SDK v2.4.0 runtime and notices: $Destination"
