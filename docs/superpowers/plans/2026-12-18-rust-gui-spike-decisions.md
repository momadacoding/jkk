# Rust GUI 框架原型 — 实现日志

计划：[2026-12-18-rust-gui-spike.md](2026-12-18-rust-gui-spike.md)

## 进度总账

| Task | 状态 | 产出 | 验证 |
|---|---|---|---|
| 1 fixture | 完成 | `scripts/make-git-perf-fixture.mjs`；fixture 在 `perf-fixtures/git-50k` | 50000 提交、3748 分支、HEAD diff 3000+/3000- |
| 2 common | 完成 | `prototypes/gui-spike/common` | `cargo test -p gui-spike-common` 10 passed（含后加的日期格式化用例） |
| 3 GPUI 原型 | 完成（T2 通过，2026-12-20 用户人工验证） | `prototypes/gui-spike/gpui-proto` | T1/T3 见下方「GPUI 测量」；截图核对过画面 |
| 4 iced 原型 | 完成（T2 未验：已选 GPUI，不再需要） | `prototypes/gui-spike/iced-proto` | 见「Task 4」与「结论」 |
| 5 测量与结论 | 完成 | `run-bench.ps1`、`run-all.ps1`、本文件「结论」 | 两框架 × 3 场景 × 600 帧 |

## 决策条目

### 全局

- **新增依赖**：AGENTS.md §1.2 要求新依赖先征得确认。用户在对话里明确要求「做原型」，原型的意义就是试 gpui / iced，视为已授权。依赖只进 `prototypes/gui-spike/` 这个独立 workspace，`src-tauri/Cargo.toml` 和 `package.json` 一行不动。
- **版本**（2026-12-18 `cargo search`）：gpui 0.3.0、gpui-component 1.0.0（锁 `gpui = "=0.3.0"`）、iced 0.14.0。
- **测量机器**：Ryzen 7 9700X、RTX 4060、31 GB；主屏 3840×2160，缩放 150%（逻辑 2560×1440），刷新率 60 Hz。
  因为是 60 Hz 垂直同步，帧间隔天然贴着 16.7 ms，p95 会略高于 16.7。实际判定改为 **p95 ≤ 20 ms 且掉帧（间隔 > 25 ms）< 1%**。这一条偏离了计划里写的「p95 ≤ 16.7 ms」。
- **GPUI 入口用 gpui-kit**（计划没写的坑）：gpui 0.3 把平台层拆成了独立的 `gpui_platform` crate，`gpui` 本身不能直接启动应用。gpui-kit 1.0 把 gpui、平台层、gpui-component、图标资源打包在一起，默认 feature `gpui-pre` 用的是官方 gpui 0.3.0。它另有一个 `gpui-fast` feature，是 Longbridge 的分支，原型不用。
- **iced 没有虚拟列表**（计划没写的坑）：iced 0.14 的 `iced_widget` 里没有虚拟列表控件。原型的做法是 `scrollable` 里放「上占位 + 可见行 + 下占位」，用 `on_scroll` 拿到偏移后只构建可见行。真迁移的话也得这么写。
- **两边的 diff 高亮来源不同**：GPUI 用 gpui-component 自带的只读虚拟化 `Diff` 控件（tree-sitter 高亮）；iced 没有现成的 diff 控件，用 `iced_highlighter`（syntect）预先算好每行高亮，再用自己写的虚拟列表画。这正好是真实迁移时两边各自要走的路，所以测出来的差异包括了「现成控件好不好用」。
- **fixture 的分支数**：脚本合并后不删特性分支，所以有 3748 个分支引用。比真实仓库多，但 ref 标签只在少数行出现，不影响滚动测量。

### Task 3：GPUI 原型

