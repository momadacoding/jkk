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
