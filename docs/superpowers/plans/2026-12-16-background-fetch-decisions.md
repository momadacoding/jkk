# 后台自动 Fetch + 标签上的 ↓N — 实现日志

来源：对比 GitComet 后选的第 2 条（第 1 条「无输出超时 + 停止」已随 PR 249 合并）。GitComet 是 AGPL-3.0，
只读了它的用户文档 `automatic-fetch.md` 借思路，没有看、没有抄源码。没有单独的计划文件，范围在本文件写定。

## 范围

- 打开着的 git 仓库按间隔在后台 fetch，**不弹任何窗口**：要凭据时直接失败、安静地记下原因。
- 标签上显示当前分支落后上游的提交数 `↓N`（超过 99 显示 `↓99+`），悬停看分支、上游、精确数字、上次自动 Fetch 的结果。
- 设置框里能开关、改间隔。
- 不做：多窗口、按服务器错开、空闲仓库加倍间隔、Pull 下拉里的状态（GitComet 有，体量大，留作后续）。

## 设计

| 问题 | 取舍 |
|---|---|
| 谁决定「该 fetch 了」 | **后端**。前端每个标签每 60 秒调一次 `auto_fetch(path)`，后端按设置、间隔、上次 fetch 时间（含命令行的 fetch：看 `FETCH_HEAD` 的修改时间）决定跑不跑。前端不读设置，策略只有一处 |
| 第一次什么时候 | 标签挂上 60 秒后的第一次检查。恢复会话时不会一启动就同时连一排远程 |
| 同时几个 | 全进程同一时刻只跑一个自动 fetch；轮不到的 5 秒后再问（原设计是下一分钟，见 Task 3） |
| 失败后 | 间隔按「上次尝试」算，不按「上次成功」：远程连不上时不会每分钟重试一次 |
| 凭据 | 环境变量 `GIT_TERMINAL_PROMPT=0`、`GIT_ASKPASS=`（空）、`GCM_INTERACTIVE=false`、`SSH_ASKPASS_REQUIRE=never`：要交互就失败，不弹窗、不挂住 |
| 与工具栏的 Fetch / Pull / Push 撞上 | 工具栏优先：工具栏操作开始时，同一仓库（按 git common dir 认，linked worktree 算同一个）正在跑的自动 fetch 先等它最多 10 秒，等不到就停掉它。自动 fetch 开始前看到同一仓库有工具栏操作在跑，就跳过 |
| 沉默上限 | 60 秒（工具栏是 300 秒）：后台没人等凭据窗口，传输只要在报进度就不受影响 |
| fetch 的参数 | `fetch --progress --prune --no-prune-tags --no-auto-maintenance --no-write-fetch-head -- <当前分支跟踪的远程>`（见 Task 2、Task 6） |
| 计数从哪来 | 已有的：fetch 改了 `.git/`，watcher 发 `repo-changed`，每个标签（含没显示的）都会 `refreshUpstream`。标签只把 `upstream` 报给 App |
| 默认 | 开，30 分钟（间隔与 GitComet 默认相同；GitComet 默认关，这里默认开：用户点名要这个功能）。可在设置里关 |

## 进度总账

