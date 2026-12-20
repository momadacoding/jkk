# 迁移阶段 0：引擎抽 crate — 实现日志

计划：[2026-12-19-engine-crate.md](2026-12-19-engine-crate.md)

## 进度总账

| Task | 状态 | 产出 | 验证 |
|---|---|---|---|
| 1 解耦 | 完成 | `validate_shortcut` 挪到 `desktop.rs`；`perf::meta_record` 加 `version` 参数 | 单测补了 version 透传断言；`tests/app_settings.rs` 通过；dev 窗口里存设置填 `J` 被拒 |
| 2 workspace + jkk-core | 完成 | `src-tauri/core/`（`git mv` engine / vcs / error）；`src-tauri/Cargo.toml` 成为 workspace 根 | 编译零告警 |
| 3 编译修复 | 完成 | `new_opid`、`refuse_while_on_baseline` 由 `pub(crate)` 改 `pub`；两个守卫测试改扫描路径 | 见下 |
| 4 验证 | 完成 | | fmt、clippy 零告警；jkk-core 单测 246 + app 单测 64；集成测试 135 个二进制全部通过；`pnpm tauri dev` 冒烟通过 |
| 5 文档与流水线 | 完成 | README / AGENTS.md / CLAUDE.md / TS 注释路径；AGENTS §7.3 新规则；`gen-notices.mjs` 排除 workspace 成员；release 的 fmt 加 `--all` | `gen-notices --check` 257 个组件无变化；`pnpm build`、`pnpm test` 2535 通过 |

## 决策条目

### 全局

- **偏离迁移设计**：设计里阶段 0 含「工具链升到 Rust 1.100」。实际不在本 PR 做：只有 gpui 需要 1.100，阶段 0 不引入 gpui；升 Rust 会让新版 clippy lint 混进这个纯搬家的 PR，而 release CI 用同一个钉死版本（`rust-toolchain.toml` 注释里 v0.7.0 的教训）。挪到阶段 1。
- **偏离迁移设计**：设计写「快捷键类型换成自己的结构」。实际把 `validate_shortcut` 整个挪到 `desktop.rs`：它的唯一用途就是给 Tauri 插件注册，引擎里不需要它；GPUI 版到阶段 5 换 `global-hotkey` 时再写自己的校验。
- **目录放 `src-tauri/core/` 而不是仓库根 `crates/`**：workspace 根挪到仓库根会连带改 `target/` 位置、`release.yml`、`scripts/worktree-targets.mjs` 和 Tauri CLI 的查找。阶段 5 删 Tauri 时再整理。
- **用 re-export 保住旧路径**：`src-tauri/src/lib.rs` 里 `pub use jkk_core::{engine, error, vcs};`，于是 commands 里的 `crate::engine::…` 和 135 个集成测试里的 `app_lib::engine::…` 一行都不用改，diff 只剩搬家本身。代价：以后有人在 app 里写 `crate::engine` 会以为引擎在 app 里；AGENTS.md / CLAUDE.md 已写明位置。
- **测试不搬**：只测引擎的集成测试仍在 `src-tauri/tests/`、经 `app_lib` 访问。搬进 core 是纯机械改动但涉及 135 个文件，不在这个 PR 做。

### 计划没写的坑

- **源码扫描类守卫测试会随搬家失效**：`no_console_window.rs` 递归扫 `src/` 找裸 `Command::new` / `.output()`，`proc.rs` 搬走后两个断言失败（这次是报错，好在它们自带「扫到 helper」的自检）。`svn_write_guard.rs` 按路径读 `src/vcs/svn.rs`、`src/engine/svn_sync_*.rs`，读不到会 panic。都改成同时扫 `src/` 与 `core/src/`、或指向新路径。逐个检查了其余按路径读源码的测试（`dev_profile`、`single_instance`、`commands_are_async`、`svn_watch_suspend`）：它们只读 `src/lib.rs`、`src/main.rs`、`src/commands/**`，或只关心 `app_config_dir()`（只在 app 里），不受影响。
- **许可清单会把 jkk-core 当第三方**：`scripts/gen-notices.mjs` 从 app 出发沿 normal 依赖走，jkk-core 以 `license UNKNOWN` 出现，`render` 直接抛错——发版预检会挂。改为排除全部 `workspace_members`。
- **`cargo fmt --manifest-path` 不查 workspace 其他成员**：实测在 core 里放一处格式错误，`cargo fmt --check --manifest-path src-tauri/Cargo.toml` 退出 0（release.yml 就是这么调的），`--all` 才报错。`cargo clippy` / `cargo test` 带 `--manifest-path` 时按 `default-members` 走，实测两个包都覆盖（`Checking jkk-core`、`jkk_core-*.exe` 单测二进制）。release.yml 与 release.ps1 的 fmt 都加了 `--all`。
- **Git Bash 的 `sed -i` 会把 CRLF 文件整个改成 LF**（工作区 `core.autocrlf=true`）。提交时 git 会归一化，不影响内容；脚本里做精确替换时要先把 `\r\n` 归一化，否则匹配不上。

