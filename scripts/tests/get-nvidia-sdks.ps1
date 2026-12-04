# Standalone offline regression suite, including Windows PowerShell 5.1 (no Pester required).
# No NVIDIA binaries: the archives, "DLLs", license text and signature responses are synthetic.
param([string]$FailureProbeRoot)
$ErrorActionPreference = 'Stop'
$installer = Join-Path $PSScriptRoot '..\get-nvidia-sdks.ps1'
. $installer
Add-Type -AssemblyName System.IO.Compression
function Assert($Condition, [string]$Message) { if (-not $Condition) { throw "FAILED: $Message" } }
function Expect-Failure([scriptblock]$Action, [string]$Message) {
    $reason = $null
    try { & $Action } catch { $reason = $_.Exception.Message }
    Assert ($reason -like "*$Message*") "expected '$Message', got '$reason'"
}
function File-Hash([string]$Path) { (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash }
function Bytes-Hash([byte[]]$Bytes) {
    $s = [IO.MemoryStream]::new($Bytes)
    try { (Get-FileHash -InputStream $s -Algorithm SHA256).Hash } finally { $s.Dispose() }
}

function Add-Entry($Zip, [string]$Name, [byte[]]$Bytes) {
    $s = $Zip.CreateEntry($Name).Open()
    try { $s.Write($Bytes, 0, $Bytes.Length) } finally { $s.Dispose() }
}
function New-Fixture([string]$Path, [string]$Revision, [string]$Omit, [switch]$BadLicense) {
    $spec = Get-SdkRelease
    $fs = [IO.File]::Create($Path)
    try {
        $zip = [IO.Compression.ZipArchive]::new($fs, [IO.Compression.ZipArchiveMode]::Create, $true)
        try {
            foreach ($name in @($spec.Licenses.Keys) + @($spec.Dlls.Keys)) {
                $b = [Text.Encoding]::UTF8.GetBytes("synthetic: $Revision --- $name")
                $entry = "bin/x64/$name"
                if ($spec.Licenses.Contains($name)) {
                    $spec.Licenses[$name][1] = Bytes-Hash $b
                    $entry = $spec.Licenses[$name][0]
                } else { $spec.Dlls[$name] = $b.Length }
                if ($BadLicense -and $name -eq 'reflex.license.txt') { $b = [Text.Encoding]::UTF8.GetBytes('wrong license') }
                if ($Omit -ne $name) { Add-Entry $zip $entry $b }
                # Wrong tree, same name: must never be used to fill a missing production entry.
                Add-Entry $zip "bin/x64/development/$name" ([byte[]](1,2,3))
            }
            Add-Entry $zip 'bin/x64/evil.ps1' ([Text.Encoding]::UTF8.GetBytes("throw 'archive script executed'"))
            Add-Entry $zip '../escape.txt' ([byte[]](1,2))
        } finally { $zip.Dispose() }
    } finally { $fs.Dispose() }
    $spec.Bytes = [IO.FileInfo]::new($Path).Length
    $spec.Sha256 = File-Hash $Path
    return $spec
}

$urls = [Collections.Generic.List[string]]::new()
$signatures = [Collections.Generic.List[string]]::new()
$badSigner = ''; $badStatus = ''; $catalog = $false
$mode = 'unconfigured'
# Replace the HTTP response and console renderer, not the streaming copy or retry logic.
function Get-SdkResponse([Uri]$Uri) {
    $urls.Add($Uri.AbsoluteUri)
    if ($mode -eq 'broken') { throw '模拟网络失败' }
    $stream = if ($mode -eq 'proxy' -and $Uri.AbsoluteUri -eq $spec.Url) {
        [IO.MemoryStream]::new([byte[]](1,2,3)) # short direct response
    } elseif ($mode -eq 'corrupt') {
        # SAME length; merely checking the asset name, HTTP status or Content-Length is insufficient.
        [IO.MemoryStream]::new((New-Object byte[] $spec.Bytes))
    } else {
        Assert ($mode -in 'direct','proxy') 'unexpected download'
        [IO.File]::OpenRead($payload)
    }
    $response = [pscustomobject]@{ StatusCode = 200; ResponseUri = $Uri; ContentLength = -1L; Stream = $stream }
    $response | Add-Member ScriptMethod GetResponseStream { $this.Stream }
    $response | Add-Member ScriptMethod Dispose { $this.Stream.Dispose() }
    $response
}
$updates = [Collections.Generic.List[object]]::new()
function Write-SdkDownloadProgress([string]$Status, [int]$PercentComplete, [switch]$Completed) {
    $updates.Add([pscustomobject]@{ Status = $Status; Percent = $PercentComplete; Done = $Completed.IsPresent })
}
function Get-AuthenticodeSignature([string]$LiteralPath, [string]$ErrorAction) {
    $name = [IO.Path]::GetFileName($LiteralPath)
    $signatures.Add($name)
    $cert = [pscustomobject]@{ CN = $(if ($badSigner -eq $name) { 'Not NVIDIA Corporation' } else { 'NVIDIA Corporation' }) }
    $cert | Add-Member ScriptMethod GetNameInfo { param($Type, $Issuer) $this.CN }
    [pscustomobject]@{
        SignerCertificate = $cert
        Status = $(if ($badStatus -eq $name) { 'HashMismatch' } else { 'Valid' })
        SignatureType = $(if ($catalog) { 'Catalog' } else { 'Authenticode' })
    }
}

if ($FailureProbeRoot) {
    # Run the same entry function as a -File process; an unhandled rejection must be a nonzero exit.
    $spec = Get-SdkRelease
    $mode = 'broken'
    Install-Sdk $spec (Join-Path $FailureProbeRoot 'child-failure')
    return
}

# Test the CLI path selection without ever targeting the player's SDK or using their downloads.
$root = Join-Path (Join-Path $PSScriptRoot '..\..\依赖') ('sdk-fetch-test-' + [Guid]::NewGuid().ToString('N'))
$root = [IO.Path]::GetFullPath($root)
[void][IO.Directory]::CreateDirectory($root)
$oldLocal = $env:LOCALAPPDATA; $oldOverride = $env:VICTORY_STREAMLINE_DIR
try {
    $env:LOCALAPPDATA = $root; $env:VICTORY_STREAMLINE_DIR = $null
    $sdk = Join-Path $root 'victory\nvidia-sdk'
    $default = Join-Path $sdk 'Streamline\bin\x64'
    $custom = Join-Path $root '显式 [dll]'
    Assert ((Resolve-SdkBin '' '') -eq $default) 'default runtime path'
    $env:VICTORY_STREAMLINE_DIR = $custom
    Assert ((Resolve-SdkBin '' '') -eq $custom) 'environment override'
    Assert ((Resolve-SdkBin $sdk '') -eq $default) '-To takes precedence over environment'
    Assert ((Resolve-SdkBin '' $default) -eq $default) '-BinDir takes precedence over environment'

    $official = Get-SdkRelease
    Assert ($official.Sha256 -ceq '32041e51db0cab709a271b72a352281b690c2abbd669a827809401a5dd23956b' -and $official.Bytes -eq 276016170) 'official asset pin'
    $direct = 'https://github.com/NVIDIA-RTX/Streamline/releases/download/v2.14.16/streamline-sdk-v2.14.16.zip'
    $pair = "$direct|https://gh-proxy.com/$direct"

    $payload = Join-Path $root 'transfer.bin'
    [IO.File]::WriteAllBytes($payload, (New-Object byte[] (256KB)))
    $mode = 'direct'
    Save-SdkArchive $direct (Join-Path $root 'transfer-ok.bin') (256KB)
    $percent = @($updates | Where-Object { -not $_.Done }).Percent -join ','
    Assert ($percent -eq '0,50,100' -and $updates[$updates.Count - 1].Done) 'display uses streamed bytes and the pinned total'
    $updates.Clear()
    $over = Join-Path $root 'transfer-over.bin'
    Expect-Failure { Save-SdkArchive $direct $over (192KB) } '下载超过固定压缩包大小'
    Assert (([IO.FileInfo]::new($over)).Length -eq 128KB -and $updates[$updates.Count - 1].Done) 'overflow is not written and clears progress'
    $urls.Clear()

    $payload = Join-Path $root 'first.zip'
    $spec = New-Fixture $payload 'old'
    Expect-Failure { Install-Sdk $spec $default -Probe } '缺少文件'
    Assert (-not [IO.Directory]::Exists($sdk) -and $urls.Count -eq 0 -and $signatures.Count -eq 0) 'missing check-only made side effects'

    $mode = 'direct'
    Install-Sdk $spec $default
    Assert (($urls -join '|') -ceq $direct) 'direct success must not contact the proxy'
    $names = @($spec.Licenses.Keys) + @($spec.Dlls.Keys)
    Assert (([IO.Directory]::GetFiles($default)).Length -eq $names.Count) 'allowlist extraction'
    Assert (-not [IO.File]::Exists((Join-Path $root 'escape.txt'))) 'archive path escaped'
    Assert (($signatures -join '|') -eq ($spec.Dlls.Keys -join '|')) 'every DLL signature checked'
    foreach ($name in $names) { Assert ([IO.File]::ReadAllText((Join-Path $default $name)) -eq "synthetic: old --- $name") $name }
    $before = [IO.File]::GetLastWriteTimeUtc((Join-Path $default 'sl.interposer.dll'))
    $urls.Clear(); $signatures.Clear()
    Install-Sdk $spec $default -Probe
    Assert ($urls.Count -eq 0 -and $signatures.Count -eq 0) 'offline probe must not even call the signature provider'
    Install-Sdk $spec $default
    Assert ($urls.Count -eq 0 -and [IO.File]::GetLastWriteTimeUtc((Join-Path $default 'sl.interposer.dll')) -eq $before) 'complete install not reused'

    # Existing arbitrary directory, incomplete release and unrelated file. Proxy must supply ALL new files.
    [void][IO.Directory]::CreateDirectory($custom)
    [IO.File]::Copy((Join-Path $default 'sl.interposer.dll'), (Join-Path $custom 'sl.interposer.dll'))
    [IO.File]::WriteAllText((Join-Path $custom 'keep.txt'), 'user data')
    $payload = Join-Path $root 'second.zip'
    $spec = New-Fixture $payload 'second'
    $updates.Clear()
    $mode = 'proxy'; Install-Sdk $spec $custom
    Assert (($urls -join '|') -ceq $pair) 'proxy must be a single retry of the same fixed archive'
    $attempts = foreach ($update in $updates) {
        if ($update.Done) { 'closed' }
        elseif ($update.Percent -eq 0 -and $update.Status -like '*正在连接') { $update.Status }
    }
    Assert (($attempts -join '|') -ceq 'github.com：正在连接|closed|gh-proxy.com：正在连接|closed') 'retry starts at zero with its own source and closes the old progress'
    foreach ($name in $names) { Assert ([IO.File]::ReadAllText((Join-Path $custom $name)) -eq "synthetic: second --- $name") "stale or mixed: $name" }
    Assert ([IO.File]::ReadAllText((Join-Path $custom 'keep.txt')) -eq 'user data') 'unrelated file clobbered'

    # All rejection/rollback cases below target the *complete earlier installation*.
    $oldHashes = @{}; foreach ($name in $names) { $oldHashes[$name] = File-Hash (Join-Path $default $name) }
    function Assert-Old {
        foreach ($name in $names) { Assert ((File-Hash (Join-Path $default $name)) -eq $oldHashes[$name]) "old install changed: $name" }
        Assert (([IO.Directory]::GetFileSystemEntries($default)).Length -eq $names.Count) 'leftover staging or unexpected file'
    }
    $urls.Clear(); $mode = 'broken'
    Expect-Failure { Install-Sdk $spec $default } '官方 GitHub 和代理均失败'
    Assert (($urls -join '|') -ceq $pair) 'wrong number/order of attempts'; Assert-Old
    $urls.Clear(); $signatures.Clear(); $mode = 'corrupt'
    Expect-Failure { Install-Sdk $spec $default } 'SHA-256'
    Assert (($urls -join '|') -ceq $pair -and $signatures.Count -eq 0) 'hash failure processed as a ZIP'; Assert-Old

    $mode = 'direct'
    foreach ($fault in 'badSigner','badStatus','catalog') {
        $badSigner = ''; $badStatus = ''; $catalog = $false
        if ($fault -eq 'catalog') { $catalog = $true } else { Set-Variable -Name $fault -Value 'sl.interposer.dll' }
        $urls.Clear(); Expect-Failure { Install-Sdk $spec $default } '有效的 NVIDIA Authenticode'
        Assert (($urls -join '|') -ceq $direct) 'do not redownload already verified archive on publisher failure'; Assert-Old
    }
    $badSigner = ''; $badStatus = ''; $catalog = $false
    $payload = Join-Path $root 'missing.zip'; $spec = New-Fixture $payload 'new' 'nvngx_dlss.license.txt'
    Expect-Failure { Install-Sdk $spec $default } '缺少必需的文件'; Assert-Old
    $payload = Join-Path $root 'bad-license.zip'; $spec = New-Fixture $payload 'new' -BadLicense
    Expect-Failure { Install-Sdk $spec $default } '许可证校验失败'; Assert-Old
    $payload = Join-Path $root 'locked.zip'; $spec = New-Fixture $payload 'new'
    $locked = [IO.File]::OpenRead((Join-Path $default 'sl.interposer.dll')) # no sharing of delete/rename
    try { Expect-Failure { Install-Sdk $spec $default } '已还原原目录' } finally { $locked.Dispose() }
    Assert-Old

    $ErrorActionPreference = 'Continue'
    try {
        $result = & powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $PSCommandPath -FailureProbeRoot $root 2>&1 | Out-String
        $code = $LASTEXITCODE
    } finally { $ErrorActionPreference = 'Stop' }
    Assert ($code -ne 0 -and $result -match '官方 GitHub 和代理均失败') "expected Chinese diagnostic/nonzero exit, got: $code $result"
    Assert (-not [IO.Directory]::Exists((Join-Path $root 'child-failure'))) 'failed install published a directory'
    'Streamline installer: offline regression checks passed.'
} finally {
    $env:LOCALAPPDATA = $oldLocal; $env:VICTORY_STREAMLINE_DIR = $oldOverride
    Remove-Item -LiteralPath $root -Recurse -Force
}
