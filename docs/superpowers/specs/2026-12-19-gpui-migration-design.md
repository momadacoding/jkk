# 前端从 Tauri + React 迁到 GPUI — 迁移设计

- 日期：2026-12-19
- 状态：已定框架（用户 2026-12-19 拍板选 GPUI），迁移未开工
- 依据：[原型与测量结论](../plans/2026-12-18-rust-gui-spike-decisions.md)

## 1. 现状盘点（2026-12-19，master `bd5f539`）

| 部分 | 规模 | 迁移后 |
|---|---|---|
| `src-tauri/src/engine/` git / SVN 引擎 | 约 5.6 万行 Rust | **原样复用**。只有 `app_settings.rs` 引用了 `tauri_plugin_global_shortcut` 的类型，其余不依赖 Tauri |
| `src-tauri/src/commands/` | 约 5500 行，132 个 `#[tauri::command]` | 删掉。GPUI 里视图直接调引擎（放后台线程），不再有 IPC 和 `snake_case` ↔ `camelCase` 转换 |
| `src/engine/` 纯逻辑 | 69 个 TS 模块 | 逐个译成 Rust，跟着各自的 vitest 用例一起译 |
| `src/store/` | 10 个 store | 改成 GPUI 的 `Entity` 状态 |
| `src/components/` | 40 个组件（前端合计约 2.55 万行） | 用 GPUI + gpui-component 重写 |
| Tauri 插件 | log、dialog、global-shortcut、single-instance | 换成普通 crate（见第 4 节），**新增依赖需逐个确认** |
| 打包 | Tauri 打 MSI | 只出绿色版 zip（2027-01-02 定，见第 5 节） |

结论：真正要重写的是前端那 2.55 万行和 commands 胶水层，引擎不用动。

## 2. 方案

| 方案 | 做法 | 优点 | 缺点 |
|---|---|---|---|
| A 一次性重写 | 另起一个 GPUI 应用，功能齐了再切换 | 不用兼顾两套 | 很长时间没有可用产出，风险集中在最后 |
| **B 共用引擎、按视图分阶段（推荐）** | 先把引擎抽成独立 crate，两个前端共用；GPUI 版按阶段补齐，每阶段都能单独运行；功能齐了才替换发布 | 每阶段都有能跑的东西；旧版照常发版，随时可停 | 过渡期两套前端并存，引擎接口要同时满足两边 |
| C GPUI 里嵌 WebView 渐进替换 | 外壳先换，React 视图逐个换掉 | 理论上最平滑 | GPUI 没有 WebView 控件，等于自己集成 WebView2，工作量比重写一个视图还大 |

推荐 B。

## 3. 阶段

每个阶段一个或几个 PR，阶段结束时 GPUI 版能独立启动、能在 fixture 仓库上把该阶段的功能走一遍。

| 阶段 | 内容 | 进入条件 / 验收 |
|---|---|---|
| 0 引擎抽 crate | 把 `src-tauri/src/engine`、`vcs`、`error` 抽成 workspace 成员 `jkk-core`；`app_settings` 里的快捷键类型换成自己的结构；工具链升到 Rust 1.100（gpui 0.3 需要）。现有 Tauri 应用改为依赖它，行为不变 | `cargo test` 全绿；`pnpm tauri dev` 冒烟通过。这一步对现有应用也有用，即使后面停了也不白做 |
| 1 只读主界面 | 打开仓库、commit graph（虚拟列表）、提交详情、文件 diff（gpui-component `Diff`）、文件监听刷新 | 5 万提交 fixture 上滚动流畅；**解锁屏幕后复测，GPUI 的偶发卡顿不成规律**（2026-12-23 通过，见 `plans/2026-12-23-gpui-scroll-bench.md`） |
| 2 暂存与提交 | 工作区 / 暂存区列表、stage / unstage / discard、提交框 | **先过 T2 中文输入法人工验证**（2026-12-20 通过，见 `plans/2026-12-18-rust-gui-spike-decisions.md`）；discard 的空 pathspec 防护照搬并补测试 |
| 3 分支与远程 | 分支 / worktree / stash / tag、fetch / pull / push、冲突提示、命令面板 | 对照现有 E2E 清单逐条走 |
| 4 SVN | SVN 同步、跟进、冲突、TortoiseSVN 钩子等 SVN 相关视图 | 对照 SVN 相关 E2E 清单逐条走 |
| 5 收尾与切换 | 多仓库标签页、文件历史与 Blame、设置、外部工具、自定义命令、全局快捷键、单实例、日志、MSI 打包与升级 | 用旧版装过的机器原地升级，设置与配置文件都还在；之后删除 `src/`、`src-tauri/src/commands/` 和 Tauri 依赖 |

