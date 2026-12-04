# 未启用 DLSS/帧生成时不要调用安装入口。调用者须先取得同意，或由用户主动运行下载命令。
[CmdletBinding(DefaultParameterSetName='Sdk')]
param(
    [ValidateSet('v2.14.16')][string]$StreamlineTag = 'v2.14.16',
    [Parameter(ParameterSetName='Sdk')][string]$To,
    [Parameter(ParameterSetName='Bin')][string]$BinDir,
    [switch]$CheckOnly
)
$ErrorActionPreference = 'Stop'

function Get-SdkRelease {
    # NVIDIA-RTX/Streamline v2.14.16 x64. Size and digest from the official asset metadata:
    # https://api.github.com/repos/NVIDIA-RTX/Streamline/releases/assets/647782879
    # Exact release paths/sizes and license digests checked against the official ZIP.
    @{
        Url = 'https://github.com/NVIDIA-RTX/Streamline/releases/download/v2.14.16/streamline-sdk-v2.14.16.zip'
        Bytes = 276016170
        Sha256 = '32041e51db0cab709a271b72a352281b690c2abbd669a827809401a5dd23956b'
        Dlls = [ordered]@{
            'sl.common.dll' = 843904; 'sl.dlss.dll' = 422016; 'sl.dlss_g.dll' = 637056
            'sl.reflex.dll' = 388736; 'sl.pcl.dll' = 360064; 'nvngx_dlss.dll' = 58956912
            'nvngx_dlssg.dll' = 7506544; 'sl.interposer.dll' = 652928
        }
        # destination => ZIP entry, SHA-256 of the complete license
        Licenses = [ordered]@{
            'Streamline.license.txt' = 'license.txt', '7B6F23E7D6F3AD6292F9308D2B42CDC3D82AE4E9B2ABB55F230279D83BEDD43D'
            'Streamline.3rd-party-licenses.md' = '3rd-party-licenses.md', 'CB251639994465F31D2178C16ACEDF1FF4F9CEF1C370A09782ED36D4C86C1DCA'
            'nvngx_dlss.license.txt' = 'bin/x64/nvngx_dlss.license.txt', '3027F23CA5A46DD9CB8183FBD522983A86F64D7DAAC5982912BF9F214671F294'
            'reflex.license.txt' = 'bin/x64/reflex.license.txt', 'EBF83C07FB3B2939908C3795D887AFDE3161C89A28BA391724EFC784CE1BDABE'
            'nis.license.txt' = 'bin/x64/nis.license.txt', 'F80ECFBCE8A84A5B4C1C59DC5A9F0EE9CF5A989C9FBA3A9486EE874F7595A454'
        }
    }
}

function Resolve-SdkBin([string]$SdkRoot, [string]$DllDir) {
    if (-not $SdkRoot -and -not $DllDir) { $DllDir = $env:VICTORY_STREAMLINE_DIR }
    if ($DllDir) { return $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($DllDir) }
    if (-not $SdkRoot) {
        if ($env:LOCALAPPDATA -notmatch '^(?:[A-Za-z]:[\\/]|\\\\)') {
            throw '无法确定安装位置：请设置 LOCALAPPDATA，或用 -To 指定 SDK 根目录。'
        }
        $SdkRoot = Join-Path $env:LOCALAPPDATA 'victory\nvidia-sdk'
    }
    Join-Path ($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($SdkRoot)) 'Streamline\bin\x64'
}

# GitHub release assets redirect to its CDN. Follow bounded HTTPS redirects only;
# .NET Framework's automatic redirects can also follow a downgrade to HTTP.
function Get-SdkResponse([Uri]$Uri) {
    for ($i = 0; $i -le 8; $i++) {
        if ($Uri.Scheme -ne 'https' -or $Uri.UserInfo) { throw '拒绝不安全的下载地址。' }
        $request = [Net.HttpWebRequest]::Create($Uri)
        $request.UserAgent = 'VIctory-Streamline-Installer'
        $request.AllowAutoRedirect = $false
        $request.Timeout = 30000
        $request.ReadWriteTimeout = 30000
        $response = $request.GetResponse()
        if ([int]$response.StatusCode -notin 301,302,303,307,308) { return $response }
        try {
            $location = $response.Headers['Location']
            if (-not $location) { throw '下载重定向缺少地址。' }
            $Uri = [Uri]::new($Uri, $location)
        } finally { $response.Dispose() }
    }
    throw '下载重定向次数过多。'
}

function Write-SdkDownloadProgress([string]$Status, [int]$PercentComplete, [switch]$Completed) {
    # ConsoleHost displays the bar without printing each update to redirected logs.
    if (-not [Console]::IsOutputRedirected) {
        Write-Progress -Activity '下载 NVIDIA Streamline' @PSBoundParameters
    }
}

