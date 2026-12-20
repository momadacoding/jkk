# 跑一个原型的自动滚动测量：采样内存、截一张屏、收集 JSON 结果。
# 用法：pwsh -NoProfile -File run-bench.ps1 -Proto gpui|iced -Bench graph|diff [-Frames 600] [-Repo <fixture>]
param(
    [Parameter(Mandatory)][ValidateSet('gpui', 'iced')][string]$Proto,
    [Parameter(Mandatory)][ValidateSet('graph', 'diff')][string]$Bench,
    [int]$Frames = 600,
    [string]$Repo = 'C:\Users\liuhao\workspace\perf-fixtures\git-50k',
    # 截图时刻（启动后秒数）：要落在两个原型都已预热完、正在滚动的区间（iced 首帧约 2.3 s + 预热 3 s）
    [double]$ShotAfter = 7,
    # 0 = 不滚动，测空闲基线（每帧 CPU 里有多少是框架空转）
    [double]$Speed = 40
)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

$exe = Join-Path $PSScriptRoot "target\release\$Proto-proto.exe"
if (-not (Test-Path $exe)) { throw "找不到 $exe，先 cargo build --release -p $Proto-proto" }
$outDir = Join-Path $PSScriptRoot 'target\bench'
New-Item -ItemType Directory -Force $outDir | Out-Null
$tag = if ($Speed -eq 0) { "$Proto-$Bench-idle" } else { "$Proto-$Bench" }
$json = Join-Path $outDir "$tag.json"
$shot = Join-Path $outDir "$tag.png"
Remove-Item $json, $shot -ErrorAction SilentlyContinue

# 测量期间要求显示器保持开启。ES_CONTINUOUS 只在本 PowerShell 进程存活期间有效，脚本退出即恢复。
# 实测锁屏后这并不能阻止系统把呈现节流到约 4 fps，所以下面会记录 screen_locked，锁屏下的帧间隔不作数。
Add-Type -Namespace Win32 -Name Power -MemberDefinition '[DllImport("kernel32.dll")] public static extern uint SetThreadExecutionState(uint flags);'
[Win32.Power]::SetThreadExecutionState([uint32]2147483651) | Out-Null
Start-Sleep -Seconds 2

$p = Start-Process $exe -PassThru -ArgumentList @('--bench', $Bench, '--frames', $Frames, '--speed', $Speed, '--repo', "`"$Repo`"", '--out', "`"$json`"") `
    -RedirectStandardError (Join-Path $outDir "$tag.err") -RedirectStandardOutput (Join-Path $outDir "$tag.out")
try {
    Start-Sleep -Seconds $ShotAfter

    # 截原型窗口本身（PrintWindow + PW_RENDERFULLCONTENT），锁屏或被遮挡时也能拿到窗口内容，
    # 用来人工确认画面真的在滚、内容正确。截图失败不影响测量
    try {
        Add-Type -AssemblyName System.Drawing
        Add-Type -Namespace Win32 -Name Native -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
[DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hwnd, IntPtr hdc, uint flags);
[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);
[StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
'@
        [Win32.Native]::SetProcessDPIAware() | Out-Null
        $p.Refresh()
        $hwnd = $p.MainWindowHandle
        if ($hwnd -eq [IntPtr]::Zero) { throw '没有拿到窗口句柄' }
        $r = New-Object Win32.Native+RECT
        [Win32.Native]::GetWindowRect($hwnd, [ref]$r) | Out-Null
        $w = $r.Right - $r.Left; $h = $r.Bottom - $r.Top
        $bmp = New-Object System.Drawing.Bitmap $w, $h
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        $hdc = $g.GetHdc()
        $ok = [Win32.Native]::PrintWindow($hwnd, $hdc, 2)
        $g.ReleaseHdc($hdc)
        $bmp.Save($shot, [System.Drawing.Imaging.ImageFormat]::Png)
        $g.Dispose(); $bmp.Dispose()
        "PrintWindow=$ok ${w}x$h"
    } catch { "截图跳过：$_" }

    $locked = [bool](Get-Process LogonUI -ErrorAction SilentlyContinue)
    "screen_locked=$locked"

    if (-not $p.WaitForExit(180000)) { throw "$Proto $Bench 三分钟内没有退出" }
    if ($p.ExitCode -ne 0) { throw "$Proto $Bench 退出码 $($p.ExitCode)，见 $outDir\$tag.err" }
} finally {
    # 任何一步出错都不留下还在跑的原型进程
    if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force }
}
# 内存由原型在测量结束时自己采（JSON 里的 ws_mb / private_mb）
Get-Content $json
"截图：$shot"
