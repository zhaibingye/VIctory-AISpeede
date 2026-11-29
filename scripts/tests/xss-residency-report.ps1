#requires -Version 7.0
# Standalone synthetic tests; no adapters, runs, network or game data needed.
$ErrorActionPreference = 'Stop'
$tool = Join-Path $PSScriptRoot '../xss-residency-report.ps1'
$file = [IO.Path]::GetTempFileName()
function Room($used, $free, $buffers, $targets, $line, $budget, $decision) {
    $sum = [Math]::Max(0L, [long]$used - $free) + $buffers + $targets
    $pct = (100.0 * $line / $budget).ToString('F1', [Globalization.CultureInfo]::InvariantCulture)
    "the texture queue's room: $used MB in use - $free MB free in texture blocks + $buffers MB kept for card copies of title buffers + $targets MB kept for render targets = $sum MB against a line of $line MB ($pct % of a budget of $budget MB): $decision"
}
function Check($condition, $issue) { if (!$condition) { throw $issue } }
function Analyze([string[]]$lines, [hashtable]$options = @{}) {
    [IO.File]::WriteAllLines($file, $lines)
    & $tool -Log $file @options
}
$no = 'no room, new textures wait'
$gate = 'no room in the texture blocks and none for a new block, new textures wait'
$oldCulture = [Threading.Thread]::CurrentThread.CurrentCulture
try {
    [Threading.Thread]::CurrentThread.CurrentCulture = [Globalization.CultureInfo]::GetCultureInfo('fr-FR')
    # Synthetic 8 GB nameplate, roughly 6 GiB in use. Neither the local budget
    # nor the queue line is the nameplate; a line may move within one scene.
    $first = "`e[2m2026-01-01T10:00:00.000000Z`e[0m  `e[32mINFO`e[0m victory_gpu::host: "
    $later = '2026-01-01T10:00:05Z  INFO victory_gpu::host: '
    $third = '2026-01-01T10:00:10Z  INFO victory_gpu::host: '
    $other = '2026-01-01T10:00:15Z  INFO victory_gpu::host: '
    $bounds = @{ From='2026-01-01T11:00:00+01:00'; To='2026-01-01T10:00:15Z' }
    $frame = '5.0 fps, 200.0 ms/frame (100.0 preparing: copies 1.0 ms 1.2 MB, textures 2.0 ms 2.6 MB; 3.5 on the GPU; 1.0 copying back 0.0 MB), 80 draws/frame, dropped 0 without a host pipeline'
    $partial = '9.0 fps, 111.1 ms/frame'
    $card = "host copies in the card's memory: 100 copies 120 MB, their bytes from before 60 MB; per frame: 1.6 MB sent up in 1 ranges, 2 pieces compared on the card, 0 of them fetched (0.0 MB) with 0.0 more waits for the card (0.0 ms)"
    $lines = @(
        $first + 'physical VRAM on synthetic 8 GB card: 8192 MiB; 0xfeed C:\private-fixture\shader-id window-title'
        $first + (Room 6000 120 160 60 6480 7200 'room')
        $first + $frame + ' C:\private-fixture\shader-id window-title'
        $first + $card
        $later + (Room 6100 180 400 300 6462 7180 $no)
        $later + $partial
        $third + (Room 6060 100 250 280 6570 7300 'room')
        $third + $frame.Replace('5.0 fps', '7.0 fps').Replace('200.0 ms/frame','143.0 ms/frame').Replace('1.2 MB','2.4 MB')
        $other + (Room 7000 0 0 0 6500 7250 $no) # next scene, at exclusive bound
        $other + '99.0 fps, 10.1 ms/frame (different scene)'
        'bad-time INFO ' + (Room 1 0 0 0 6500 7250 'room')
        $first + 'shader-id | 200 fps (frame gen 400 fps) 5.0 ms/frame 60 draws/frame'
    )
    $r = Analyze $lines $bounds
    Check ($r.room_reports -eq 3 -and $r.frame_reports -eq 3 -and $r.card_reports -eq 1 -and $r.undated_reports_excluded -eq 1) 'Wrong time window or report type'
    $mem = $r.memory_mib
    Check ($mem.dxgi_local_budget.min -eq 7180 -and $mem.dxgi_local_budget.max -eq 7300 -and $mem.dxgi_local_use.min -eq 6000 -and $mem.dxgi_local_use.max -eq 6100) 'Incorrect local budget or usage (nameplate is not the budget)'
    Check ($mem.texture_queue_line.min -eq 6462 -and $mem.free_in_texture_blocks.max -eq 180 -and $mem.estimated_buffer_reserve.max -eq 400 -and $mem.estimated_target_reserve.max -eq 300) 'Room terms lost'
    Check ($r.raw_use_vs_queue_line.below -eq 3 -and $r.logged_decisions.room -eq 2 -and $r.apparent_no_room_basis.estimated_reserves -eq 1) 'Reserves below the raw-use line not distinguished'
    $f = $r.periodic_report_medians
    Check ($f.rendered_fps.median -eq 7 -and $f.rendered_fps.reports -eq 3 -and $f.ms_per_frame.median -eq 143) 'Wrong periodic report medians'
    Check ($f.host_copy_mb_per_frame.reports -eq 2 -and [Math]::Abs($f.host_copy_mb_per_frame.median - 1.8) -lt 1e-9 -and $f.texture_mb_per_frame.median -eq 2.6) 'Partial fields, even median or decimal MB wrong'
    Check ($f.card_upload_mb_per_frame.reports -eq 1 -and $f.card_upload_mb_per_frame.median -eq 1.6 -and $f.card_fetch_mb_per_frame.reports -eq 1 -and $f.card_fetch_mb_per_frame.median -eq 0) 'Card report byte units or zero lost'
    $json = $r | ConvertTo-Json -Depth 6
    Check ($json -notmatch '0xfeed|private-fixture|shader-id|window-title|draws/frame|texture queue''s room:|victory_gpu|frame_p95' -and !$json.Contains($file)) 'Non-summary input leaked'
    $next = & $tool -Log $file -From $bounds.To -To '2026-01-01T10:00:20Z'
    Check ($next.room_reports -eq 1 -and $next.periodic_report_medians.rendered_fps.median -eq 99 -and $next.apparent_no_room_basis.usage_after_free -eq 1) 'Adjacent scene not kept separate'

    # Two raw uses over the line, opposite explanations after the free-block
    # offset. One further sample is under the line but blocked by the pool gate.
    $r = Analyze @(
        (Room 6600 20 0 0 6400 7200 $no)
        (Room 6600 400 250 0 6400 7200 $no)
        (Room 6300 20 0 0 6400 7200 $gate)
        (Room 6600 400 0 0 6400 7200 'room')
    )
    $b = $r.apparent_no_room_basis
    Check ($r.raw_use_vs_queue_line.above -eq 3 -and $r.logged_decisions.room -eq 1 -and $b.usage_after_free -eq 1 -and $b.estimated_reserves -eq 1 -and $b.block_gate -eq 1) 'Raw use mistaken for net use, or wrong block gate'

    # Sub-MiB fractions are lost independently, including from printed zero.
    $r = Analyze @(
        (Room 6400 0 0 0 6400 7200 $no)     # raw tie
        (Room 6401 0 0 0 6400 7200 $no)     # raw above, net might still fall short
        (Room 6100 0 301 0 6400 7200 $no)   # weighted +1 still not byte proof
        (Room 6100 0 302 0 6400 7200 $no)   # weighted +2 is enough here
        (Room 6402 0 0 0 6400 7200 $no)     # net itself is clearly enough
        (Room 100 105 0 6404 6400 7200 $no) # saturating subtraction in the display
        (Room 6100 0 200 200 6400 7200 $no).Replace('= 6500 MB','= 6200 MB')
        (Room 6100 0 200 200 6400 7200 $gate) # contradictory gate suffix
        "the texture queue's room: 999 MB in use - clipped"
    )
    $b = $r.apparent_no_room_basis
    Check ($r.raw_use_vs_queue_line.same_mib_bin -eq 1 -and $b.rounded_or_ambiguous -eq 3 -and $b.estimated_reserves -eq 2 -and $b.usage_after_free -eq 1) 'Overconfident MiB boundary or incorrect saturation'
    Check ($b.unknown -eq 2 -and $r.malformed_room_reports -eq 1 -and $r.room_reports -eq 8) 'Malformed or inconsistent evidence not distinguished'

    $video = "video memory as the system counts it, after a change: the card's own: budget 7100 MB, in use 6030 MB, 80 MB could still be reserved, 0 MB reserved; the PC's shared with the card: budget 9800 MB, in use 300 MB, 0 MB could still be reserved, 0 MB reserved (the layer reserves none)"
    $r = Analyze @($video, $partial) @{ TextureBudgetMiB=4096 }
    Check ($r.room_evidence -eq 'declared_override_no_room_reports' -and $r.declared_texture_budget_mib -eq 4096 -and $r.room_reports -eq 0) 'Missing room records attributed despite explicit setting'
    Check ($r.dxgi_snapshot_reports -eq 1 -and $r.memory_mib.dxgi_local_budget.min -eq 7100 -and $r.memory_mib.dxgi_local_use.max -eq 6030 -and $null -eq $r.memory_mib.texture_queue_line.min) 'Explicit setting, shared segment or missing line substituted for DXGI observations'
    Check ($null -eq $r.periodic_report_medians.draws_per_frame.median -and $r.periodic_report_medians.draws_per_frame.reports -eq 0) 'Missing field turned into zero'
    $r = Analyze @()
    Check ($r.room_evidence -eq 'unknown_no_room_reports' -and $null -eq $r.declared_texture_budget_mib -and $r.memory_mib.dxgi_local_use.reports -eq 0 -and $null -eq $r.memory_mib.dxgi_local_use.min -and $null -eq $r.periodic_report_medians.rendered_fps.median) 'Empty log inferred settings, usage or FPS'
    $r = Analyze @((Room 500 5 10 15 6400 7200 'room')) @{ TextureBudgetMiB=0 }
    Check ($r.room_evidence -eq 'room_reports_conflict_with_declared_override' -and $r.declared_texture_budget_mib -eq 0) 'Contradictory operator setting silently accepted'

    foreach ($invalid in @(@{From=$bounds.From}, @{From=$bounds.To; To=$bounds.From}, @{From='2026-01-01T00:00:00'; To=$bounds.To})) {
        $rejected = $false
        try { $null = & $tool -Log $file @invalid } catch { $rejected = $true }
        Check $rejected 'Accepted ambiguous scene bounds'
    }
    $message = ''
    try { $null = & $tool -Log ($file + '-private-missing') } catch { $message = $_.Exception.Message }
    Check ($message -and !$message.Contains($file) -and !$message.Contains('private-missing')) 'Missing-file diagnostic exposed the input path'
    'residency report: synthetic checks passed'
} finally {
    [Threading.Thread]::CurrentThread.CurrentCulture = $oldCulture
    [IO.File]::Delete($file)
}