| Task | 内容 | 状态 | 产出 | 验证 |
|---|---|---|---|---|
| 1 | 设置：`autoFetch` 开关 + 间隔，落盘，`set_auto_fetch` 命令 | 完成 | `engine/app_settings.rs`、`desktop.rs`、`commands/app_settings.rs`、`lib.rs` | `app_settings` 10 通过（新增 2 条：默认值与旧文件、间隔夹进 5..=1440） |
| 2 | 后端 `auto_fetch`：到期判断、单并发、非交互、工具栏优先 | 完成 | `engine/auto_fetch.rs`（新）、`engine/git_remote.rs`（`RemoteOp` 让路）、`commands/remote.rs` | `--lib` 304（auto_fetch 13）；clippy 干净；守卫 `svn_write_guard` / `commands_are_async` / `svn_git_only_commands` / `no_console_window` 通过 |
| 3 | 前端：每分钟检查、标签 `↓N` 与悬停说明 | 完成 | `engine/autoFetch.ts`、`store/autoFetchStore.ts`、`components/useAutoFetch.ts`（新）；`TabBar.tsx`、`RepoTab.tsx`、`App.tsx`、`styles.css` | `autoFetch` 9、`useAutoFetch` 8（先红：模块不存在；busy 重试 1 条断言失败）、`TabBar` 3（先红 2 条）；`pnpm build` 通过 |
| 4 | 设置框 UI | 完成 | `SettingsDialog.tsx`、`engine/appSettings.ts`、`store/appSettingsStore.ts`、`App.tsx`、`tests/layout/harness.tsx` | `SettingsDialog` 22（新增 9 条先红）；`pnpm test` 133 文件 2528 条；`pnpm test:layout` 277 通过 |
| 5 | 全量验证、实窗 E2E、独立 review | 完成 | README；`useAutoFetch.ts`、`auto_fetch.rs` 各修一处 | fmt / clippy 干净；`--lib` 304；134 个集成测试二进制逐个跑过；`pnpm build`、`pnpm test` 133 文件 2529 条、`pnpm test:layout` 277 通过；tauri dev 实窗 E2E 19/19 |
| 6 | 独立 review 的 10 条发现 | 完成 | `engine/auto_fetch.rs`、`engine/branch.rs`、`commands/remote.rs`、`commands/worktree.rs`、`engine/autoFetch.ts`、`useAutoFetch.ts`、`appSettingsStore.ts`、`App.tsx`、README | fmt / clippy 干净；`--lib` 310（auto_fetch 19）；134 个集成测试二进制逐个重跑通过；`pnpm build`、`pnpm test` 133 文件 2535 条；tauri dev 实窗见下 |

## 决策

### Task 1

- 设置文件里的间隔在**读取时**夹进 5..=1440，不只在保存时：手改文件写出 0 不会让后台每分钟连一次远程。
  负数不是合法的 `u32`，整份文件按坏文件退回默认值（已有的取舍，测试里确认不 panic）。
- 测试与实现一起写，先红的形式是编译失败（字段不存在），没有单独的运行时红灯。

### Task 2

- **没想到的坑：失败的 fetch 也写 `FETCH_HEAD`**。实测 git 2.51.2（scratch 里的 fixture，2026-12-16）：传输一失败，
  `.git/FETCH_HEAD` 就被建成 0 字节。原设计拿它的修改时间当「上次 fetch」，结果被工具栏停掉的那次自动 fetch
  也刷新了它，一整个间隔不再试（`a_long_auto_fetch_is_stopped_and_retried_later` 先红在这里）；更糟的是后台
  失败一次就清空用户上次 fetch 留下的 `FETCH_HEAD`。改为自动 fetch 加 `--no-write-fetch-head`（git 2.29 起，
  本客户端要求 2.36），`FETCH_HEAD` 只反映用户自己的 fetch，自动 fetch 的时刻记在本进程里。
  代价：重启客户端后第一次检查会再连一次远程（GitComet 跨重启记得，这里不做持久化）。
- **偏离设计表**：fetch 参数不再「与工具栏 Fetch 相同」，多了 `--no-write-fetch-head`，理由同上。
- **为什么让路是安全的**：工具栏操作先等自动 fetch 自己结束最多 10 秒，等不到才停。自动 fetch 的耗时绝大部分在
  传输，写远程跟踪分支只在最后几毫秒，停在那一刻、留下 `refs/remotes/….lock` 的概率很小；真留下了，工具栏那次
  会照 git 原样报 `cannot lock ref`，不会静默出错。没有为此加自动清锁：锁可能属于别的 git 进程。
- **自查发现的缺陷：没到期的检查也去抢全局名额**。原来先拿名额再判断到期，一排标签同一秒来问时，没到期的那个
  拿着名额的一瞬间会把到期的挤到下一分钟。改为确定要跑了才拿；`a_check_that_is_not_due_never_takes_the_slot`
  先红（得到 `Busy`）后绿。同时让中毒的名额锁照用：里面没有数据，不照用的话一次 panic 会让自动 fetch 全停。
