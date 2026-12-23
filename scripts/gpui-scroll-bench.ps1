# 测 GPUI 窗口的滚动帧率：滚提交图、滚 diff、只重画不滚（对照），各跑一轮。
#
# 用法：
#   node scripts/make-git-perf-fixture.mjs <目录> 50000
#   pwsh -NoProfile -File scripts/gpui-scroll-bench.ps1 -Repo <目录>
#
# 窗口不需要焦点，但别最小化，也别同时编译别的东西。
# 屏幕必须解锁：锁屏后系统会把呈现节流到约 4 fps。只读仓库，不改它。
param(
    [Parameter(Mandatory)][string]$Repo,
    [ValidateSet('graph', 'diff', 'idle')][string[]]$Kind = @('graph', 'diff', 'idle'),
    [int]$Frames = 1800
)
$ErrorActionPreference = 'Stop'
$gpui = Join-Path (Split-Path $PSScriptRoot) 'gpui'
$repoPath = (Resolve-Path $Repo).Path

Push-Location $gpui
try {
    # 会覆盖日常用的 release\jkk-gpui.exe；测完要试用就不带 feature 再编一次
    cargo build --release -p jkk-gpui --features scroll-bench
    if ($LASTEXITCODE -ne 0) { throw "编译失败（退出码 $LASTEXITCODE）" }
} finally { Pop-Location }
$exe = Join-Path $gpui 'target\release\jkk-gpui.exe'

function Test-Locked { [bool](Get-Process LogonUI -ErrorAction SilentlyContinue) }

foreach ($k in $Kind) {
    if (Test-Locked) { throw '屏幕是锁着的，帧率不作数。解锁后重跑' }
    $out = Join-Path ([IO.Path]::GetTempPath()) "jkk-bench-$PID-$k.json"
    $env:JKK_BENCH = $k; $env:JKK_BENCH_OUT = $out; $env:JKK_BENCH_FRAMES = $Frames
    $p = $null
    try {
        $p = Start-Process $exe -ArgumentList "`"$repoPath`"" -PassThru
        # 落在滚动区间里取一段 CPU 时间：按 60 Hz 折算成每帧
        Start-Sleep 9
        $p.Refresh(); $c0 = $p.TotalProcessorTime.TotalMilliseconds; $t = [Diagnostics.Stopwatch]::StartNew()
        Start-Sleep 5
        $p.Refresh(); $cpu = ($p.TotalProcessorTime.TotalMilliseconds - $c0) / $t.Elapsed.TotalSeconds / 60
        $ws = $p.WorkingSet64 / 1MB
        if (-not $p.WaitForExit(120000)) { throw "$k 两分钟内没有结束" }
        if (-not (Test-Path $out)) { throw "$k 没有写出结果（退出码 $($p.ExitCode)）" }
        "{0}: cpu/帧={1:N2}ms 内存={2:N0}MB 中途锁屏={3}" -f $k, $cpu, $ws, (Test-Locked)
        Get-Content $out
    } finally {
        Remove-Item Env:JKK_BENCH, Env:JKK_BENCH_OUT, Env:JKK_BENCH_FRAMES
        if ($p -and -not $p.HasExited) { Stop-Process -Id $p.Id }
        if (Test-Path $out) { Remove-Item $out }
    }
}