- **工具链（计划没写的坑）**：gpui 0.3.0 用了 `std::mem::DropGuard`，在仓库钉的 1.99.1 上报 E0658（unstable），1.100.0 起可用。`rustup toolchain install 1.100.0` 后，在 `prototypes/gui-spike/rust-toolchain.toml` 里只给原型钉 1.100.0，仓库根的 1.99.1 不动。真要迁移，得先把整个仓库升到 ≥1.100。副作用：安装时 rustup 自己从 1.29.3 升到了 1.29.4。
- **语法高亮要开 feature（计划没写的坑）**：gpui-kit 默认不带 tree-sitter 语言，diff 只有增删底色和行内词级高亮。开 `tree-sitter-rust` 后关键字、字符串、数字才有颜色，冷编译多 46 s。
- **自动滚动的做法**：每帧往窗格中心 `window.dispatch_event(PlatformInput::Scroll(..))` 发一个 40 px 的像素级滚轮事件，走真实的事件分发与命中测试。结束时读回 `UniformListScrollHandle` 偏移（-24000 px = 600 帧 × 40 px）和 `DiffState::top_visible_line`，证明确实滚过了。
- **锁屏会让测量作废（计划没写的坑）**：测量时用户不在，屏幕是锁着的。前几轮锁屏下仍是 60 Hz；大约 23:40 起帧间隔变成约 258 ms（约 4 fps），而进程 CPU 几乎为零，说明是系统在节流呈现，不是程序慢。用一个本来 60 fps 的场景（graph）复跑，同样是 258 ms，确认是环境问题。应对：
  1. 加了与垂直同步无关的指标 `cpu_ms_per_frame`（`GetProcessTimes` 差值 ÷ 帧数）；
  2. 预热从固定帧数改成按时间算（`--warmup` 默认 3 s，且至少 10 帧）；
  3. `run-bench.ps1` 在测量期间调用 `SetThreadExecutionState(ES_CONTINUOUS|ES_DISPLAY_REQUIRED|ES_SYSTEM_REQUIRED)`，并改用 `PrintWindow` 截取窗口本身，锁屏时截主屏只能拍到锁屏画面。
  之后显示器恢复了 60 Hz，T1/T3 在 60 Hz 下完整重跑了一遍，下表就是这次的数据。
- **「空闲」基线不是真空闲**：测量模式下根视图每帧都 `request_animation_frame`，所以 `--speed 0` 测的是「每帧整窗重绘、但不滚动」的成本，而不是应用静止时的 CPU。真实应用静止时不会重绘。

#### GPUI 测量（2026-12-18，60 Hz，4K 全屏，release）

| 场景 | 帧数 | p50 / p95 / p99 / max（ms） | >25 ms | CPU/帧 | 内存（WS / Private） |
|---|---|---|---|---|---|
| T1 graph 滚动 | 600 | 16.66 / 16.84 / 17.10 / 24.23 | 0 | 3.93 ms | 158 / 212 MB |
| T3 diff 滚动（tree-sitter 高亮） | 600 | 16.66 / 16.85 / 17.03 / 32.40 | 1 | 4.22 ms | 157 / 211 MB |
| 基线：不滚动、每帧重绘 | 300 | 16.66 / 16.86 / 17.26 / 26.02 | 1 | 3.23 ms | 156 / 207 MB |

- 首帧：约 630 ms，其中读 5 万提交 + 布局 + diff 约 350 ms，所以窗口和 GPU 初始化约 280 ms。
- 截图核对（`target/bench/gpui-diff.png`）：lane 连线和合并线正确；中英混排的提交说明正常；diff 有行号、增删底色、词级高亮、Rust 语法色，中文字符串正常。

### Task 4：iced 原型

