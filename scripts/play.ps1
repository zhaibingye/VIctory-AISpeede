# 使用 play 启动游戏：scripts\play.ps1 -Exe "自己的游戏入口路径"
# -SeriesS 指定 Series S；-RayTracing 为本次启动开启 BVH 光追。
# -Test 使用普通启动设置并请求 FSR 2×；正式默认不启用插帧。
# -Build 可选 diag（默认）或 release；-More @{VICTORY_PANEL='1'} 可传入其他设置。
param(
    [Parameter(Mandatory)][string]$Exe,
    [switch]$SeriesS,
    [switch]$RayTracing,
    [switch]$Test,
    [ValidateSet('diag', 'release')][string]$Build = 'diag',
    [hashtable]$More = @{}
)
$settings = @{}
if ($RayTracing) { $settings.VICTORY_BVH_BUILDER = '1' }
foreach ($k in $More.Keys) { $settings[$k] = $More[$k] }

function Resolve-LaunchFile([string]$Path, [string]$Hint) {
    try { $item = Get-Item -LiteralPath $Path -ErrorAction Stop }
    catch { throw "${Hint}：${Path}。$($_.Exception.Message)" }
    if ($item -isnot [IO.FileInfo]) { throw "${Hint}：${Path}（不是文件）。" }
    $item.FullName
}

$ErrorActionPreference = 'Stop'
# Even if configured to throw for native failures in PowerShell 7, return the child's actual exit code.
$PSNativeCommandUseErrorActionPreference = $false
$victory = Join-Path $PSScriptRoot "..\target\$Build\victory.exe"
try {
    $victory = Resolve-LaunchFile $victory '无法访问启动器，请先构建对应版本'
    $Exe = Resolve-LaunchFile $Exe '无法访问游戏入口，请检查 -Exe 路径'
    $launch = @('play', $Exe)
    if ($SeriesS) { $launch += '--series-s' }
    if ($Test) { $launch += @('--framegen', '2', '--fg-type', 'fsr') }
    foreach ($k in $settings.Keys) { $launch += @('--set', "$k=$($settings[$k])") }
    Push-Location -LiteralPath (Join-Path $PSScriptRoot '..')   # victory.toml is looked for here
    try {
        & $victory @launch
        $code = $LASTEXITCODE
    } finally { Pop-Location }
} catch {
    [Console]::Error.WriteLine("游戏启动失败：$($_.Exception.Message)")
    exit 1
}
if ($code -ne 0) { [Console]::Error.WriteLine("VIctory 未能正常运行。启动器：$victory，退出码：$code。请查看上方错误。") }
exit $code