# One bounded transfer. No script, checksum, URL list or executable from either source is run.
function Save-SdkArchive([Uri]$Url, [string]$Path, [long]$Limit) {
    $response = $null
    try {
        Write-SdkDownloadProgress -Status "$($Url.Host)：正在连接" -PercentComplete 0
        $response = Get-SdkResponse $Url
        if ([int]$response.StatusCode -ne 200 -or $response.ResponseUri.Scheme -ne 'https' -or
            ($response.ContentLength -ge 0 -and $response.ContentLength -ne $Limit)) { throw '服务器未返回预期的完整 HTTPS 文件。' }
        $src = $response.GetResponseStream()
        $out = [IO.File]::Open($Path, 'CreateNew', 'Write', 'None')
        try {
            $buffer = New-Object byte[] 131072
            $timer = [Diagnostics.Stopwatch]::StartNew()
            $received = 0L
            $nextUpdate = 0L
            while (($n = $src.Read($buffer, 0, $buffer.Length)) -gt 0) {
                if ($received + $n -gt $Limit) { throw '下载超过固定压缩包大小。' }
                if ($timer.Elapsed.TotalMinutes -gt 20) { throw '下载超时。' }
                $out.Write($buffer, 0, $n)
                $received += $n
                # Use the pinned asset size even if the server omits Content-Length.
                if ($received -eq $Limit -or $timer.ElapsedMilliseconds -ge $nextUpdate) {
                    $percent = [int][Math]::Floor(100.0 * $received / $Limit)
                    $status = '{0}：{1:N1} / {2:N1} MiB（{3}%）' -f $Url.Host, ($received / 1MB), ($Limit / 1MB), $percent
                    Write-SdkDownloadProgress -Status $status -PercentComplete $percent
                    $nextUpdate = $timer.ElapsedMilliseconds + 250
                }
            }
        } finally { $out.Dispose() }
    } finally {
        try { if ($response) { $response.Dispose() } }
        finally { Write-SdkDownloadProgress -Completed }
    }
}

function Open-VerifiedArchive($Release, [string]$Work) {
    $errors = @()
    foreach ($url in $Release.Url, ('https://gh-proxy.com/' + $Release.Url)) {
        $zip = Join-Path $Work 'download.zip'
        $stream = $null
        try {
            Save-SdkArchive $url $zip $Release.Bytes
            Write-Host '正在校验下载文件的大小和 SHA-256…'
            $stream = [IO.File]::OpenRead($zip)
            if ($stream.Length -ne $Release.Bytes -or (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash -ne $Release.Sha256) {
                throw '压缩包大小或 SHA-256 与内置的官方发布记录不符。'
            }
            $stream.Position = 0
            return $stream # keep the verified file locked through extraction
        } catch {
            if ($stream) { $stream.Dispose() }
            [IO.File]::Delete($zip) # no resuming/splicing partial direct and proxy downloads
            $errors += $_.Exception.Message
            if ($errors.Count -eq 1) { Write-Warning "官方 GitHub 下载失败：$($errors[0]) 改用 gh-proxy.com 重试一次。" }
        }
    }
    throw "NVIDIA 组件未安装：官方 GitHub 和代理均失败。直连：$($errors[0]) 代理：$($errors[1])"
}

function Expand-SdkFiles($Release, $Stream, [string]$Stage) {
    Add-Type -AssemblyName System.IO.Compression
    $archive = [IO.Compression.ZipArchive]::new($Stream, [IO.Compression.ZipArchiveMode]::Read, $true)
    try {
        foreach ($name in @($Release.Licenses.Keys) + @($Release.Dlls.Keys)) {
            $entryName = if ($Release.Licenses.Contains($name)) { $Release.Licenses[$name][0] } else { "bin/x64/$name" }
            $entry = $archive.GetEntry($entryName)
            if (-not $entry -or $entry.Length -le 0) { throw "官方包缺少必需的文件：$entryName" }
            $src = $entry.Open()
            try {
                $dst = [IO.File]::Open((Join-Path $Stage $name), 'CreateNew', 'Write', 'None')
                try { $src.CopyTo($dst) } finally { $dst.Dispose() }
            } finally { $src.Dispose() }
        }
    } finally { $archive.Dispose() }
}

function Assert-SdkFiles($Release, [string]$Directory) {
    foreach ($name in @($Release.Licenses.Keys) + @($Release.Dlls.Keys)) {
        $path = Join-Path $Directory $name
        $file = [IO.FileInfo]::new($path)
        if (-not $file.Exists -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw "文件缺失或不是常规文件：$name" }
        if ($Release.Licenses.Contains($name)) {
            if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $Release.Licenses[$name][1]) { throw "许可证校验失败：$name" }
        } else {
            if ($file.Length -ne $Release.Dlls[$name]) { throw "DLL 大小校验失败：$name" }
            $sig = Get-AuthenticodeSignature -LiteralPath $path -ErrorAction Stop
            if ($sig.Status -ne 'Valid' -or $sig.SignatureType -ne 'Authenticode' -or -not $sig.SignerCertificate -or
                -not [string]::Equals($sig.SignerCertificate.GetNameInfo('SimpleName', $false), 'NVIDIA Corporation', [StringComparison]::OrdinalIgnoreCase)) {
                throw "DLL 缺少有效的 NVIDIA Authenticode 发布者签名：$name"
            }
        }
    }
}

