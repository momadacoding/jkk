# GPUI 迁移阶段 4：SVN — 实现日志

## 进度总账

| PR / Task | 状态 | 产出 | 验证 |
|---|---|---|---|
| 1.1 接合 | 完成 | `gpui/view/src/graph/svn.rs`、`svn_tests.rs` | view 测试 |
| 1.2 模型 | 完成 | `gpui/view/src/graph/model.rs` | view 测试 |
| 1.3 读取 | 完成 | `gpui/app/src/svn_history.rs`、`main.rs` | 真 SVN 窗口测试、真窗口翻页 |
| 1.4 图与详情 | 完成 | `detail.rs`、`text.rs`、`commit_menu.rs`、`history.rs`、`search.rs` 等 | 同上 |
| 1.5 验证 | 完成，待用户验收 | `shell_tests.rs`、`test_repo.rs` | fmt、clippy、全量测试、布局对照 |
| PR 2 到 5 | 未开始 | | |

## PR 1 历史

### 偏离计划

- **revision 的右键菜单只有两项复制。** 正式版对它也列 git 操作，但 `svn:N` 不是提交号，点了必然报错。
- **基线的 revision 不在手上时，再拉一次。** 正式版只在打开时拉；在别处更新或交付之后，新 revision 要重开仓库才出现。同一个 revision 只为它拉一次：没有读权限的永远拉不到。
- **「加载更早的 SVN 历史」是列表最后一行**，跟着列表滚动，不是固定在底部的按钮。
- **revision 还没拉到的基线显示它自己那一行。** 正式版直接藏掉。第一次打开、断网时 HEAD 可能正停在基线上，藏掉就没有行可选。
- **留到 PR 5：** 按文件名搜 SVN revision、文件历史里的 SVN 条目。

### 计划没写的坑

- 引擎的 `CommitNode` 没有 SVN 字段。约定只调用、不改引擎，所以多出来的信息放在旁边一张表里（`GraphModel::svn`）。
- 「图上的 HEAD」和「真正的提交号」是两回事：HEAD 停在基线上时，前者是 `svn:N`。要交给 git 的一律用 `head_commit`。
- 先用缓存画图、联网后重画，中间选着的提交可能换了身份：基线变成 `svn:N`，父提交从基线变成 `svn:N`。选中项和详情都要跟着换，窗口测试盯着这两处。
- `svn log` 不一定返回作者和时间（没有读权限）。时间只借来排位置，界面上写「时间未知」，复制出去的也不写。
- 会话文件的写入序号是进程级的，窗口测试并行跑时会互相作废，`tabs_are_restored_and_read_only_when_looked_at` 偶发失败。测试里改为每个线程一份，正式构建不变。

### 为什么是安全的

- 这个 PR 不写 git，也不改工作副本；只有引擎的 `fetch_log` 更新 `.git` 里的历史缓存。
- 只有 `RepoKind::SvnHybrid` 才接合。普通 git 仓库（包括从 git-svn 迁来的）走原来的路，布局对照照样通过。
- 联网失败不影响图：缓存照画，底下一行说明原因，可以重试。
- 测试与真窗口走查都用临时建的 SVN 服务器，不碰真实仓库。