- **写法**：`iced::application(boot, update, view)` + `window::frames()` 订阅驱动测量；每帧对窗格发 `widget::operation::scroll_by`（程序化滚动，走 scrollable 的内部状态，不经过真实的滚轮事件分发，这点与 GPUI 侧不同）。提交图每行一个 `canvas`；diff 每行 `rich_text`，高亮在启动时用 `iced_highlighter::Stream`（syntect）一次算好。
- **中文回退字体是最大的坑（计划没写的坑）**：diff 用 `Font::MONOSPACE` 时，4K 下 diff 滚动只有约 20 fps（p50 48.5 ms），每帧 CPU 约 50 ms。逐项排除：
  | 变体（diff 滚动，300 帧） | p50 | p95 | CPU/帧 |
  |---|---|---|---|
  | 单色 `text` + MONOSPACE | 42.59 | 52.25 | 43.49 ms |
  | `rich_text` + 微软雅黑 | 16.68 | 20.45 | 3.75 ms |
  | 单色 `text` + 微软雅黑 | 16.67 | 21.04 | 2.76 ms |
  | `rich_text` + 新宋体（600 帧） | 16.64 | 21.71 | 3.65 ms |
  结论：慢的不是多 span 富文本，而是等宽字体里没有中文字形、每帧都要走回退字体。换成自带中文的字体就好了。原型默认改用新宋体（NSimSun，Windows 自带、等宽、含中文），可用 `SPIKE_DIFF_FONT` 覆盖。用 MONOSPACE 时中文字距还会被拉开（截图里「条 目」）。真迁移的话，所有出现中文的等宽文本都得挑自带中文的字体，或者自己打包一款（例如更纱黑体），这是 iced 特有的成本。GPUI 侧的 Diff 控件用主题的 `mono_font_family`，Windows 默认是 Consolas（gpui-component 1.0 `src/theme/mod.rs:189`），同样要给中文回退，但 diff 滚动每帧 CPU 只有约 4 ms，截图里中文字距也正常。为什么 GPUI 的回退便宜（DirectWrite 的回退与缓存？），这一条未核实。
- **keyed_column 没有测出差别**：先怀疑是虚拟列表按位置对齐控件树导致每帧重排，换成 `keyed_column`（以行号作 key）后仍是约 50 ms/帧，真正原因是上面的字体。keyed 写法保留，因为这是 iced 虚拟列表的惯用法；代码注释已改成如实描述。
- **两边的帧时间戳不是同一个时钟（review 指出，已改正结论）**：
  - GPUI 记在 `render()` 开头。它由 VSync 线程在 `DwmFlush` / 合成器时钟之后触发的 WM_PAINT 驱动；没有东西可合成时，这些调用会立刻返回，GPUI 退回 `Sleep(间隔)`（`gpui_platform_windows-0.3.0/src/platform.rs:466-510`、`vsync.rs:45-55`，review 给出的位置）。
  - iced 记在 RedrawRequested 处理开始时，节奏来自 wgpu 交换链的背压。
  - 两者都不是「真正上屏」的时刻，所以 p95 不能直接比。iced 的 p5 约 13 ms、p95 约 20 ms，而均值恰好是 16.67 ms：在 60 Hz FIFO 下，短于一个周期的间隔只可能是时间戳抖动，不是掉帧。
  - 要可比的上屏数据，得用 PresentMon 之类对两个进程同口径采样，而且必须解锁屏幕。没装、也没做，未核实。
- **iced 原先每帧多建行（review 指出，已修正）**：最初 iced 用猜的视口高度（2000 / 1500 px），没在滚动的那个窗格一直用这个猜测值，再加上下各 8 行 overscan，每帧比 GPUI 的 `uniform_list` 多建约 60% 的行，CPU/帧因此被高估。现在改成用 `responsive` 拿真实高度、overscan 降到 1，iced 的 CPU/帧从 4.50 / 3.72 ms 降到 4.14 / 2.81 ms（graph / diff）。
- **首帧慢主要是原型自己的写法**：iced 的 `load_ms` 约 1.7 s，其中约 1.3 s 是在启动时同步给 6000 行 diff 算 syntect 高亮（GPUI 的 Diff 控件在后台线程高亮）。扣掉这部分后，iced 的窗口和 GPU 初始化约 600 ms，GPUI 约 280 ms。
- **两边都没做的**：iced 侧没有词级（行内）diff 高亮、没有折叠未改动区、没有 sticky 文件头，这些 gpui-component 的 `Diff` 控件自带。真迁移时 iced 这一块要自己写。

