# 从 NVIDIA 的 GitHub 发布页取得可选 DLL 和许可证。未请求 DLSS 或帧生成时无需运行。
[CmdletBinding(DefaultParameterSetName='Sdk')]
param(
    [string]$StreamlineTag = 'v2.14.16',
    # 保留 -To 的含义：SDK 根目录，非 DLL 目录。
    [Parameter(ParameterSetName='Sdk')][string]$To,
    [Parameter(ParameterSetName='Bin')][string]$BinDir,
    # 离线检查，不创建目录或连接网络。
    [switch]$CheckOnly
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
if (-not $To -and -not $BinDir) { $BinDir = $env:VICTORY_STREAMLINE_DIR }
if ($BinDir) {
    $bin = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($BinDir)
    # Explicit DLL directory; no SDK parent hierarchy is required.
} else {
    if (-not $To) {
        if ($env:LOCALAPPDATA -notmatch '^(?:[A-Za-z]:[\\/]|\\\\)') {
            throw '无法确定安装位置：请设置 LOCALAPPDATA，或用 -To 指定 SDK 根目录。'
        }
        $To = Join-Path $env:LOCALAPPDATA 'victory\nvidia-sdk'
    }
    $sdk = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($To)
    $sl = Join-Path $sdk 'Streamline'
    $bin = Join-Path $sl 'bin\x64'
}
$license = Join-Path $bin 'Streamline.license.txt'
# What is loaded when the game runs: Streamline's interposer and plugins, DLSS and the frame generation model.
$dlls = 'sl.interposer.dll', 'sl.common.dll', 'sl.dlss.dll', 'sl.dlss_g.dll', 'sl.reflex.dll', 'sl.pcl.dll', 'nvngx_dlss.dll', 'nvngx_dlssg.dll'

# One file from a URL, with curl's progress line where Windows has curl (it has since Windows 10 1803).
function Get-File([string]$Url, [string]$To) {
    New-Item -ItemType Directory -Force (Split-Path $To) | Out-Null
    $part = "$To.part"
    if (Get-Command curl.exe -ErrorAction SilentlyContinue) {
        & curl.exe --location --fail --silent --show-error --progress-bar --output $part $Url
        if ($LASTEXITCODE -ne 0) { Remove-Item $part -ErrorAction SilentlyContinue; throw "下载失败：$Url" }
    } else {
        Invoke-WebRequest -Uri $Url -OutFile $part -UseBasicParsing -ErrorAction Stop
    }
    Move-Item $part $To -Force
}

# Bytes first..last of a URL.
function Get-Range([string]$Url, [long]$First, [long]$Last) {
    $q = [Net.HttpWebRequest]::Create($Url)
    $q.UserAgent = 'get-nvidia-sdks'
    $q.AddRange($First, $Last)
    $r = $q.GetResponse()
    try {
        if ([int]$r.StatusCode -ne 206) { throw '服务器不支持分段下载' }
        $m = New-Object IO.MemoryStream
        $r.GetResponseStream().CopyTo($m)
        , $m.ToArray()
    } finally { $r.Close() }
}

# Takes the named files out of a zip on a server without downloading the whole zip: its directory is at
# its end, and each file in it can be asked for by its place. $Want: a regex on the paths in the zip.
# Copy only the selected files into the DLL folder.
function Get-FromZip([string]$Url, [string]$Want) {
    # Where the file really is (the download address redirects), and how long it is.
    $h = [Net.HttpWebRequest]::Create($Url); $h.Method = 'HEAD'; $h.UserAgent = 'get-nvidia-sdks'
    $r = $h.GetResponse(); $real = $r.ResponseUri.AbsoluteUri; $length = $r.ContentLength; $r.Close()
    $tailLen = [Math]::Min($length, 2MB)
    $tail = Get-Range $real ($length - $tailLen) ($length - 1)
    $end = -1
    for ($i = $tail.Length - 22; $i -ge 0; $i--) {
        if ($tail[$i] -eq 0x50 -and $tail[$i + 1] -eq 0x4b -and $tail[$i + 2] -eq 5 -and $tail[$i + 3] -eq 6) { $end = $i; break }
    }
    if ($end -lt 0) { throw '未找到 ZIP 目录' }
    $dirSize = [BitConverter]::ToUInt32($tail, $end + 12)
    $dirAt = [BitConverter]::ToUInt32($tail, $end + 16)
    if ($dirAt -eq [uint32]::MaxValue) { throw '暂不支持分段读取 ZIP64 压缩包' }
    $dir = if ($dirAt -ge $length - $tailLen) {
        $from = [int]($dirAt - ($length - $tailLen)); , $tail[$from..($from + $dirSize - 1)]
    } else { Get-Range $real $dirAt ($dirAt + $dirSize - 1) }
    $got = 0
    $at = 0
    while ($at + 46 -le $dir.Length -and [BitConverter]::ToUInt32($dir, $at) -eq 0x02014b50) {
        $method = [BitConverter]::ToUInt16($dir, $at + 10)
        $packed = [BitConverter]::ToUInt32($dir, $at + 20)
        $size = [BitConverter]::ToUInt32($dir, $at + 24)
        $nameLen = [BitConverter]::ToUInt16($dir, $at + 28)
        $extraLen = [BitConverter]::ToUInt16($dir, $at + 30)
        $noteLen = [BitConverter]::ToUInt16($dir, $at + 32)
        $headerAt = [BitConverter]::ToUInt32($dir, $at + 42)
        $name = [Text.Encoding]::UTF8.GetString($dir, $at + 46, $nameLen)
        $at += 46 + $nameLen + $extraLen + $noteLen
        if ($name -notmatch $Want) { continue }
        # The file's own header (its extra field may be longer than the directory's), then its bytes.
        $piece = Get-Range $real $headerAt ($headerAt + 30 + $nameLen + 2048 + $packed - 1)
        if ([BitConverter]::ToUInt32($piece, 0) -ne 0x04034b50) { throw "缺少文件头：$name" }
        $dataAt = 30 + [BitConverter]::ToUInt16($piece, 26) + [BitConverter]::ToUInt16($piece, 28)
        if ($dataAt + $packed -gt $piece.Length) { throw "文件头超出预期长度：$name" }
        $out = [IO.MemoryStream]::new()
        if ($method -eq 0) { $out.Write($piece, $dataAt, [int]$packed) }
        elseif ($method -eq 8) {
            $in = [IO.MemoryStream]::new($piece, $dataAt, [int]$packed)
            $z = [IO.Compression.DeflateStream]::new($in, [IO.Compression.CompressionMode]::Decompress)
            $z.CopyTo($out); $z.Close()
        } else { throw "不支持 $name 的压缩方式（$method）" }
        if ($out.Length -ne $size) { throw "解压 $name 后应有 $size 字节，实际为 $($out.Length) 字节" }
        $file = [IO.Path]::GetFileName($name)
        $dest = if ($name -match '(^|/)bin/x64/') { Join-Path $bin $file } else { $license }
        New-Item -ItemType Directory -Force (Split-Path $dest) | Out-Null
        [IO.File]::WriteAllBytes($dest, $out.ToArray())
        Write-Host ("  {0}  {1:N1} MB" -f $file, ($size / 1MB))
        $got++
    }
    $got
}

Write-Host "NVIDIA Streamline $StreamlineTag（DLSS 和帧生成）"
Write-Host "DLL 目录：$bin"
function Get-Missing {
    $dlls | Where-Object { -not (Test-Path -LiteralPath (Join-Path $bin $_) -PathType Leaf) }
}
$missing = @(Get-Missing)
if (-not $missing) {
    Write-Host '文件已齐全，无需下载。'
    return
}
if ($CheckOnly) { throw "缺少文件：$($missing -join '、')" }

[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
Write-Host '从 github.com/NVIDIA-RTX/Streamline 下载（约 70 MB），文件受 NVIDIA 许可证约束。'
$url = "https://github.com/NVIDIA-RTX/Streamline/releases/download/$StreamlineTag/streamline-sdk-$StreamlineTag.zip"
$names = ($missing | ForEach-Object { [regex]::Escape($_) }) -join '|'
$want = "(^|/)bin/x64/($names|[^/]*license[^/]*\.txt)$|^([^/]+/)?license\.txt$"
try { [void](Get-FromZip $url $want) }
catch { Write-Host "分段解压失败：$($_.Exception.Message)" }
if (@(Get-Missing)) {
    Write-Host '改为下载完整压缩包（约 263 MB）……'
    $work = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString())
    New-Item -ItemType Directory -Path $work | Out-Null
    try {
        $zip = Join-Path $work 'sdk.zip'
        Get-File $url $zip
        $into = Join-Path $work 'unpacked'
        Expand-Archive -LiteralPath $zip -DestinationPath $into
        $found = Get-ChildItem -LiteralPath $into -Recurse -Filter 'sl.interposer.dll' |
            Where-Object { $_.FullName -match '\\bin\\x64\\sl\.interposer\.dll$' -and $_.FullName -notmatch '\\development\\' } |
            Select-Object -First 1
        if (-not $found) { throw '压缩包内没有 bin\x64\sl.interposer.dll。' }
        $top = Split-Path (Split-Path $found.DirectoryName)
        New-Item -ItemType Directory -Force $bin | Out-Null
        Get-ChildItem -LiteralPath $found.DirectoryName -File |
            Where-Object { $dlls -contains $_.Name -or $_.Name -match 'license.*\.txt$' } |
            Copy-Item -Destination $bin -Force
        Copy-Item -LiteralPath (Join-Path $top 'license.txt') -Destination $license -Force
    } finally {
        Remove-Item -LiteralPath $work -Recurse -Force
    }
}
$still = @(Get-Missing)
if ($still) { throw "下载后仍缺少：$($still -join '、')" }
Write-Host "许可证：$license 和 DLL 目录中的 *.license.txt。"
Write-Host '安装完成，下次启动时可使用。'
