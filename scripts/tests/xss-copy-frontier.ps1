# Synthetic data only. Missing observations must not turn into zero latencies.
$ErrorActionPreference='Stop'
$script=Join-Path $PSScriptRoot '../xss-copy-frontier.ps1'
$f=[IO.Path]::GetTempFileName()
try {
    @('copy source frontier: queued_writer_fence=Some(21) start_pc_us=Some(100) first_seen_ready_us=Some(10)',
      'fill wait witness: wait_us=30',
      'direct compare timing: interval=2 flight_fence=21 compared_pieces=4 gpu_us=3 end_pc_us=Some(106)',
      'direct compare timing: interval=1 flight_fence=19 compared_pieces=3 gpu_us=2 end_pc_us=None',
      'copy source frontier: queued_writer_fence=Some(20) start_pc_us=Some(75) first_seen_ready_us=None',
      'fill wait witness: wait_us=15', 'consumer audit topology complete') | Set-Content -LiteralPath $f
    $r=& $script -Log $f
    if ($r.intervals.Count -ne 2 -or $r.intervals[0].gpu_compare_stage_us -ne 2 -or $r.waits[0].wait_end_minus_compare_end_us -ne 24 -or $null -ne $r.waits[1].compare_end_from_wait_start_us -or $null -ne $r.waits[1].producer_compare_us) {throw 'Incorrect fence correlation'}
    Add-Content -LiteralPath $f -Value 'direct compare timing: interval=2 flight_fence=21 compared_pieces=4 gpu_us=2 end_pc_us=None'
    $failed=$false;try{$null=& $script -Log $f}catch{$failed=$true};if(!$failed){throw 'Duplicate accepted'}
    Set-Content -LiteralPath $f -Value 'fill wait witness: wait_us=20';$failed=$false
    try{$null=& $script -Log $f}catch{$failed=$true};if(!$failed){throw 'Unpaired wait accepted'}
    'copy frontier summary: synthetic checks passed'
} finally {Remove-Item -LiteralPath $f}