## 结论（2026-12-19）

最终一轮在独立 review 之后、修正 iced 多建行的问题后，由 `run-all.ps1` 连续跑完。条件：60 Hz，4K 全屏，release 构建，每个场景 600 帧（基线 600 帧）。**测量时屏幕是锁着的**，用户不在，没法解锁；帧间隔一列只能参考，见上面「两边的帧时间戳不是同一个时钟」。内存由进程在测量结束时自己采。

| 框架 | 场景 | p5 / p50 / p95 / max（ms） | >30 ms | CPU/帧 | 首帧（其中加载） | 内存 WS / Private |
|---|---|---|---|---|---|---|
| GPUI | T1 graph 滚动 | 16.62 / 16.67 / 16.72 / 49.49 | 1 | 4.19 ms | 672 ms（377） | 156 / 210 MB |
| GPUI | T3 diff 滚动 | 16.60 / 16.67 / 16.74 / 38.77 | 1 | 4.38 ms | 641 ms（367） | 155 / 209 MB |
| GPUI | 基线（每帧重绘、不滚动） | 16.61 / 16.67 / 16.73 / 99.99 | 2 | 4.35 ms | 644 ms（372） | 154 / 206 MB |
| iced | T1 graph 滚动 | 12.81 / 16.67 / 20.24 / 25.89 | 0 | 4.14 ms | 2346 ms（1704） | 269 / 477 MB |
| iced | T3 diff 滚动（新宋体） | 13.22 / 16.68 / 20.27 / 25.37 | 0 | 2.81 ms | 2329 ms（1709） | 269 / 476 MB |
| iced | 基线（每帧重绘、不滚动） | 12.89 / 16.66 / 20.67 / 30.10 | 2 | 2.11 ms | 2319 ms（1710） | 268 / 475 MB |

- 首帧时间都是在第一次绘制、上屏之前记的，比用户真正看到画面略早。iced 的「加载」里约 1.3 s 是原型在启动时同步算 syntect 高亮，属于原型写法，不是框架成本。
- 两边都证明确实滚过了：graph 偏移 ±24000 px（600 × 40）；diff 顶部行 GPUI 775、iced 799（两边行高不同）。

### 解锁后复测（2026-12-20）

用户在场、屏幕解锁（`LogonUI` 不存在），同一台机器、同样条件重跑 `run-all.ps1`：

| 框架 | 场景 | p5 / p50 / p95 / max（ms） | >30 ms | CPU/帧 | 首帧（其中加载） | 内存 WS / Private |
|---|---|---|---|---|---|---|
| GPUI | T1 graph 滚动 | 16.38 / 16.66 / 16.97 / 34.60 | 1 | 4.09 ms | 670 ms（376） | 163 / 211 MB |
| GPUI | T3 diff 滚动 | 16.35 / 16.66 / 16.93 / 19.26 | 0 | 4.09 ms | 664 ms（368） | 157 / 209 MB |
| GPUI | 基线（每帧重绘、不滚动） | 16.39 / 16.67 / 16.95 / 25.75 | 0 | 3.49 ms | 672 ms（366） | 156 / 206 MB |
| iced | T1 graph 滚动 | 15.40 / 16.67 / 17.89 / 22.72 | 0 | 3.46 ms | 3379 ms（1705） | 268 / 477 MB |
| iced | T3 diff 滚动（新宋体） | 15.80 / 16.68 / 17.52 / 24.27 | 0 | 3.05 ms | 2352 ms（1685） | 268 / 476 MB |
| iced | 基线（每帧重绘、不滚动） | 15.57 / 16.67 / 17.87 / 23.38 | 0 | 2.11 ms | 2378 ms（1686） | 266 / 476 MB |