- askpass 弹窗：这里原来写「空值覆盖不了，没有处理」，是凭印象写的、写错了，见 Task 6 第 5 条。
- SVN 混合仓库调 `auto_fetch` 回 `noRemote` 而不是报错：前端每分钟都问，报错会每分钟刷一次红条。

### Task 3

- `autoFetch.test.ts` 与模块一起写，没有单独的红灯；`useAutoFetch`、`TabBar` 的测试先红（模块不存在 / 2 条断言失败）后绿。
- 计时放在每个 RepoTab 里（所有标签都挂载着），不放 App：要知道这个标签是不是 git、工具栏在不在跑，这些都在 RepoTab。
  工具栏的 busy 用 ref 读，不进 effect 依赖：一直点按钮的话计时会一直重来、永远问不到。
- 标签的 `title` 原来是路径，现在第一行仍是路径，下面按需加落后数与上次自动 Fetch 的结果；
  失败时不再显示上次成功的时刻（那个时刻已过时，放在一起会让人以为是新的）。
- 状态按路径报给 App；关掉的标签留下的那条不清：再开同一路径时 RepoTab 挂上就会覆盖，留着无害。

- **原设计的错误：轮不到就等下一分钟**。实窗 E2E 里三个标签分别在第 1、2、3 分钟才 fetch：标签同时挂上、同一秒来问，
  每分钟只有一个轮到，10 个标签最后一个要等 10 分钟。改为后端答 `busy` 时 5 秒后再问；计时从固定间隔改成
  「上一次回来才排下一次」。对应测试先红后绿。

### Task 4

- 设置框的 `onSave` 多了第 4 个参数（自动 Fetch 的选择），原有 3 条断言跟着补上这个参数。
- 间隔填错（空、小数、出范围）时保存置灰并说明范围，**不悄悄夹进范围**：填 2 存成 5，用户会以为存的是 2。
  关着自动 Fetch 时不校验间隔，存回原来的值：不用的值不该拦住别的设置，再打开时还是它。
- 布局测试的设置框场景补上新字段，间隔取 1440（最长的四位数）。

### Task 5

- **实窗 E2E 覆盖**（scratch 里的 fixture，隔离的 identifier，脚本经 CDP 驱动）：启动一分钟后活动标签与没显示的标签都出现 `↓1`，
  悬停写明落后数与时刻；连不上的远程只在悬停里写原因、不弹红条；自动 Fetch 不写 `FETCH_HEAD`、不动本地分支；
  工具栏 Pull 之后 `↓N` 消失；设置框改间隔、落盘、关掉后回 `off`；`auto_fetch` 参数名对得上（带一条写错参数名的反例）。
- 第一轮 16/18：失败的两条是设置框保存，原因是本机已装的客户端占着 `Ctrl+Alt+J`，测试实例注册不上、整次保存被拒
  （`saveAllSettings` 先存快捷键、失败就不动后面几项，原有取舍）。测试配置里关掉快捷键后通过，与本次改动无关。
- `pnpm test:layout` 是在改 busy 重试之前跑的，之后只动了 `useAutoFetch.ts` 的计时，没有动弹框与样式，没有重跑。
- **没在实窗验的**：真的要输密码的 https 远程（没有可用的测试远程）。环境变量确实传到 git 起的程序由
  `prompts_are_switched_off` 覆盖，GCM 收到它之后不弹窗是按它的文档，没有实测。

### Task 6：独立 review 的发现与修复

独立 review（`/code-review high`）报了 10 条，逐条复现确认都成立，全部修了；每条都有先红后绿的回归测试。

