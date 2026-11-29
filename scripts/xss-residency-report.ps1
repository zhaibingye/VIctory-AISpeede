#requires -Version 7.0
<#
.SYNOPSIS
Summarize periodic residency and render reports in one existing local text log.
.DESCRIPTION
Use once per independently verified scene and run. -From and -To are optional
ISO 8601 timestamps WITH an offset; the window includes From and excludes To.
With no bounds this summarizes the whole file, not necessarily a single scene.
Frame and room reports in the window are counted independently: no nearest-line
pairing, interpolation, per-frame percentiles or FPS attribution. Undated
reports are excluded when bounds are set. A truncated periodic report only
contributes to the medians of the fields actually present.

If known for THIS run, pass its explicit VICTORY_TEXTURE_BUDGET_MB setting as
-TextureBudgetMiB. This is a texture-copies setting, not a DXGI budget or card
nameplate. It suppresses room_terms logging; its presence in the current shell
is not evidence about the run. Missing reports alone never identify an override.

Returns one summary object (pipe to ConvertTo-Json -Depth 6 for serialization).
Memory ranges are printed values in MiB (host.rs shifts bytes right by 20).
DXGI local budget/use include both room records and standalone host.rs DXGI
snapshots. The remaining ranges, raw-vs-line counts and decision counts use
only room records. Decision counts are disjoint; the two no-room decisions
are broken down further in apparent_no_room_basis. Reserves are estimates of
future needs, not DXGI CurrentReservation, nor proof of actual eviction.
Frame MB are decimal (bytes / 1e6); medians weight each observed report once.
.EXAMPLE
./scripts/xss-residency-report.ps1 -Log ./run.log -From '2026-01-01T01:00:00Z' -To '2026-01-01T01:01:00Z'
#>
param(
    [Parameter(Mandatory)][string]$Log,
    [string]$From,
    [string]$To,
    [ValidateRange(0,17592186044415)][long]$TextureBudgetMiB
)
$ErrorActionPreference = 'Stop'
$inv = [Globalization.CultureInfo]::InvariantCulture
$stampPattern = '\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,7})?(?:Z|[+-]\d{2}:\d{2})'
function Read-Stamp([string]$text) {
    $stamp = [DateTimeOffset]::MinValue
    if ($text -cmatch "^$stampPattern\z" -and
        [DateTimeOffset]::TryParse($text, $inv, [Globalization.DateTimeStyles]::None, [ref]$stamp)) { $stamp }
}
$bounded = $PSBoundParameters.ContainsKey('From') -or $PSBoundParameters.ContainsKey('To')
if ($bounded) {
    $start = Read-Stamp $From; $end = Read-Stamp $To
    if ($null -eq $start -or $null -eq $end -or $end -le $start) { throw 'Supply an increasing pair of ISO timestamps with offsets.' }
}
$hasOverride = $PSBoundParameters.ContainsKey('TextureBudgetMiB')

function Open-LocalLog {
    # Use literal filesystem names only. Check components from the root so a
    # mapped network drive or junction/symlink to a share is not opened.
    try {
        if ($Log -match '^(?:[\\/]{2}|[a-z][a-z0-9+.-]*://)' -or $PWD.Provider.Name -ne 'FileSystem') { throw 'Not local' }
        $path = [IO.Path]::GetFullPath($Log, $PWD.ProviderPath)
        $root = [IO.Path]::GetPathRoot($path)
        if ($root -match '^[\\/]{2}' -or ($IsWindows -and ([IO.DriveInfo]::new($root)).DriveType -eq 'Network')) { throw 'Not local' }
        $part = $root
        foreach ($name in $path.Substring($root.Length).Split([IO.Path]::DirectorySeparatorChar)) {
            $part = [IO.Path]::Combine($part, $name)
            if ([IO.File]::GetAttributes($part) -band [IO.FileAttributes]::ReparsePoint) { throw 'Not a regular path' }
        }
        [IO.File]::OpenText($path)
    } catch { throw 'Cannot open the log. Supply a readable regular file on local storage.' }
}

