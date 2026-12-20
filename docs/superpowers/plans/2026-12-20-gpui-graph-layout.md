# GPUI 迁移阶段 1a：提交图布局移植到 Rust — 实现计划

依据：`docs/superpowers/specs/2026-12-19-gpui-migration-design.md` 阶段 1（只读主界面）。阶段 1 拆成 4 个 PR：

| PR | 内容 |
|---|---|
| **1a（本计划）** | 提交图的车道布局、连线、分支归属、ref 标签逻辑从 TS 移植到 Rust，连同测试 |
| 1b | GPUI 窗口：打开仓库、提交图（虚拟列表 + 画线） |
| 1c | 提交详情、文件 diff |
| 1d | 文件监听自动刷新 |

## 结构

```text
gpui/                    # GPUI 前端的独立 cargo workspace（过渡期与 src-tauri/ 并存）
├── Cargo.toml           # workspace：members = ["view"]（1b 起加 app）
├── Cargo.lock
├── rust-toolchain.toml  # 1.100.0（gpui 0.3 需要）；src-tauri 仍是 1.99.1
└── view/                # jkk-view：纯视图逻辑，不依赖 gpui，测试不用编 gpui
    └── src/graph/{owners,layout,paths,workdir,lane_branch,ref_pills}.rs
```

`jkk-view` 以 path 依赖用 `src-tauri/core`（jkk-core）的 `CommitNode` / `RefPointer`。

## Task

1. 建 `gpui/` workspace、`jkk-view` crate；`.gitignore` 加 `gpui/target/`
2. 逐个移植，每个模块连同它的 vitest 用例一起译（一一对应，名字照搬）：
   - `owners.ts` → `owners.rs`（`collect_tips`、`compute_owners`、reflog 证据排序）
   - `layout.ts` → `layout.rs`（`pack_lanes`、`compute_layout`）
   - `paths.ts` → `paths.rs`（`compute_paths`、`filter_paths_to_band`、调色板）
   - `workdir.ts` → `workdir.rs`
   - `refPills.ts` → `ref_pills.rs`、`laneBranch.ts` → `lane_branch.rs`
3. 跨语言一致性：用同一组输入在 TS 与 Rust 两边算车道，结果逐个对比（5 万提交 fixture 的真实形状）
4. 验证：`cd gpui; cargo fmt --all --check; cargo clippy --all-targets -- -D warnings; cargo test`
5. README 目录树、决策日志

不做：GPUI 窗口（1b）；SVN 图的接合（`svnGraph.ts`，阶段 4）；`layoutMemory.ts`（UI 状态，1b 按需）。TS 原文件不删，Tauri 版照旧用。
