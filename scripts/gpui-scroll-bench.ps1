# 测 GPUI 窗口的滚动帧率：滚提交图、滚 diff、只重画不滚（对照），默认各跑两轮。
#
# 用法：
#   node scripts/make-git-perf-fixture.mjs <目录> 50000
#   pwsh -NoProfile -File scripts/gpui-scroll-bench.ps1 -Repo <目录>
#   只测一部分：-Kind graph,diff -Rounds 1
#
# 屏幕必须解锁：锁屏后系统会把呈现节流到约 4 fps。只读仓库，不改它。
# 窗口不需要焦点，但别最小化，也别同时编译别的东西。
param(
    [Parameter(Mandatory)][string]$Repo,
    [string]$Kind = 'graph,diff,idle',
    [int]$Frames = 1500,
    [int]$Rounds = 2
)
$ErrorActionPreference = 'Stop'
# pwsh -File 会把 a,b 当成一个字符串，所以自己拆
$kinds = $Kind -split '[,\s]+' | Where-Object { $_ }
foreach ($k in $kinds) { if ($k -notin 'graph', 'diff', 'idle') { throw "未知的 -Kind：$k" } }
# 帧数太少采不满 5 秒 CPU；太多会滚到底，后面就不算滚动了
if ($Frames -lt 600 -or $Frames -gt 2400) { throw '-Frames 要在 600 到 2400 之间' }
$gpui = Join-Path (Split-Path $PSScriptRoot) 'gpui'
$repoPath = (Resolve-Path $Repo).Path

Push-Location $gpui
try {
    # 会覆盖日常用的 release\jkk-gpui.exe；测完要试用就不带 feature 再编一次
    cargo build --release -p jkk-gpui --features scroll-bench
    if ($LASTEXITCODE -ne 0) { throw "编译失败（退出码 $LASTEXITCODE）" }
} finally { Pop-Location }
$exe = Join-Path $gpui 'target\release\jkk-gpui.exe'

function Assert-Unlocked {
    if (Get-Process LogonUI -ErrorAction SilentlyContinue) { throw '屏幕是锁着的，帧率不作数。解锁后重跑' }
}

function Measure-Scroll([string]$k) {
    Assert-Unlocked
    $out = Join-Path ([IO.Path]::GetTempPath()) "jkk-bench-$PID-$k.json"
    $env:JKK_BENCH = $k; $env:JKK_BENCH_OUT = $out; $env:JKK_BENCH_FRAMES = $Frames
    $p = $null
    try {
        $p = Start-Process $exe -ArgumentList "`"$repoPath`"" -PassThru
        $wait = [Diagnostics.Stopwatch]::StartNew()
        while (-not (Test-Path "$out.start")) {
            if ($p.HasExited -or $wait.Elapsed.TotalSeconds -gt 60) { throw "$k 没有开始计帧" }
            Start-Sleep -Milliseconds 100
        }
        # 滚动途中取 5 秒 CPU 时间，按 60 fps 折算成每帧
        $p.Refresh(); $c0 = $p.TotalProcessorTime.TotalMilliseconds; $t = [Diagnostics.Stopwatch]::StartNew()
        Start-Sleep 5
        $p.Refresh(); $c1 = $p.TotalProcessorTime.TotalMilliseconds; $sec = $t.Elapsed.TotalSeconds
        $ws = $p.WorkingSet64 / 1MB
        if ($p.HasExited) { throw "$k 在采样途中退出了" }
        if (-not $p.WaitForExit(120000)) { throw "$k 两分钟内没有结束" }
        if (-not (Test-Path $out)) { throw "$k 没有写出结果（退出码 $($p.ExitCode)）" }
        Assert-Unlocked
        $r = Get-Content $out -Raw | ConvertFrom-Json
        # 没滚起来或滚到底时仍会每帧重画，数字好看但不算数。每帧滚 40 px，diff 每帧至少一行多（分栏约两行）
        if ($k -eq 'graph' -and [Math]::Abs($r.graph_offset) -lt $Frames * 40 * 0.95) { throw "提交图没有一直在滚：$($r.graph_offset) px" }
        if ($k -eq 'diff' -and $r.diff_top -lt $Frames) { throw "diff 没有一直在滚：顶上是第 $($r.diff_top) 行" }
        "{0}: cpu/帧={1:N2}ms 内存={2:N0}MB" -f $k, (($c1 - $c0) / $sec / 60), $ws
        Get-Content $out
    } finally {
        Remove-Item Env:JKK_BENCH, Env:JKK_BENCH_OUT, Env:JKK_BENCH_FRAMES
        if ($p -and -not $p.HasExited) { Stop-Process -Id $p.Id; [void]$p.WaitForExit(5000) }
        foreach ($f in $out, "$out.start") { if (Test-Path $f) { Remove-Item $f } }
    }
}

foreach ($round in 1..$Rounds) {
    "== 第 $round 轮"
    foreach ($k in $kinds) { Measure-Scroll $k }
}