function Publish-SdkFiles($Release, [string]$Stage, [string]$Bin, [string]$Backup) {
    if (-not [IO.Directory]::Exists($Bin)) {
        [IO.Directory]::Move($Stage, $Bin) # same volume, expose the entire new installation at once
        return
    }
    # -BinDir may contain unrelated user data. Rename only allowlisted regular files;
    # never swap/delete the user's whole directory. Restore old bytes on a sharing/IO error.
    [void][IO.Directory]::CreateDirectory($Backup)
    $saved = @(); $published = @()
    try {
        foreach ($name in @($Release.Licenses.Keys) + @($Release.Dlls.Keys)) {
            $path = Join-Path $Bin $name
            if ([IO.File]::Exists($path)) {
                if ([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReparsePoint) { throw "拒绝替换链接：$path" }
                [IO.File]::Move($path, (Join-Path $Backup $name))
                $saved += $name
            }
            [IO.File]::Move((Join-Path $Stage $name), $path)
            $published += $name
        }
    } catch {
        $cause = $_.Exception.Message
        $restoreErrors = @()
        foreach ($name in $published) {
            try { [IO.File]::Delete((Join-Path $Bin $name)) } catch { $restoreErrors += $_.Exception.Message }
        }
        foreach ($name in $saved) {
            try { [IO.File]::Move((Join-Path $Backup $name), (Join-Path $Bin $name)) } catch { $restoreErrors += $_.Exception.Message }
        }
        if ($restoreErrors) { throw "安装失败且无法完全还原，请保留备份 $Backup 并关闭占用文件的程序。原因：$cause；$($restoreErrors -join '；')" }
        throw "安装失败，已还原原目录：$cause"
    }
}

function Install-Sdk($Release, [string]$Bin, [switch]$Probe) {
    Write-Host "DLL 目录：$Bin"
    if ($Probe) {
        # Compatibility: this is an offline runtime/path probe, NOT a trust verdict. Do not call
        # WinTrust here (certificate retrieval can use the network), or create locks/directories.
        $missing = @($Release.Dlls.Keys | Where-Object { -not [IO.File]::Exists((Join-Path $Bin $_)) })
        if ($missing) { throw "缺少文件：$($missing -join '、')" }
        Write-Host '运行所需 DLL 均存在（仅检查路径，未验证签名）。'
        return
    }

    # Serialize installers (including their completeness checks), not game processes.
    $Bin = [IO.Path]::GetFullPath($Bin)
    if ($Bin -ne [IO.Path]::GetPathRoot($Bin)) { $Bin = $Bin.TrimEnd('\', '/') }
    $pathKey = $Bin.ToUpperInvariant()
    $sha = [Security.Cryptography.SHA256]::Create()
    try { $key = [BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($pathKey))) } finally { $sha.Dispose() }
    $mutex = [Threading.Mutex]::new($false, "Local\VIctory-SDK-$key")
    $owned = $false
    try {
        try { $owned = $mutex.WaitOne(0) } catch [Threading.AbandonedMutexException] { $owned = $true }
        if (-not $owned) { throw '此目录已有 NVIDIA 组件安装任务，请稍后重试。' }
        try { Assert-SdkFiles $Release $Bin; Write-Host 'DLL 和许可证已验证，无需下载。'; return }
        catch { Write-Verbose "需要安装完整 SDK：$($_.Exception.Message)" }

        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
        Write-Host '下载 NVIDIA Streamline v2.14.16 完整 x64 包（276,016,170 字节，约 263 MiB）；文件受 NVIDIA 许可证约束。'
        $base = if ([IO.Directory]::Exists($Bin)) { $Bin } else { [IO.Path]::GetDirectoryName($Bin) }
        $work = Join-Path $base ('.victory-sdk-' + [Guid]::NewGuid().ToString('N'))
        $stage = Join-Path $work 'verified'
        $backup = Join-Path $work 'previous'
        $committed = $false
        [void][IO.Directory]::CreateDirectory($stage)
        try {
            $stream = Open-VerifiedArchive $Release $work
            try {
                Write-Host '下载校验通过，正在解包并验证许可证和 DLL 签名…'
                Expand-SdkFiles $Release $stream $stage
            } finally { $stream.Dispose() }
            Assert-SdkFiles $Release $stage
            Publish-SdkFiles $Release $stage $Bin $backup
            $committed = $true
        } finally {
            # Keep recovery copies only if restoration itself failed (e.g. disk/ACL failure).
            if ($committed -or -not [IO.Directory]::Exists($backup) -or [IO.Directory]::GetFileSystemEntries($backup).Length -eq 0) {
                Remove-Item -LiteralPath $work -Recurse -Force
            }
        }
        Write-Host 'NVIDIA DLL 和许可证已全部验证并安装。'
    } finally {
        if ($owned) { $mutex.ReleaseMutex() }
        $mutex.Dispose()
    }
}

# Dot-sourcing defines helpers for the isolated offline tests; command-line entry always uses the pins above.
if ($MyInvocation.InvocationName -ne '.') {
    try { Install-Sdk (Get-SdkRelease) (Resolve-SdkBin $To $BinDir) -Probe:$CheckOnly }
    catch { throw "NVIDIA 组件检查或安装失败：$($_.Exception.Message)" }
}
