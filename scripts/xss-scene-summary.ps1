# Summarize an ALREADY verified stationary scene in an isolated run. This
# reads only text counters; it neither launches a title nor certifies images.
param([Parameter(Mandatory)][string]$Run,
      [Parameter(Mandatory)][double]$FromSeconds,
      [Parameter(Mandatory)][double]$ToSeconds,
      [string]$Log)
$ErrorActionPreference = 'Stop'
$inv = [Globalization.CultureInfo]::InvariantCulture
if (!([double]::IsFinite($FromSeconds) -and [double]::IsFinite($ToSeconds)) -or
    $FromSeconds -lt 0 -or $ToSeconds -le $FromSeconds) { throw 'Invalid scene window' }
$first = Get-Content -LiteralPath (Join-Path $Run 'input-events.txt') -TotalCount 1
if ($first -notmatch '^(\S+) A\b') { throw 'Missing A time origin' }
$t = [DateTimeOffset]::Parse($Matches[1],$inv)
$min = $t.AddSeconds($FromSeconds); $max = $t.AddSeconds($ToSeconds)
function Median($values) {
    $sorted = @($values | Sort-Object)
    if (!$sorted.Count) { return $null }
    ($sorted[[int][math]::Floor(($sorted.Count-1)/2)] + $sorted[[int][math]::Floor($sorted.Count/2)]) / 2
}
$frames = [Collections.Generic.List[double[]]]::new()
$traffic = [Collections.Generic.List[double[]]]::new()
$runPath = (Resolve-Path -LiteralPath $Run).Path
$logPath = if ($Log) { (Resolve-Path -LiteralPath $Log).Path } else { Join-Path $runPath 'victory-run.log' }
$relative = [IO.Path]::GetRelativePath($runPath, $logPath)
if ([IO.Path]::IsPathRooted($relative) -or ($relative -split '[\\/]')[0] -eq '..') {
    throw 'The log must belong to the selected isolated run'
}
foreach ($line in [IO.File]::ReadLines($logPath)) {
    $isFrame = $line.Contains(' draws/frame,'); $isCard = $line.Contains(' pieces compared on the card,')
    if (!$isFrame -and !$isCard) { continue }
    $stamp = [DateTimeOffset]::Parse(($line -split ' ',2)[0],$inv)
    if ($stamp -lt $min -or $stamp -gt $max) { continue }
    if ($isFrame -and $line -match '([\d.]+) fps, ([\d.]+) ms/frame \(.*?copies [\d.]+ ms ([\d.]+) MB, textures [\d.]+ ms ([\d.]+) MB; .*?copying back ([\d.]+) MB\), ([\d.]+) draws/frame') {
        $frames.Add([double[]](1..6 | ForEach-Object { [double]::Parse($Matches[$_],$inv) }))
    } elseif ($isCard -and $line -match '([\d.]+) MB sent up in .*?of them fetched \(([\d.]+) MB\)') {
        $traffic.Add([double[]]@([double]::Parse($Matches[1],$inv),[double]::Parse($Matches[2],$inv)))
    }
}
if ($frames.Count -lt 3) { throw 'Missing comparable frame reports' }
$mem = @(Import-Csv -LiteralPath (Join-Path $Run 'host-memory-samples.csv') | Where-Object {
    $stamp = [DateTimeOffset]::Parse($_.time,$inv); $stamp -ge $min -and $stamp -le $max
})
if (!$mem.Count) { throw 'Missing memory samples' }
# Medians of periodic reports are not per-frame percentiles. Host copies
# include title copies/fills/refresh; GPU counters cover card buffers only.
[pscustomobject]@{
    from_s = $FromSeconds; to_s = $ToSeconds; frame_reports = $frames.Count; card_reports = $traffic.Count
    rendered_fps = Median ($frames | ForEach-Object { $_[0] }); ms_per_frame = Median ($frames | ForEach-Object { $_[1] })
    host_copy_mb_frame = Median ($frames | ForEach-Object { $_[2] }); texture_mb_frame = Median ($frames | ForEach-Object { $_[3] })
    copyback_mb_frame = Median ($frames | ForEach-Object { $_[4] }); draws_frame = Median ($frames | ForEach-Object { $_[5] })
    card_upload_mb_frame = Median ($traffic | ForEach-Object { $_[0] }); card_fetch_mb_frame = Median ($traffic | ForEach-Object { $_[1] })
    private_peak_mib = ($mem | ForEach-Object { [long]$_.private_mib } | Measure-Object -Maximum).Maximum
}