| # | 发现 | 修法 | 回归测试 |
|---|---|---|---|
| 1 | **会丢同事的提交**：强推只带 `--force-with-lease`，它拿远程跟踪分支去比，而后台 Fetch 会悄悄更新跟踪分支，等于没保护 | 再加 `--force-if-includes`（git 2.30 起）：跟踪分支上的提交没在本地分支里待过就拒绝，报错里写明先 Pull | `force_push_refuses_to_drop_commits_that_were_only_fetched` |
| 2 | **会删用户没推过的 tag**：配了 `pruneTags`、或 refspec 写进 `refs/tags/*`、`refs/heads/*` 时，后台的 `--prune` 会删本地的 | 加 `--no-prune-tags`；refspec 写到 `refs/remotes/` 以外的仓库整个不自动 Fetch，悬停里说明 | `unpushed_tags_survive_prune_tags_config`、`refspecs_that_write_local_refs_are_left_alone` |
| 3 | 两个 worktree 的分支跟踪不同远程时，一个 fetch 过了另一个就被当成「刚 fetch 过」，↓N 一直是旧的 | 间隔按「仓库 + 远程」记，远程名显式传给 git；`FETCH_HEAD` 只看本 worktree 自己的 | `worktrees_tracking_different_remotes_are_both_fetched` |
| 4 | fetch 完 git 会跑 `gc --auto`，会被沉默上限杀在半路、每个间隔重来 | 加 `--no-auto-maintenance` | `no_garbage_collection_in_the_background`（`pre-auto-gc` hook，带对照组；review 没能复现，这里复现了） |
| 5 | 配了 `core.askPass` / `SSH_ASKPASS` 时后台仍会弹密码框；日志里「空值覆盖不了」写错了 | 环境里加空的 `GIT_ASKPASS`：git 找到空值就停，不再往下找 | `configured_askpass_programs_are_not_called`（本地 401 服务器） |
| 6 | 等后台 Fetch 让路的 10 秒里点「停止」没反应 | 等待时看这个操作自己的停止标志 | `stop_cuts_the_wait_short` |
| 7 | 删远程分支不让后台 Fetch 让路，刚删的 `origin/x` 可能被写回来 | `push_delete` 全程持有让路凭证，包括清跟踪 ref | `deleting_a_remote_branch_first_stops_a_background_fetch` |
| 8 | 后台 Fetch 的工作目录是 worktree 时删不掉它，报「被 git.exe 占用」 | `delete_worktree` 先让后台 Fetch 让路 | `a_background_fetch_inside_the_worktree_does_not_block_deletion` |
| 9 | 状态按引用比，任何一个标签刷新，所有标签都重画 | App 按「标签上看起来一不一样」比（`sameOnTab`），hook 里内容没变就留着原对象 | `sameOnTab` 2 条、`useAutoFetch` 1 条 |
| 10 | 设置存到一半失败、改回来再存，会以为没改、不发，框关了值还是错的 | 和后端此刻的值比，不和打开框时的值比；去掉 `saveAllSettings` 的 `before` 参数 | `saveAllSettings` 2 条 |

- **行为变化（第 1 条）**：原测试 `force_push_overwrites_remote` 断言「fetch 过同事的提交之后强推能盖掉它」，现在改成拒绝，
  测试拆成「只 fetch 过的拒绝」和「改写自己推过的提交照常」两条。代码原来的注释就写着「不会把同事的工作覆盖掉」，
  这是把它做到。代价：真想丢掉远程上的提交时，客户端里不能直接强推，要先合进来再改写，或者用命令行。
  另外 `--force-if-includes` 靠本地分支的 reflog 判断，关了 reflog 的仓库会多拒绝，不会少拒绝。
- 第 7、8 条的代价：后台 Fetch 正卡着时，删远程分支、删 worktree 最多多等 10 秒。
- 自动 Fetch 每次只取当前分支跟踪的远程，别的远程不管：标签上的 ↓N 只看它。
- **修完之后的实窗 E2E**：脚本 17/20。没过的三条（悬停里的时刻、强推的拒绝理由、`notDue`）都因为夹具里的 beta 先改写了提交，
  fetch 之前就已经「落后 1」，脚本没等到它轮到 fetch 就往下走了。等它 fetch 过之后直接查：再问回 `notDue`；强推被拒
  （`remote ref updated since checkout`，带「先 Pull」的说明）、远程没动。悬停里的时刻这一轮没有看到（脚本随后关掉了自动
  Fetch，关着时不显示），同一条在上一轮 19/19 里通过。
- `pnpm test:layout` 没有重跑：review 之后没有动弹框和样式。