- **锁屏下 GPUI 那几次 39–100 ms 的卡顿，解锁后基本消失**：三个场景合计只剩 1 次 34.6 ms（graph），基线里一次都没有。锁屏时的卡顿主要是锁屏环境造成的，不是 GPUI 的规律性问题。那 1 次 34.6 ms 的原因未核实。
- iced 的时间戳抖动也小了很多（p5 从约 13 ms 升到约 15.5 ms），依然没有超过 30 ms 的间隔。
- 每帧 CPU 和锁屏时的结论一致：iced 略省（graph 3.46 vs 4.09，diff 3.05 vs 4.09 ms），两边都远低于 16.7 ms 的帧预算。
- iced graph 这一轮首帧 3379 ms，比其他轮多约 1 s，而加载时间没变，多出来的是窗口与 GPU 初始化。只出现这一次，原因未核实。

**性能：两者都能在 4K 下稳住 60 Hz，没有明显的胜者。**

- 每帧 CPU 不受垂直同步和锁屏影响，是最可靠的一项：graph 基本持平（4.19 vs 4.14 ms），diff 上 iced 更省（2.81 vs 4.38 ms）。
- 锁屏时 GPUI 每轮有 1–2 次跨多个 vblank 的卡顿（39–100 ms），基线里也有；**解锁后复测（上一节）只剩 1 次 34.6 ms**，所以主要是锁屏环境造成的。iced 两轮都没有超过 30 ms 的间隔。
- 之前版本写的「iced p95 不通过、GPUI 性能余量领先」不成立，已删。
- **T2（中文输入法）**：GPUI 已由用户人工验证通过（2026-12-20，见「T2 结果」）；iced 没验，选定 GPUI 后不再需要。

其他对比：

| | GPUI | iced |
|---|---|---|
| 内存（测量结束时） | 约 155 MB WS | 约 269 MB WS（多约 70%）。原因未核实：可能是 wgpu 的 DX12/Vulkan 后端对比 GPUI 的 DX11、syntect 的语法与主题集、预先算好的高亮 span |
| 现成控件 | 虚拟列表、虚拟化 diff（词级高亮、折叠、sticky 文件头、tree-sitter）、Input / Textarea | 没有虚拟列表，也没有 diff 控件，都要自己写 |
| 中文 | 等宽字体里的中文正常 | 等宽字体里的中文走回退字体，每帧慢约 13 倍，字距也会被拉开；得挑自带中文的等宽字体，或者自己打包一款 |
| 工具链 | 需要 Rust ≥ 1.100（仓库现钉 1.99.1） | 1.99.1 可用 |
| 原型代码量（rustfmt 后） | 约 320 行 | 约 470 行，其中约 40 行是字体诊断开关；多出来的主要是手写虚拟列表和 diff 行渲染 |

**推荐仍是 GPUI（gpui-kit 1.0），但理由不是性能。**

- 理由是现成控件（尤其是虚拟化 diff）、内存、中文等宽字体开箱即用。
- iced 的优势：每帧 CPU 略省、没有测到多帧卡顿、不用升级工具链。
- 推荐成立的两条前提都已满足（2026-12-20）：GPUI 的 T2 人工验证通过；解锁复测后 GPUI 的卡顿不成规律。

### 决定（2026-12-19）

用户拍板：**选 GPUI**。T2 与解锁复测没有因此取消，改为迁移阶段 1、2 的进入条件。迁移方案见 [GPUI 迁移设计](../specs/2026-12-19-gpui-migration-design.md)。

### T2 结果（2026-12-20）

用户按下面的步骤在 `gpui-proto.exe` 里用微软拼音验证，回复「都正常」：候选框在光标正下方、组字中 Backspace 只删拼音字母、空格上屏「中文」。iced 侧没验。迁移设计阶段 2 的进入条件（T2）已满足。

