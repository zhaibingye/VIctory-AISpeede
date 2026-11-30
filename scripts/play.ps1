# Starts the title with the settings this fork is played with (README.md, "How to run it").
#   scripts\play.ps1 -Exe <path of your own copy's executable>
# -SeriesS      explicitly select Series S, overriding the saved F1 profile
# -Safe         turn off thin lists, ahead uploads and two timing optimizations
# -RayTracing   explicitly enable the title's BVH ray tracing for this launch
# -Build        target\diag (the default) or target\release
# -More         other settings: -More @{VICTORY_PANEL='1'}
# Run it from a normal window, not as administrator: the driver then keeps its shader cache elsewhere.
param(
    [Parameter(Mandatory)][string]$Exe,
    [switch]$SeriesS,
    [switch]$Safe,
    [switch]$RayTracing,
    [ValidateSet('diag', 'release')][string]$Build = 'diag',
    [hashtable]$More = @{}
)
$settings = @{}
if ($Safe) {
    $settings.VICTORY_UNDER_WIDE = '0'; $settings.VICTORY_LAND_ECHO = '0'
    $settings.VICTORY_THIN = '0'; $settings.VICTORY_UPLOAD_AHEAD = '0'
}
if ($RayTracing) { $settings.VICTORY_BVH_BUILDER = '1' }
foreach ($k in $More.Keys) { $settings[$k] = $More[$k] }

$victory = Join-Path $PSScriptRoot "..\target\$Build\victory.exe"
if (-not (Test-Path $victory)) { Write-Host "No $victory. Build it first (README.md)."; return }
if (-not (Test-Path $Exe)) { Write-Host "No $Exe."; return }
$Exe = (Resolve-Path -LiteralPath $Exe).Path
$launch = @('play', $Exe)
if ($SeriesS) { $launch += '--series-s' }
foreach ($k in $settings.Keys) { $launch += @('--set', "$k=$($settings[$k])") }
Push-Location (Join-Path $PSScriptRoot '..')   # victory.toml is looked for here
try { & $victory @launch } finally { Pop-Location }