function New-Range { [ordered]@{reports=0; min=$null; max=$null} }
function Add-Range($range, [long]$value) {
    if (!$range.reports -or $value -lt $range.min) { $range.min = $value }
    if (!$range.reports -or $value -gt $range.max) { $range.max = $value }
    $range.reports++
}
# u64 byte values shifted right by 20, printed without separators. The
# displayed weighed sum is computed AFTER shifting and saturating subtraction.
$uint = '[0-9]{1,14}'
$number = '[0-9]+(?:\.[0-9]+)?'
$roomTag = "the texture queue's room:"
$roomPattern = $roomTag + " (?<used>$uint) MB in use - (?<free>$uint) MB free in texture blocks \+ " +
    "(?<buffers>$uint) MB kept for card copies of title buffers \+ (?<targets>$uint) MB kept for render targets = " +
    "(?<weighed>[0-9]{1,15}) MB against a line of (?<line>$uint) MB \($number % of a budget of (?<budget>$uint) MB\): " +
    '(?<decision>room|no room, new textures wait|no room in the texture blocks and none for a new block, new textures wait)\s*\z'
$videoTag = 'video memory as the system counts it,'
$videoPattern = "the card's own: budget (?<budget>$uint) MB, in use (?<used>$uint) MB,"
$mib = [ordered]@{}
foreach ($key in 'budget','used','free','buffers','targets','weighed','line') { $mib[$key] = New-Range }
$decisions = [ordered]@{room=0; no_room=0; no_room_block_gate=0}
$raw = [ordered]@{below=0; above=0; same_mib_bin=0; unknown=0}
$basis = [ordered]@{usage_after_free=0; estimated_reserves=0; block_gate=0; rounded_or_ambiguous=0; unknown=0}
function Get-NoRoomBasis($m) {
    $d = [long]$m.used - [long]$m.free
    $line = [long]$m.line
    $sum = [Math]::Max(0L, $d) + [long]$m.buffers + [long]$m.targets
    $blockGate = $m.decision.StartsWith('no room in')
    if (!$line -or $line -gt [long]$m.budget -or $sum -ne [long]$m.weighed -or $blockGate -ne ($sum -lt $line)) { return 'unknown' }
    if ($blockGate) { return 'block_gate' } # Explicit host.rs verdict, not a reserve attribution.

    # Each byte term lies in [printed, printed+1) MiB. The net before reserves
    # is max(used-free,0); even raw use OVER the line need not suffice after
    # this credit. Compare conservative bounds to the whole line bin, never
    # resolve the same bin by trusting '=' in the printed arithmetic. The
    # host may also resample terms internally, so this is apparent, not causal.
    $netLow = [Math]::Max(0L, $d - 1)
    if ($netLow -ge $line + 1) { return 'usage_after_free' }
    if ($d + 1 -le $line -and $netLow + [long]$m.buffers + [long]$m.targets -ge $line + 1) { return 'estimated_reserves' }
    'rounded_or_ambiguous'
}

$framePatterns = [ordered]@{
    rendered_fps = "(?<!\S)($number) fps,"
    ms_per_frame = ", ($number) ms/frame\b"
    preparing_ms_per_frame = "ms/frame \(($number) preparing:"
    host_copy_ms_per_frame = "\bcopies ($number) ms"
    host_copy_mb_per_frame = "\bcopies $number ms ($number) MB"
    texture_ms_per_frame = "\btextures ($number) ms"
    texture_mb_per_frame = "\btextures $number ms ($number) MB"
    gpu_ms_per_frame = "; ($number) on the GPU"
    copyback_ms_per_frame = "; ($number) copying back"
    copyback_mb_per_frame = "\bcopying back ($number) MB\)"
    draws_per_frame = "\), ($number) draws/frame\b"
}
$cardPatterns = [ordered]@{
    card_upload_mb_per_frame = "per frame: ($number) MB sent up in "
    card_fetch_mb_per_frame = "of them fetched \(($number) MB\)"
}
$values = @{}
foreach ($key in @($framePatterns.Keys) + @($cardPatterns.Keys)) { $values[$key] = [Collections.Generic.List[double]]::new() }
function Add-Fields($text, $patterns) {
    foreach ($key in $patterns.Keys) {
        if ($text -cmatch $patterns[$key]) {
            $v = [double]::Parse($Matches[1], $inv)
            if ([double]::IsFinite($v)) { $values[$key].Add($v) }
        }
    }
}

