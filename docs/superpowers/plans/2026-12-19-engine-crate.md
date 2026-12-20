# 迁移阶段 0：把 git / SVN 引擎抽成独立 crate — 实现计划

依据：GPUI 迁移设计（`docs/superpowers/specs/2026-12-19-gpui-migration-design.md`，在 GUI 选型 PR 里）阶段 0。

**目标**：`src-tauri/src/{engine,vcs,error}` 搬进新 crate `jkk-core`（`src-tauri/core/`），不依赖 Tauri；现有 Tauri 应用改为依赖它，**行为不变**。以后的 GPUI 前端直接依赖 `jkk-core`。

## 结构

```text
src-tauri/
├── Cargo.toml        # 仍是 app 包，同时成为 workspace 根（members = [".", "core"]）
├── Cargo.lock        # 不动位置
├── core/
│   ├── Cargo.toml    # jkk-core：git2 / serde / log / rusqlite / roxmltree / windows
│   └── src/{lib.rs, engine/, vcs/, error.rs}
└── src/lib.rs        # pub use jkk_core::{engine, error, vcs}; —— crate::engine 路径照旧可用
```

放在 `src-tauri/` 下而不是仓库根的 `crates/`：workspace 根挪到仓库根会连带改 `target/` 位置、`release.yml`、`scripts/worktree-targets.mjs` 和 Tauri CLI 的查找，阶段 0 不值得。阶段 5 删掉 Tauri 时再整理目录。

## Task

1. 解开仅有的两处耦合
   - `engine::app_settings::validate_shortcut` 用了 `tauri_plugin_global_shortcut` 的类型 → 挪到 `desktop.rs`（它只服务 Tauri 的全局快捷键注册）
   - `engine::perf::meta_record` 用 `env!("CARGO_PKG_VERSION")` 取版本，搬走后会变成 jkk-core 的版本 → 改为由调用方传入
2. 建 workspace 与 `jkk-core`，`git mv` 三个目录 / 文件；lint 配置提到 `[workspace.lints]` 两边共用；`default-members` 含两个包，让 `cargo test` / `clippy` 在 `src-tauri/` 下照旧覆盖全部
3. 编译修复：跨 crate 后 `pub(crate)` 不再可见，被 app 用到的改成 `pub`
4. 验证：`cargo fmt --check`、`cargo clippy --all-targets`、`cargo test`（按测试二进制分批）、`pnpm tauri dev` 冒烟（打开 fixture 仓库，看 graph / diff）
5. README / AGENTS.md 里提到 `src-tauri/src/engine` 的地方同步改路径

不做：工具链升级（GPUI 才需要 1.100，挪到阶段 1）、把 `tests/` 里只测引擎的用例搬进 core（不改测试代码，降低本 PR 风险）。
