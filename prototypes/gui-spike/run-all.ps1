# 编译两个原型并依次跑全部测量，最后打印对比表。
# 用法：pwsh -NoProfile -File run-all.ps1 [-Frames 600]
# 测量前请解锁屏幕、别动鼠标：锁屏时系统可能把呈现节流到约 4 fps，帧间隔作废（表里「锁屏」列会标出来）。
param([int]$Frames = 600)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

cargo build --release -p gpui-proto -p iced-proto
if ($LASTEXITCODE -ne 0) { throw "cargo build 失败（退出码 $LASTEXITCODE）" }

$rows = foreach ($proto in 'gpui', 'iced') {
    foreach ($case in @(@{ b = 'graph'; s = 40 }, @{ b = 'diff'; s = 40 }, @{ b = 'graph'; s = 0 })) {
        $out = & pwsh -NoProfile -File (Join-Path $PSScriptRoot 'run-bench.ps1') -Proto $proto -Bench $case.b -Frames $Frames -Speed $case.s
        if ($LASTEXITCODE -ne 0) { throw "$proto $($case.b) 失败：$out" }
        $locked = ($out | Select-String '^screen_locked=').Line
        $j = ($out | Where-Object { $_ -like '{*' } | Select-Object -Last 1) | ConvertFrom-Json
        [pscustomobject]@{
            框架       = $proto
            场景       = if ($case.s -eq 0) { "$($case.b)-idle" } else { $case.b }
            p5         = $j.interval_p5_ms
            p50        = $j.interval_p50_ms
            p95        = $j.interval_p95_ms
            max        = $j.interval_max_ms
            '>30ms'    = $j.missed_vblank_over_30ms
            'CPU/帧'   = $j.cpu_ms_per_frame
            首帧ms     = $j.first_frame_ms
            加载ms     = $j.load_ms
            'WS/私有MB' = "$($j.ws_mb)/$($j.private_mb)"
            锁屏       = ($locked -replace '^screen_locked=', '')
        }
    }
}
$rows | Format-Table -AutoSize
