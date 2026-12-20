# 提交图布局：TS 版与 Rust 版对照

过渡期两边并存（`src/engine/{owners,layout,paths,laneBranch,refPills,workdir}.ts` 与 `gpui/view/src/graph/`），
改了任何一边的布局行为，跑一次这个对照，确认另一边同步了。

```powershell
cd gpui
cargo build --release --example layout_dump
cd ..
node_modules/.bin/vitest run --config gpui/view/parity/vitest.config.mts
```

- 本仓库自身的历史：`layout_dump` 只读地加载本仓库（libgit2 revwalk + refs + reflog），两边各算一次
- 随机图 200 组：固定种子生成 DAG（分支、合并、删分支、SVN 主线、reflog 证据、远程分支、tag、图外 ref、工作区伪行），
  190 组 20～420 个提交，10 组 5 万个提交
- 比较：每行的车道、每个提交的分支归属文字、每条连线（车道、端点、拐弯、拐角位置、虚线）全部相等

中间文件写在 `gpui/target/parity/`（已被 `.gitignore` 忽略）。