### T2 人工验证步骤（解锁屏幕后做）

1. 运行 `prototypes\gui-spike\target\release\gpui-proto.exe`（不带参数就是普通交互模式）
2. 点右上「提交摘要」输入框，切换到微软拼音，输入 `zhongwen`：
   - 候选框应出现在光标正下方，而不是窗口左上角或屏幕角落
   - 组字过程中按 Backspace，应只删拼音字母，不删已上屏的字
   - 组字过程中按 Enter，应上屏英文字母 `zhongwen`，不应换行或提交
   - 按空格选第一个候选，应上屏「中文」
3. 在「详细说明」多行框里重复第 2 步，再额外检查：组字中按 Enter 不换行，上屏后按 Enter 才换行
4. 对 `iced-proto.exe` 重复第 1–3 步
5. 把结果填进本文件「进度总账」的 T2 那一列

### 解锁后复测（补帧间隔数据）

1. 解锁屏幕，关掉其他占 GPU 的程序
2. 在仓库根目录的普通 PowerShell 里运行 `pwsh -NoProfile -File prototypes/gui-spike/run-all.ps1`（脚本会自己编译原型），约 5 分钟，期间别动鼠标。在 Claude Code 里用 `!` 运行时，路径要写成正斜杠：bash 会吞掉反斜杠
3. 看对比表最后一列「锁屏」是不是 `False`；是 `True` 的话，这一行的帧间隔不作数
4. 把新表补进上面「解锁后复测」一节，重点看 GPUI 的 >30 ms 卡顿

## 独立 review（2026-12-19，opus 子代理，只读）

结论：代码没有阻断性 bug，阻断项是文档对性能的结论。处理情况：

| 编号 | 发现 | 处理 |
|---|---|---|
| B1 | 两边帧时间戳不是同一时钟，「iced p95 不通过、GPUI 性能领先」不成立 | 已改：结论改成「性能无明显胜者」；加了 p5、`>30 ms`；删掉误导的说法 |
| S1 | 最终一轮是锁屏下跑的 | 当时用户不在，无法自己解决，先在结论里标明。2026-12-20 解锁后已复测，结果见「解锁后复测」 |
| S2 | iced 用猜的视口高度、上下各 8 行 overscan，每帧多建约 60% 的行 | 已修：用 `responsive` 拿真实高度，overscan 改为 1，重跑 |
| S3 | 内存采样时刻两边进度不同；「多 70%」的原因没有证据 | 已修：内存由进程在测量结束时自己采（`K32GetProcessMemoryInfo`）；原因标为未核实；截图改在第 7 s 截 |
| S4 | 首帧没有注明 iced 含 1.3 s 同步高亮 | 已加「其中加载」一列和说明 |
| S5 | fixture 脚本继承 `GIT_DIR` 等环境变量时会写进别的仓库 | 已修：去掉全部 `GIT_*`；`init` 后核对 `--absolute-git-dir`；stdin 加 error 处理。已实测：设了 `GIT_DIR` 指向诱饵仓库，诱饵的 ref 数不变；路径带空格正常；目标已存在时拒绝 |
| N1 | `build_*` 两边口径不同 | 已删 |
| N2 | 「GPUI 用 Consolas」没有出处 | 已补出处（gpui-component `theme/mod.rs:189`） |
| N3 | 脚本头注释写 2500 行，实际是 3000 行 | 已改 |
| N4 | `run-bench.ps1` 出错时会留下原型进程 | 已加 `try`/`finally` |
| N5 | 默认 fixture 路径写死了本机用户目录 | 未改：原型只在本机跑，`--repo` / `-Repo` 可以覆盖 |
| N6 | lane 不做压缩；章鱼合并和 no-newline 标记没有用例；iced 把增删行喂进同一个 syntect 流 | 未改：不影响评估结论 |