$rooms = $badRoom = $videos = $badVideo = $frames = $cards = $undated = 0
$reader = Open-LocalLog
try {
    while ($null -ne ($text = $reader.ReadLine())) {
        if ($text.Contains("`e")) { $text = $text -creplace '\x1b\[[0-?]*[ -/]*[@-~]', '' }
        $kind = if ($text.Contains($roomTag)) { 'room' }
                elseif ($text.Contains($videoTag)) { 'video' }
                elseif ($text.Contains(' fps, ') -and $text.Contains(' ms/frame')) { 'frame' }
                elseif ($text.Contains("host copies in the card's memory:") -and $text.Contains('per frame:')) { 'card' }
                else { continue }
        if ($bounded) {
            $time = if ($text -cmatch "^\s*($stampPattern)\s") { Read-Stamp $Matches[1] }
            if ($null -eq $time) { $undated++; continue }
            if ($time -lt $start -or $time -ge $end) { continue }
        }
        switch ($kind) {
            room {
                if ($text -cnotmatch $roomPattern) { $badRoom++; break }
                $m = $Matches; $rooms++
                foreach ($key in $mib.Keys) { Add-Range $mib[$key] $m[$key] }
                $relation = if ([long]$m.line -eq 0 -or [long]$m.line -gt [long]$m.budget) { 'unknown' }
                    elseif ([long]$m.used -lt [long]$m.line) { 'below' }
                    elseif ([long]$m.used -gt [long]$m.line) { 'above' } else { 'same_mib_bin' }
                $raw[$relation]++
                if ($m.decision -eq 'room') { $decisions.room++ }
                else {
                    if ($m.decision.StartsWith('no room in')) { $decisions.no_room_block_gate++ } else { $decisions.no_room++ }
                    $basis[(Get-NoRoomBasis $m)]++
                }
            }
            video {
                if ($text -cnotmatch $videoPattern) { $badVideo++; break }
                $videos++
                foreach ($key in 'budget','used') { Add-Range $mib[$key] $Matches[$key] }
            }
            frame { $frames++; Add-Fields $text $framePatterns }
            card  { $cards++; Add-Fields $text $cardPatterns }
        }
    }
} catch { throw 'Could not read or summarize the local log.' }
finally { $reader.Dispose() }

$medians = [ordered]@{}
foreach ($key in @($framePatterns.Keys) + @($cardPatterns.Keys)) {
    $series = $values[$key]; $n = $series.Count
    $median = if ($n) {
        $series.Sort(); $mid = $n -shr 1
        if ($n % 2) { $series[$mid] } else { $series[$mid-1]/2 + $series[$mid]/2 }
    }
    $medians[$key] = [ordered]@{reports=$n; median=$median}
}
[pscustomobject][ordered]@{
    from_inclusive = if ($bounded) { $start.ToUniversalTime().ToString('o') }
    to_exclusive = if ($bounded) { $end.ToUniversalTime().ToString('o') }
    undated_reports_excluded = $undated
    room_evidence = if ($rooms -and $hasOverride) { 'room_reports_conflict_with_declared_override' }
        elseif ($rooms) { 'room_reports' } elseif ($badRoom) { 'unusable_room_reports' }
        elseif ($hasOverride) { 'declared_override_no_room_reports' } else { 'unknown_no_room_reports' }
    declared_texture_budget_mib = if ($hasOverride) { $TextureBudgetMiB }
    room_reports = $rooms; malformed_room_reports = $badRoom
    dxgi_snapshot_reports = $videos; malformed_dxgi_snapshot_reports = $badVideo
    memory_mib = [ordered]@{
        dxgi_local_budget=$mib.budget; dxgi_local_use=$mib.used; texture_queue_line=$mib.line
        free_in_texture_blocks=$mib.free; estimated_buffer_reserve=$mib.buffers; estimated_target_reserve=$mib.targets
        displayed_weighted_use=$mib.weighed
    }
    logged_decisions = $decisions; raw_use_vs_queue_line = $raw; apparent_no_room_basis = $basis
    frame_reports = $frames; card_reports = $cards; periodic_report_medians = $medians
    interpretation = 'Queue snapshots are not a physical capacity or hard cap. Occupancy alone does not establish frame-rate impact. Medians describe periodic reports in the selected window, not individual frames.'
}
