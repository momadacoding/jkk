# Rust GUI 框架原型（GPUI vs iced）

> 目的：决定是否把前端从 Tauri + React 换成纯 Rust GUI。只做评估用的原型，不进主应用。

## 背景

候选排名（对话结论，2026-12-18）：GPUI > iced > CPUI > Slint。原型只做前两名，CPUI 留作备选。

## 判定项

| 编号 | 场景 | 通过标准 |
|---|---|---|
| T1 | 5 万提交的 commit graph 列表（带 lane 连线），4K 全屏自动滚动 | p95 帧间隔 ≤ 16.7 ms（60 Hz） |
| T2 | 提交信息输入框，微软拼音输入中文 | 候选框贴着光标；组字中 Backspace / Enter 只作用于组字；上屏正确 |
| T3 | 5000 行改动的 diff，带语法高亮，4K 全屏自动滚动 | p95 帧间隔 ≤ 16.7 ms |
| 附 | 冷启动到首帧耗时、稳定后的进程内存 | 只记录，作对比 |

T2 只能人工验：输入法组字没法可靠地自动注入。

## 结构

```text
prototypes/gui-spike/          独立 cargo workspace，不影响 src-tauri
  common/                      git2 读提交、lane 布局、diff 文本、帧计时统计（两个原型共用）
  gpui-proto/                  gpui 0.3 + gpui-component 1.0
  iced-proto/                  iced 0.14
scripts/make-git-perf-fixture.mjs   用 git fast-import 造 5 万提交的 fixture
```

fixture 放在仓库外：`C:\Users\liuhao\workspace\perf-fixtures\git-50k\`。

## 运行

```powershell
# 1. 造 fixture（一次即可，约 30 s；目标目录已存在会拒绝）
node scripts/make-git-perf-fixture.mjs C:\Users\liuhao\workspace\perf-fixtures\git-50k

# 2. 编译并跑全部测量，打印对比表（约 5 分钟）。先解锁屏幕，跑的时候别动鼠标
pwsh -NoProfile -File prototypes/gui-spike/run-all.ps1

# 3. 交互模式（手动验 T2 中文输入法）
prototypes/gui-spike/target/release/gpui-proto.exe
prototypes/gui-spike/target/release/iced-proto.exe
```

原型 workspace 钉了 Rust 1.100.0（`prototypes/gui-spike/rust-toolchain.toml`），没装的话 rustup 会自动安装。
结果、截图在 `prototypes/gui-spike/target/bench/`（已 gitignore）。

## Task

1. fixture 脚本 + 生成 fixture
2. common crate（读取、布局、diff、计时）+ 单测
3. GPUI 原型：T1 / T2 / T3 + `--bench` 自动滚动模式
4. iced 原型：同上
5. 跑测量、写结论（本目录 `-decisions.md` 的结论一节）