### 为什么这么改是安全的

- 纯搬家：`git mv` 保留历史，引擎代码只改了 3 处（`pub(crate)` → `pub` 两处、`meta_record` 签名），另外删掉了挪走的 `validate_shortcut`。
- `#[test]` 数量搬家前后一致（312）；单测实跑 310（两处带平台条件）。
- 依赖集合不变：`THIRD_PARTY_NOTICES.md` 重新生成后与提交版一致（257 个组件）；`rusqlite` 在 app 里从 normal 依赖改成 dev 依赖（只剩 `tests/svn_wcdb.rs` 直接用），`roxmltree` 只留在 core。
- 冒烟在隔离 identifier（`com.momadacoding.jkk.phase0smoke`）下做，fixture 仓库建在 scratch 目录，跑完删掉了配置与 WebView2 目录；核对过运行的是本 worktree 的 `target\debug\app.exe`。

### 独立 review（2026-12-19，opus 子代理，只读）

没有阻断项。处理情况：

| 发现 | 处理 |
|---|---|
| README 目录树还写着 `src-tauri/src/engine/` | 已改：加 `core/`，删掉 `src/engine/` |
| `tauri build` 这条路径（release、`custom-protocol`、打包）没验证过 | 已在本地跑 unsigned 的 `pnpm tauri build`，结果见下一节 |
| app 的 `windows` 依赖已经多余（app 源码只用 `std::os::windows`），和 core 那份 feature 清单重复；以后只往 app 那份加 feature，靠 feature unification 能编过，单独编 jkk-core 会挂 | 已改：app 里改成只给测试用的 dev 依赖，只开 `tests/tsvn_hook_cli.rs` 用到的 `Win32_Globalization` |
| 引擎日志的 target 从 `app_lib::engine::…` 变成 `jkk_core::engine::…`；perf 记录里 `caller` 的源码路径多了 `core\` 前缀 | 不改：tauri-plugin-log 只设了全局 `level(Info)`，没有按 target 过滤；`scripts/perf-summary.mjs` 不读 `caller`。只是日志文本变了，行为不变 |
| `dev_profile.rs` 的守卫只扫 `src/` | 已改：两处都扫（当前结果不变，防以后拼配置路径的代码落进引擎） |
| `svn_write_guard.rs` 两处断言消息还写 `src/vcs/svn.rs` | 已改 |
| 引用的迁移设计文件只在 PR 252 里 | 不改：PR 正文写明 PR 252 要先合或一起合 |
| 「core 不依赖 Tauri」只有文字规则，可加守卫测试 | 暂不加：新增测试按用户规则先问；PR 正文列为可选后续 |

### release 构建（review 后补）

- 本地跑了 unsigned 的 `pnpm tauri build`（release + `custom-protocol` + WiX 打包）两次，第二次在 `windows` 依赖改动之后：都退出 0，生成 `target/release/jkk.exe` 和 `bundle/msi/jkk_0.11.1_x64_en-US.msi`（7.94 MiB）。
- 没有启动 release 版 `jkk.exe`：它是安装版身份（identifier 不加 `.dev`、开单例），会和本机已装的 jkk 共用配置目录、被单例转给已装的那个。运行时行为由上面的 `tauri dev` 冒烟覆盖。
- `cargo check -p jkk-core --all-targets` 单独编过：jkk-core 不靠 app 的 feature 也能编。
