# GPUI 迁移阶段 1a：提交图布局移植 — 实现日志

计划：[2026-12-20-gpui-graph-layout.md](2026-12-20-gpui-graph-layout.md)

## 进度总账

| Task | 状态 | 产出 | 验证 |
|---|---|---|---|
| 1 workspace | 完成 | `gpui/{Cargo.toml,Cargo.lock,rust-toolchain.toml,clippy.toml}`、`gpui/view/`；`.gitignore` 加 `gpui/target/` | `git check-ignore gpui/target/x` 命中 |
| 2 移植 | 完成 | `gpui/view/src/graph/{mod,owners,layout,paths,workdir,lane_branch,ref_pills}.rs` | `cargo test`：111 个通过 |
| 3 跨语言一致性 | 完成 | `gpui/view/examples/layout_dump.rs`、`gpui/view/parity/` | 本仓库历史 + 200 组随机图全等；改动 Rust 常量后对照立即失败 |
| 4 验证 | 完成 | | `gpui/` 下 fmt / clippy `-D warnings` / test 全过；`pnpm test` 133 文件 2535 个通过 |
| 5 文档 | 完成 | README 目录树、AGENTS.md §5.1 两行、CLAUDE.md 命令速查 | |

## 决策条目

### 全局

- **偏离迁移设计**：设计写「把引擎抽成 jkk-core、GPUI 版与 Tauri 版共用」，没说 GPUI 版放哪。实际放进仓库根的独立 workspace `gpui/`，不并进 `src-tauri/` 的 workspace：
  - gpui 0.3 要 Rust 1.100，仓库根的 `rust-toolchain.toml` 钉的是 1.99.1（`src-tauri/` 与 release CI 都用它）。独立 workspace 自带 `rust-toolchain.toml`，Tauri 版的工具链与发版完全不受影响
  - 一个 workspace 只能有一个工具链。并进 `src-tauri/` 就得整个升到 1.100，等于把「升 Rust」这件事提前塞进阶段 1（阶段 0 的决策日志刚把它推迟）
  - 共用 `Cargo.lock` 时，gpui 的几百个 crate 都会进 Tauri 版的锁文件，Tauri 版的依赖改动 diff 会被淹没
  - 代价：jkk-core 在两个 target 目录各编一份
  - **两份锁文件的版本要对齐**（review 发现）：`gpui/Cargo.lock` 最初是独立解析的，同一份 jkk-core 在两边链接了不同的 libgit2-sys（0.18.9 对 0.18.7）与 serde_json。改为从 `src-tauri/Cargo.lock` 复制一份再让 cargo 裁剪，git2 / libgit2-sys / rusqlite / serde_json 版本两边一致。以后 `src-tauri/` 升级 jkk-core 的依赖时，照此重做一次（复制后在 `gpui/` 下 `cargo test`）
- **依赖授权**：用户 2026-12-19 选定 GPUI、2026-12-20 回复「继续」推进阶段 1，视为对 gpui-kit 这一套依赖的授权（阶段 1b 才真正引入）。1a 的 `jkk-view` 只依赖 jkk-core；dev 依赖 `serde_json` 是 jkk-core 已有的依赖，不是新引入的第三方 crate。
- **类型**：车道逻辑只需要提交的 id 与父，用 trait `GraphCommit` 抽象，jkk-core 的 `CommitNode` 与测试里的小结构都实现它；ref 直接用 jkk-core 的 `RefPointer`。

### Task 2 移植

- **偏离计划（形状）**：
  - `LayoutNode` 不像 TS 那样内嵌整个 commit，只带 `id`；渲染时按 `row` 回原切片取。避免 5 万个 `CommitNode` 被克隆一份
  - 调色板与 `lane_tint` 输出 `u32`（`0xRRGGBB` / `0xRRGGBBAA`）而不是 CSS 字符串，GPUI 直接用 `rgba(u32)`。TS 的「不产生 NaN」用例在 Rust 里改成「整个调色板着色后 RGB 不变、alpha 正确」
  - `LanePath` 多了 `lane` 字段（TS 只有 `id: lane-N`），渲染与对照都要用
  - `RefPill` 借用输入（`&'a str`），不派生 `Debug` / `PartialEq`：jkk-core 的 `RefPointer` 只派生了 `Serialize`，给 core 加派生属于改 core 接口，留到真正需要时
  - `with_workdir_row` 只接受 `Vec<CommitNode>`（伪行要造一个 `CommitNode`）
  - 坐标用 `f32`（GPUI 的像素类型），TS 是 `f64`。行数超过约 60 万（y 超过 2^24）后丢整数精度；后端最多读 5000 个提交，不受影响
  - `compute_lane_branches` 按行序遍历（review 发现：最初遍历 HashMap，结果只在拓扑序输入下才与 TS 一致）
- **测试一一对应**：owners 24、layout 24、workdir 14、laneBranch 14 与 TS 条数相同；paths 14 对 14；refPills 21 对 22——TS 的「旧后端没发 goneUpstream 字段（undefined）」在 Rust 里就是 `None`，与「没有 gone 的分支」是同一个用例。测试里两个分支名缩短了（只是标识符，不影响形态）。
- **计划没写的坑**：
  - JS `Array.sort` 稳定，Rust `sort_by_key` 也稳定，同一行上多个 ref 的顺序一致；不能换成 `sort_unstable`
  - TS 的 `laneEnd` 用 `-Infinity` 表示「没用过」，Rust 用 `i64::MIN`；`min_row - GAP` 必须在 `i64` 里算，`usize` 会下溢
  - `compute_owners` 的认领闭包要同时读 `row_of` / `by_id` 与写 `out`，`out` 以参数传入，避免闭包可变借用与外层循环冲突

### Task 3 跨语言一致性

- **做法**：Rust 侧 `examples/layout_dump.rs` 读真实仓库（只读：`graph::load`）或 JSON 输入，输出车道 / 分支归属文字 / 连线；TS 侧 `gpui/view/parity/layout-parity.ts` 用 vitest 跑同一输入，逐项 `toEqual`。
- **结果**（2026-12-21）：
  - 本仓库自身历史：428 行（含工作区伪行）、最大车道 4、439 条连线，全等
  - 随机图 200 组：固定种子，190 组 20～420 个提交、10 组 5 万个提交；覆盖分支、合并、删分支、SVN 主线（种子 3 的倍数）、reflog 证据（含图外 oid）、本地 / 远程同提交与分叉、tag、图外 ref、工作区伪行与无 HEAD。最大车道 3963，全等。约 26 秒
  - 反向验证：把 Rust 的 `LANE_REUSE_GAP` 临时改成 1，对照在 seed 1 第 39 行报不一致；改回后通过
- **计划没写的坑**：
  - 根目录 `vitest.config.ts` 没有 `include`，任何 `*.test.ts`（包括 `gpui/target/` 下的临时文件）都会被 `pnpm test` 收进去。对照脚本因此命名 `layout-parity.ts`、用自己的 config 显式 include
  - 第一版随机生成器在只有一条分支时永远往 master 上提交，200 组全是单车道，「全等」毫无意义。看最大车道数才发现；修正后最大车道 3963
- **为什么安全**：`layout_dump` 读本仓库只走 libgit2 读取，不调 git CLI、不写 refs；随机图全在内存与 `gpui/target/parity/`（被忽略）里。