阶段 0 可以马上做；阶段 1 起每阶段开工前单独写计划（`docs/superpowers/plans/`）。

## 4. Tauri 插件的替代（候选，均未确认）

| 现在 | 候选 | 备注 |
|---|---|---|
| `tauri-plugin-dialog` | `rfd` | 文件 / 目录选择、原生确认框 |
| `tauri-plugin-global-shortcut` | `global-hotkey` | 同一作者（tauri-apps）维护 |
| `tauri-plugin-single-instance` | 自己用命名互斥量 + 命名管道转发参数 | 约 100 行，不必引依赖 |
| `tauri-plugin-log` | `log` + 写文件的小实现，或 `tracing` | 日志目录保持不变 |

按 AGENTS.md §7.1，每个新依赖在用到它的那个阶段开工前单独确认。

## 5. 兼容性约束（切换发布时必须满足）

1. **MSI 原地升级**：新安装包必须沿用现有 MSI 的 UpgradeCode，否则用户机器上会装出两个 jkk。现在的 UpgradeCode 由 Tauri 按 `identifier` 生成，阶段 5 先从已发布的 MSI 里读出实际值（未核实，读出后写进计划）。**2026-12-30 用户决定先不做 MSI**，只发绿色版；以后要做时 UpgradeCode 见 `plans/2026-12-30-gpui-desktop-decisions.md`。
2. **配置文件位置不变**：现在用 `app_config_dir()` = `config_dir()/com.momadacoding.jkk`（`src-tauri/src/commands/custom.rs` 的注释）。GPUI 版用同一个目录、同样的文件名和格式。
3. **会话与布局记忆**：`localStorage` 里的状态（布局、会话等）迁不过去，这部分要么接受重置，要么在旧版最后一个版本里先导出到配置目录。阶段 5 计划里定。
4. **发版流程**：`release.yml` 和 `scripts/release.ps1` 里所有 Tauri 打包步骤都要改，改动前单独评估 CI 计费分钟（AGENTS.md §4.6）。已改，见 `plans/2027-01-02-gpui-release-decisions.md`。

## 6. 风险

| 风险 | 影响 | 应对 |
|---|---|---|
| gpui 0.3 没有 API 稳定承诺，gpui-component 1.0 也很新 | 升级时大面积改代码 | 钉死版本（`Cargo.lock` 进库）；不追新，只在需要修 bug 时升 |
| T2 中文输入法没过 | 提交框不可用，等于不能迁 | 2026-12-20 用户在原型里用微软拼音验证通过 |
| GPUI 偶发 39–100 ms 卡顿 | 滚动不顺 | 2026-12-23 解锁后复测：4K 最大化 9000 帧没有一帧超过 25 ms；较小窗口下见过零星几次，最大 60.8 ms，没有规律，不滚动时也有。暂不跟进 |
| 过渡期两套前端都要维护 | 新功能要做两遍 | 迁移期间新功能尽量只加在引擎层；UI 新功能优先做在 GPUI 版 |
| 现有 vitest 用例（130 个文件）要译成 Rust 测试 | 漏译导致回归 | 每个 `src/engine/*.ts` 和它的测试一起译，PR 里列出对应关系 |
