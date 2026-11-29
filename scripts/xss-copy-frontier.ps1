# Summarize one completed, scene-verified audit; never reads guest assets or emits addresses.
# GPU intervals are attributed to the Present window in which the compare was recorded.
param([Parameter(Mandatory)][string]$Log)
$ErrorActionPreference='Stop'
$stamps=@{}; $groups=@{}; $waits=[Collections.Generic.List[object]]::new(); $pending=$null
$marker=$false
$reader=[IO.File]::OpenText((Resolve-Path -LiteralPath $Log).Path)
try { while ($null -ne ($line=$reader.ReadLine())) {
    if ($line.Contains('consumer audit topology complete')) { $marker=$true; continue }
    if ($line -match 'direct compare timing: interval=(\d+) flight_fence=(\d+) compared_pieces=(\d+) gpu_us=(\d+) end_pc_us=(Some\((-?\d+)\)|None)') {
        $phase=$Matches[1]; $fence=$Matches[2]; $pieces=[long]$Matches[3]; $us=[long]$Matches[4]
        $end=if ($Matches[5] -ne 'None') { [long]$Matches[6] } else { $null }
        if ($stamps.ContainsKey($fence)) { throw 'Duplicate compare timestamp for a flight' }
        $stamps[$fence]=@{end=$end; us=$us}
        if (!$groups.ContainsKey($phase)) { $groups[$phase]=@{passes=0;pieces=0L;us=0L} }
        $g=$groups[$phase]; $g.passes++; $g.pieces+=$pieces; $g.us+=$us
    } elseif ($line.Contains('copy source frontier:')) {
        if ($null -ne $pending) { throw 'Incomplete preceding CPU wait' }
        if ($line -notmatch 'queued_writer_fence=(Some\((\d+)\)|None) start_pc_us=(Some\((-?\d+)\)|None) first_seen_ready_us=(Some\((\d+)\)|None)') { throw 'Missing calibrated frontier fields' }
        $pending=@{f=$Matches[2]; start=if($Matches[3] -ne 'None'){[long]$Matches[4]}else{$null};
                   seen=if($Matches[5] -ne 'None'){[long]$Matches[6]}else{$null}}
    } elseif ($line -match 'fill wait witness: wait_us=(\d+)') {
        if ($null -eq $pending) { throw 'Unpaired submission wait' }
        $pending.wait=[long]$Matches[1]; $waits.Add($pending); $pending=$null
    }
} } finally { $reader.Dispose() }
if (!$marker -or $null -ne $pending -or !$waits.Count) { throw 'Incomplete audit or no witnessed waits' }
# Never match by proximity: a writer recorded before the audit has no timestamp.
$rows=@(foreach ($w in $waits) {
    $s=if ($null -ne $w.f) { $stamps[$w.f] } else { $null }
    $dt=if ($null -ne $s.end -and $null -ne $w.start) { $s.end-$w.start } else { $null }
    [pscustomobject]@{wait_us=$w.wait; producer_compare_us=$s.us; compare_end_from_wait_start_us=$dt;
        relay_first_saw_fence_us=$w.seen; wait_end_minus_compare_end_us=if ($null -ne $dt){$w.wait-$dt}else{$null}}
})
[pscustomobject]@{intervals=@(foreach ($phase in $groups.Keys|Sort-Object {[int]$_}) {
    $g=$groups[$phase]; [pscustomobject]@{record_interval=[int]$phase; completed_compare_lists=$g.passes; pieces=$g.pieces; gpu_compare_stage_us=$g.us}
}); waits=$rows}
