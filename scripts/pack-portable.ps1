#Requires -Version 7.0
<#
.SYNOPSIS
  编 GPUI 版的 release exe，打成绿色版 zip。release.yml 和本地验收用的是同一个脚本。
.DESCRIPTION
  产物在 -OutDir 下（默认 gpui/target/portable，已在 .gitignore 里）：
    - jkk/                            解压后的样子，可以直接运行里面的 jkk.exe
    - jkk_<版本>_x64-portable.zip     发出去的包
  环境变量 CERT_THUMB 不为空时给 exe 签名（scripts/sign-windows.ps1），先签名再打包。
.PARAMETER OutDir
  产物目录，相对路径按仓库根解析。
.EXAMPLE
  pwsh -NoProfile -File scripts/pack-portable.ps1
#>
param([string]$OutDir = 'gpui/target/portable')
$ErrorActionPreference = 'Stop'
# 原生命令的退出码自己判，理由见 scripts/sign-windows.ps1
$PSNativeCommandUseErrorActionPreference = $false

$root = Split-Path $PSScriptRoot -Parent
$out = [IO.Path]::GetFullPath($OutDir, $root)

# 发版只改 src-tauri 那份版本号，exe 里的也是从那里读的（gpui/app/build.rs）
$m = Select-String -Path (Join-Path $root 'src-tauri/Cargo.toml') -Pattern '^version\s*=\s*"(.+)"' | Select-Object -First 1
if (-not $m) { throw 'src-tauri/Cargo.toml 里没有版本号' }
$version = $m.Matches[0].Groups[1].Value

Write-Host "==> 编译 GPUI release（$version）"
# 必须在 gpui/ 下跑：工具链和静态链接运行库的设置都按当前目录找
Push-Location (Join-Path $root 'gpui')
try {
    cargo build --release --locked -p jkk-gpui
    if ($LASTEXITCODE -ne 0) { throw "cargo build 失败（exit $LASTEXITCODE）" }
    $meta = cargo metadata --no-deps --locked --format-version 1
    if ($LASTEXITCODE -ne 0) { throw "cargo metadata 失败（exit $LASTEXITCODE）" }
} finally { Pop-Location }
# 不写死 gpui/target：设了 CARGO_TARGET_DIR 时，写死会拿到一份旧的 exe
$built = Join-Path ($meta | ConvertFrom-Json).target_directory 'release/jkk-gpui.exe'

# 动态链接 VC++ 运行库的 exe，在没装它的机器上双击就报错，而本机和 CI 都装了，试不出来
$text = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($built))
if ($text -match '(?i)(vcruntime|msvcp)\d+\w*\.dll') {
    throw "exe 依赖 $($Matches[0])，应当静态链接（gpui/.cargo/config.toml 没生效？RUSTFLAGS 会盖掉它）"
}

Write-Host '==> 打包'
$stage = Join-Path $out 'jkk'
New-Item -ItemType Directory -Path $stage -Force | Out-Null
# 沿用旧版的文件名：用户的快捷方式和任务栏固定指向 jkk.exe
$exe = Join-Path $stage 'jkk.exe'
Copy-Item $built $exe -Force
$signed = -not [string]::IsNullOrEmpty($env:CERT_THUMB)
if ($signed) { & (Join-Path $PSScriptRoot 'sign-windows.ps1') -Target $exe }
Copy-Item (Join-Path $root 'LICENSE'), (Join-Path $root 'THIRD_PARTY_NOTICES.md') $stage -Force

# 使用说明内联生成，不进 repo（避免双维护）；\r\n + BOM 是旧版记事本兼容
$lines = @(
    'jkk 绿色版（免安装）'
    '===================='
    ''
    '解压后直接运行 jkk.exe 即可。'
    ''
)
# 说明必须和 exe 有没有签名一致
if ($signed) {
    $lines += '* 本软件已做代码签名，正常不会弹「未知发布者」警告。'
} else {
    $lines += '* 本软件未做代码签名，首次运行 Windows 会弹 SmartScreen'
    $lines += '  「未知发布者」警告：点「更多信息」→「仍要运行」。'
}
$lines += '* 第三方组件许可声明见 THIRD_PARTY_NOTICES.md。'
[IO.File]::WriteAllText(
    (Join-Path $stage 'README-绿色版.txt'),
    ($lines -join "`r`n"),
    [Text.UTF8Encoding]::new($true)
)

$zip = Join-Path $out "jkk_${version}_x64-portable.zip"
Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip -Force
Get-Item $exe, $zip | Select-Object FullName, Length | Format-List
