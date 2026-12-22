# 更新少弹框：白名单外的冲突不卡更新，停住时只有一个恢复框

> 2026-12-05 现场分析（另一台机器，快照 `E:\jkk-master`）写成，2026-12-06 在开发机按 review 意见修订后进仓库。
> 修订处标「（12-06 修订）」。实现计划：`docs/superpowers/plans/2026-12-06-update-fewer-dialogs.md`。

## 1. 结论

- 用户 2026-12-05 选了 A+B，原话：「怎么更新一次要弹出这么多的提示啊，这流程也太繁琐了吧，而且这个界面的描述层次很不清晰」。
- **A**：git 管的范围之外（不在白名单目录里、也不是白名单目录本身或它的上级目录）的 SVN 冲突，包括树冲突，不再让更新停在服务器原版上。更新照常做完、回到用户分支，最后只弹一次冲突列表，树冲突那一行写清服务器做了什么、在 TortoiseSVN 里怎么选。同时去掉更新确认框里那段红色「git 管不到的文件」清单，以及锁内复核里对这份清单的比对（锁内复核本身保留）。
- **B**：仍会停住的情况（白名单内的树冲突、目录冲突、git 管的文件冲突、文件被占用等）只出现一个恢复框，分三层：要做什么（直接列出要处理的冲突）／改动在哪（灰色）／详情（冲突时默认折叠）。不再在它上面叠冲突列表，「继续」再失败也不贴整段原文。
- **B2**（用户 12-05 追加，选了「① + ②」）：更新停住期间有程序改了 git 管的文件时，恢复框当场提醒，「继续」被拦时说对原因，不再叫人去体检基线、重建基线。① 本机 Claude Code 的拦截 hook 已经装好，不在 jkk 里，见 5.5。
- 12-05 那次按新流程走：确认框（没有红色清单）→ 更新做完、回到 work → 一个冲突列表，列 2 个 prefab 并说明「服务器删了，你本地改过」。原来是 3 个框，而且停在 `svn/base` 上。

## 2. 证据

对象：用户的真实仓库（SVN 1.14.5），2026-12-05 10:39–10:44 的一次「更新」r40228 → r40248。下面用到的 svn 命令都是只读的。

### 2.1 这次更新的经过

| 时间 | 用户看到的 / 发生的 |
|---|---|
| 10:39 | 更新确认框：红色警告列出 7 个 `.prefab`「git 管不到、你本地改过、这次更新又会碰到」，确认按钮标红。没说哪几个真会出事。用户问：「这个提示感觉没有必要吧？」 |
| 10:40 | `svn update` 之后 2 个文件变成树冲突（local file edit, incoming file delete or move upon update）。另外 5 个 prefab 自动合并，没有冲突。 |
| 10:40 | jkk 走 `on_update_conflict`：同一次 update 已经换掉 52 个 git 管的文件，回退会把它们写回旧内容，所以不回退。记录停在 `stashed`，HEAD 在 `svn/base`。 |
| 10:43 | 弹出「SVN 冲突」列表（叠在恢复框上面）：2 个树冲突，「本应用不处理，请用 TortoiseSVN 解决」。 |
| 10:44 | 关掉列表后露出恢复框：顶部一句去 TortoiseSVN，红条「你的改动没丢」，下面是后端报错原文：又说一遍去 TortoiseSVN、52 个文件清单、为什么没回退。 |

### 2.2 两个树冲突是什么

- 服务器：同事在 r40238 删除旧版页面（两个 prefab、对应 `.meta`、一个 `.playable`、两个 lua）。
- 本地：`svn diff` 只有删掉开场动画字段，推断是 Unity 自动重新序列化，不是手改（没向用户确认）。
- 范围：白名单（23 项）里没有 `Assets/Bundles/UI`。这两个路径不是 W-file，也不在任何白名单目录里，基线根本不收它们。

### 2.3 代码里的原因

| 现象 | 代码 | 说明 |
|---|---|---|
| 确认框的红色清单 | `src/engine/svnSyncIn.ts` `describeSyncInPreview`；后端 `svn_sync_check.rs` 收集 `outside` 的循环 | 收集「不是 W-file、本地改过、有 incoming」的条目，非空就 danger。文案「出现冲突时只能回 TortoiseSVN 处理，本应用没有它们的备份」是 phase 2c 写的，11-28 冲突列表上线后没跟着改，已经不成立。 |
| 锁内复核里的清单比对 | `svn_sync_in.rs` `verify_expect` 的 unseen 检查；前端 `needsFreshPreview` | 执行时清单里多出没确认过的文件，就报 `sync_in_needs_reconfirm`，前端重新预览。 |
| 树冲突一律停下 | `svn_sync_in.rs` `from_stashed` 的 `!c.resolvable`；`svn_conflict.rs` `classify` | resolvable = 不是树冲突、不是目录、不是 W-file。设计 2026-11-28 把树冲突留在「要回退」一类，理由是命令行没有干净的非交互解法（预研 §5.1）。这说的是 jkk 解决不了，不是说它会影响 git 那一侧。 |
| 冲突列表叠在恢复框上 | `src/components/svnSyncFlow.ts` `svnUpdate` 的 `box.stranded` 分支、`continueSyncIn` 里 `opensConflictList` | 停住时先弹冲突列表，关掉才露出恢复框；在恢复框里点「继续」又失败，会再弹一次。 |
| 恢复框没有层次 | `SyncRecoveryDialog.tsx`；`syncRecovery.ts` | 「你的改动没丢」用的是 `dlg-warning`（红）。「上次失败」原样显示 `lastError.message`，原文自带下一步，和框顶第二句重复；52 个文件清单占了大半个框。 |
| 冲突列表文案 | `src/engine/svnConflicts.ts` `describeConflictList` | 「树冲突、目录上的冲突或 git 管的文件」三类并列；只有树冲突时也显示 Unity 冲突标记那句；没说服务器做了什么。 |

## 3. 目标与非目标

目标：

- 白名单外的冲突（含树冲突）不让更新停在服务器原版上。
- 一次更新最多两个框：确认框，加上有冲突时的一个冲突列表。停住时只有一个恢复框。
- 每个要用户动手的提示，第一句说做什么、对哪几个文件。

非目标：

- 在 jkk 里解决树冲突。仍然去 TortoiseSVN，预研 §5.1 的结论不变。
- 白名单内的树冲突、目录冲突、git 管的文件冲突照旧停下（第一版）。白名单内的非 W 文件要不要放宽，看 Task 0 的证据（未决 1）。
- 交付（sync-out）的确认清单和勾选不动。
- 下次「更新」之前仍然要求先解决所有冲突（`svn_sync_check.rs` 的 `sync_in_svn_conflicted` 不变）。

## 4. 约束与不变量

- 只有 git 管的东西进基线。放行的冲突必须碰不到 W-file 和基线录制（S6–S7 的 `run_preflight` / `record_mixed` 只看白名单）。
- `svn update` 必须带 `--accept postpone`。
- 读走 libgit2、写走 git CLI 和 `run_git`；svn 调用走 `run_svn`。
- 改 Tauri 命令参数必须前后端同步，并且在 `pnpm tauri dev` 的真实窗口里验证（AGENTS.md §7.3）。
- 所有验证都在临时 fixture 仓库里做，不碰真实仓库（AGENTS.md 总规则、§8）。

## 5. 设计

### 5.1 A1 冲突分两个维度：卡不卡更新、jkk 能不能解

- `SvnConflict` 新增 `stops_update: bool`。现有 `resolvable`（jkk 能在列表里解决）的语义不变。
- 规则：`stops_update = git_managed || (touches_whitelist && (tree || dir))`。
- `touches_whitelist`（12-06 修订）：路径**等于**某个白名单根，或在某个白名单根之下，或是某个白名单根的上级目录。用 `WScope::roots()`（已归一成正斜杠、无尾斜杠）判定，**不区分大小写**。理由：判错的代价不对称，误判成「白名单外」就会放行，误判成「白名单内」只是停下；而 `WScope` 现有的「在根之下」是区分大小写的 `starts_with`，照搬会偏向放行。
- `from_stashed` 的 `!c.resolvable` 改成 `c.stops_update`。`on_update_conflict` 的报错只列 `stops_update` 的条目。

| 冲突 | 现在 | 改后 |
|---|---|---|
| 白名单外的文件树冲突（12-05 这次） | 停下 | 放行，列表里提示去 TortoiseSVN |
| 白名单外的目录树冲突（服务器删了整个旧模块，你改过里面的文件） | 停下 | 放行 |
| 白名单外的目录属性冲突 | 停下 | 放行。`svn:externals` 的目标路径只能在本目录之下，能影响白名单的必然是白名单的上级目录，已被 `touches_whitelist` 挡住 |
| 白名单内非 W 文件的树冲突（如 `Code/x.psd`） | 停下 | 仍停下（未决 1） |
| 白名单目录本身、白名单上级目录的树冲突、目录冲突 | 停下 | 仍停下 |
| git 管的文件、`.gitignore` / `.gitattributes` 的冲突 | 停下 | 仍停下 |
| 非 W 文件的内容冲突、属性冲突 | 放行 | 不变 |

### 5.2 A2 冲突列表说清树冲突

- `list_conflicts` 给树冲突补一段说明：对树冲突条目跑 `svn info --xml`（和现有 `read_info_conflicts` 同一批），解析树冲突的 operation / reason / action。XML 形状由 Task 0 实测确定。
- 前端按「本地 × 服务器」给一句话加下一步。TortoiseSVN 中文界面上按钮的确切文字没核实，文案只写动作。

| 本地 | 服务器 | 行上的说明 |
|---|---|---|
| 改过 | 删除或移走 | 服务器删了（或移走了）这个文件，你本地改过。在 TortoiseSVN 里处理这个冲突：不要你的改动就接受删除；要留着就保留本地，之后在 TortoiseSVN 里提交会把它加回服务器。 |
| 删了 / 丢失 | 改过 | 你本地删了这个文件，服务器改过它。在 TortoiseSVN 里选保留删除，或者恢复服务器的版本。 |
| 没加入 SVN | 新增 | 服务器新加的文件和你本地一个没加入 SVN 的同名文件撞了。先把本地那份挪走，再在 TortoiseSVN 里解决。 |
| 改过 | 替换 | 服务器把这个文件删了又新加了一份，你本地改过。在 TortoiseSVN 里选用服务器的新文件，或保留你的。 |
| 其他 | — | 显示「树冲突」加 svn 原话，去 TortoiseSVN 处理。 |

- 列表开头：更新做完时写「更新已经做完。下面 N 处冲突要在 TortoiseSVN 里处理，处理之前不能再『更新』。」不再写「或交付」：交付只扫白名单，白名单外的冲突不拦交付。
- `refusedNote` 不再三类并列，按实际出现的种类写。Unity 冲突标记那句只在有内容冲突的行时显示。

### 5.3 A3 去掉更新确认框的红色清单

- 为什么可以去掉：`svn update` 不会丢本地改动。文本改动要么自动合并，要么冲突并留下 `.mine`；二进制冲突保留本地那份；本地改过、服务器删除或替换，会变成树冲突，本地文件留着（12-05 现场就是带历史的 `A +`）。TortoiseSVN 更新也从不为此确认。这个清单唯一的作用是预告「可能要去 TortoiseSVN」，A1 之后白名单外的冲突不再卡住更新，预告就没必要了。Task 0 第 5 项在 fixture 里把这几种形状再测一遍，作为删除的依据。
- 删掉的东西：`SyncInPreview.outside_changes`、`SyncInExpect.confirmed_outside`、`verify_expect` 的 unseen 检查和错误码 `sync_in_needs_reconfirm`；前端 `svnSyncIn.ts` 的清单段落、danger、`expectFromPreview` 里的 `confirmedOutside`。`needsFreshPreview` 保留 `sync_out_needs_reconfirm`（交付还在用）。
- （12-06 修订）**锁内复核本身保留**：`verify_expect` 的分支 / 基线比对（`sync_in_state_changed`），以及锁内重跑前置检查（冲突、撞名、文件被占用；`svn_sync_check.rs` 的「剩余窗口」注释依赖它）都不动，只删清单比对。
- （12-06 修订）删掉 `sync_in_needs_reconfirm` 之后，`svnSyncFlow.ts` 里 `svnUpdate` 的「重新预览」循环（`for (refreshed…)`、`box.stale`、`PREVIEW_REFRESHED_NOTE` 对更新的用法）成了死代码，一起删；`needsFreshPreview` 的注释同步改。
- `svn_sync_check.rs` 里收集 outside 的那个循环，保留冲突、撞名两项判断，只删 outside 本身。
- 这是对设计 2026-09-12 §7.2 第 5 条（「非空时必须由用户确认」）的有意偏离，写进 decisions。
- 「已暂存的状态不会保留」那句不在本次范围（未决 4）。

（2026-12-22 修订）**整个确认步骤也去掉**：点「更新」、预览通过后直接执行，不再问「把 rX 更新到 rY」。

- 框没有删，改成打开就执行（`ConfirmRequest.autoStart`）。它还负责显示进度、留住错误，以及挡住界面：更新会收起改动、切分支，这期间点提交、丢弃只会被后端的同步锁拒绝。
- 检查服务器也在这个框里做，点下去就出现；检查完说明换成 `rX → rY`，没有警告、图标和按钮。先接管过外部更新、或服务器没有新提交（仍走完整流程）时各多说一句。
- 「已暂存的状态不会保留」不再预告，改成做完之后提示，只在真有文件丢了暂存状态时弹，并列出文件（新增文件的暂存实测会保留，不列）。
- `useConfirm` 改成排队：已有框开着时新框等它关掉，不再互相顶替（被顶掉的 Promise 永远不结束，「更新」会从此没反应）。
- 成功自己关；失败停在原地，可以重试或关掉。冲突、暂存版本没保住等结局提示照旧弹。
- 合并前的 merge driver 确认、「放弃」与「交付」的确认都不变。

### 5.4 B 恢复框分三层

```text
⚠ 这次更新没走完：有 2 处冲突要在 TortoiseSVN 里处理
   · Assets/Res/P1.prefab
     服务器删了这个文件，你本地改过。不要你的改动就接受删除。
   · Assets/Res/P2.prefab
     服务器删了这个文件，你本地改过。不要你的改动就接受删除。
   处理好之后点「继续」。

你的改动没丢：25 个提交在分支 work 上。处理完之前别在这里改文件。   ← 普通说明色

▸ 详情（上次失败 10:40）                                            ← 默认折叠

                               [放弃这次更新，回到 work]   [继续]
```

示意用的是 12-05 的数据；按 A1，这两个文件以后不会再让更新停下，实际会出现在这个框里的是白名单内的树冲突、目录冲突、git 管的文件冲突。

- 第 1 层「要做什么」：标题加一句下一步。`lastError.code` 是 `sync_in_update_conflict` 时，框里直接列出要处理的冲突：调用现有的 `svnUpdateConflicts`（命令 `svn_update_conflicts`），只列 `stopsUpdate` 的条目，每行用 A2 的说明。窗口重新获得焦点时重读一次（同一时间只跑一个），用户从 TortoiseSVN 切回来就能看到列表变短；列表空了，下一步改成「冲突都处理好了，点『继续』把这次更新跑完」。jkk 里能解决的冲突不在这里列，更新走完后照常弹冲突列表。
- 第 2 层「改动在哪」：`wipLine` 的文字不变，样式从 `dlg-warning` 改成普通说明色。
- 第 3 层「详情」：「上次失败（时间）」的原文放进可折叠的「详情」。只有 `sync_in_update_conflict` 默认折叠；其他错误码（如 `sync_in_files_in_use`，原文就是要关掉的文件）照旧展开，只换版式。
- 组件不直接 invoke：RepoTab 把 `loadConflicts` 传进 `SyncRecoveryDialog`，做法同 `SvnConflictsRequest.load`。
- 不叠框：停住、而且错误是冲突时，不再 `offerSvnConflicts`；在恢复框里点「继续」又失败时同样不弹（恢复框还在，它自己会重读冲突）。恢复框撤掉之后，才按原来的逻辑弹列表。
- 「继续」又因为同样的冲突失败：`dialog-error` 里不贴整段原文，只显示「还有 N 处冲突没处理」，并刷新第 1 层。

### 5.5 B2 停住时有程序改文件：当场提醒，并说对原因

证据（同日第二次停住）：10:41:35 本机另一个 Claude Code 会话在 jkk 停在 `svn/base` 时，改了一个 git 管的 `.cs`。它改之前跑了 `git status`，看到的是服务器原版，显示干净。10:48 点「继续」报 `sync_in_baseline_stale`，「放弃」也被拦下（`sync_in_unsafe_to_return`，这条的文案已经说对了原因）；用户在 TortoiseSVN 里 Revert 之后，11:08 点「继续」才走完。

- 只做「发现被改了」，不做「找出是谁」：那次编辑只开了文件几毫秒；占用检查（Restart Manager）只抓得到正开着文件的程序，事后也查不出是谁写的。
- 当场提醒：恢复框开着时同步锁已经放开，文件监听没有挂起，RepoTab 已经在收 `repo-changed`（后端已去抖）。收到后调一个新的只读命令，跑和「继续」同一套 `dirty_w_files` 判定（同一时间只跑一个）。有结果就在第 1 层最上面标红：「hh:mm:ss 起有程序改了下面这些文件：…… 先让它停下（后台的 Claude、Codex、代码生成工具等）」。
- （12-06 修订）**排除冲突路径**：`dirty_w_files` 只看文件在 SVN 里干不干净，分不出是谁改的。停住的原因本身就是 git 管的文件冲突时，那些文件是 `C`；用户在 TortoiseSVN 里解决时选了保留本地，就成了 `M`。两种都不是「别的程序改的」。新命令要把当前冲突清单里的路径、以及这次停住时记下的冲突路径排除掉（具体做法见计划 Task 4b）。正常流程下 W-file 冲突很少（S2 已把它们换回原版），但这句文案是在说别的程序改了文件，说错了会误导用户。
- 说对原因、给对出路（12-06 修订）：现在「继续」从中断处接着走（`fresh = false`）时，S4 发现 git 管的文件不干净，走 `on_stale_baseline` → `rolled_back(MaybeUpdated)` → `back_to_orig`，而 `back_to_orig` 第一步就是同一个 `dirty_w_files`，所以这次回退**必然失败**，用户看到的是 `stale_error`（叫人去「体检基线」「重建基线」）再接一句「另外：回到原分支也没成功……处理好之后点『放弃』」。改成：`fresh = false` 时**不再调 `rolled_back`**，直接报新错误码 `sync_in_edited_while_stranded`，记录原样保留。文案借用 `sync_in_unsafe_to_return` 已有的步骤：「更新停住期间，下面这些文件被别的程序改过：…… 要保留就先复制一份，再在 TortoiseSVN 里对它们 Revert，然后点『继续』」。本进程一路走过来（`fresh = true`）的 S4 照旧报 `stale_error` 并回退。
- 「放弃」那条（`sync_in_unsafe_to_return`）的文案已经说对了原因，不改。
- 不做：同步正在进行（持锁、监听挂起）的那一两分钟不提醒，被改的文件由 S4 和回退时的现有核对兜住。也不做「一键存起来、还原、走完再放回」（方案 ③），等这两项用一段时间再定。
- jkk 之外已经做了的：2026-12-05 在那台机器的 Claude Code 全局设置里加了 PreToolUse hook。混合仓库的 HEAD 在基线分支上，或同步锁正被持有时，拒绝 Edit / Write / NotebookEdit 修改这个仓库的文件。它挡不住 shell 命令写文件、Codex 和代码生成工具，所以 jkk 里的提醒仍然要做。

## 6. 备选与取舍

| 方案 | 做法 | 为什么不选 |
|---|---|---|
| 只改文案 | 保留三个框，各自缩短文案 | 还是停在服务器原版、还是三个框，用户最主要的抱怨（繁琐）没解决 |
| 放行所有非 W 文件的树冲突（含白名单内） | 规则只看 `git_managed` | 白名单内的非 W 条目会进 `run_preflight` 的 nodeRevs，带历史的 `A +` 节点可能让录基线走混合版本或直接报错。没有证据之前不放（未决 1） |
| 在 jkk 里解决树冲突 | `svn resolve --accept working` 等 | 预研 §5.1 实测会留下 `A +` 之类的半成品。这次用户要的是「接受删除」，命令行做不出干净的等价操作 |
| 确认框只点名会变成树冲突的文件 | 用 `svn status -u` 的 `repos_item = deleted / replaced` 预告 | 被 A+B 取代：A1 之后白名单外的不再卡住，预告没用；白名单内的仍会卡住但很少见，由 B 的恢复框兜底 |
| 冲突列表和恢复框都留着，只调顺序 | 先恢复框，再冲突列表 | 两个框说同一件事，用户还是要多关一次 |

## 7. 失败、安全与兼容

- 放行之后：更新照常做完，基线推进、回到用户分支、stash 放回。被放行的冲突留在工作副本里，下次更新的前置检查照旧拦下，提示先解决。
- 树冲突不会被当成干净：`read_conflicts` 照旧看 `tree_conflicted`（必测 #9 的初衷不变），只是分到「不卡更新」那一类。
- 旧记录：已经停在 `stashed`、`lastError` 为 `sync_in_update_conflict` 的旧记录，升级后点「继续」会重读冲突、按新规则放行。（12-06 修订）这依赖「冲突还在时 `svn update` 跳过冲突节点、退出码为 0」，Task 0 第 6 项实测。
- 命令参数：`svn_sync_in` 的 `expect` 去掉 `confirmedOutside`。`SyncInExpect` 没有 `deny_unknown_fields`，旧前端多传这个字段也不会报错；前后端同版本发布，但仍要在真实窗口里跑一次更新，确认 invoke 是通的。
- 回滚：整个改动一个 PR，有问题就装回上一个版本。journal 字段不变（B2 若需记下停住时的冲突路径，见计划 Task 4b 的取舍），没有数据格式迁移。

## 8. 验收（装到本机之后）

- [ ] 点「更新」：不用确认，直接出现「正在更新…」，做完自己关（2026-12-22 修订）。
- [ ] 服务器删了你改过的白名单外文件：更新做完、回到 work，只弹一个冲突列表，那一行写着「服务器删了这个文件，你本地改过」和怎么选。
- [ ] 还没处理这些冲突时再点「更新」：被拦下，提示先解决冲突（和现在一样）。
- [ ] 停住的情况（例如文件被占用）：只出现一个恢复框。要做的事在最上面，「你的改动没丢」是普通颜色；详情在冲突时默认折叠，其他原因照常展开。
- [ ] 停在冲突上时：在 TortoiseSVN 里解决后切回 jkk，恢复框里的冲突列表变短或清空，点「继续」能走完。
- [ ] 更新停在恢复框时，用别的程序改一个白名单里的 `.cs`：恢复框几秒内在最上面列出它。点「继续」被拦时，说的是「停住期间被别的程序改过」，并给出复制、Revert、继续三步，不再提体检基线和重建基线。

## 9. 未决

1. 白名单内非 W 文件的树冲突要不要也放行：看 Task 0 第 3 项。能正常录完基线就放宽规则，否则保持停下。
2. 树冲突的 XML 字段形状：Task 0 第 1 项确定。
3. TortoiseSVN 中文按钮原文：核对不了就只写动作。
4. 确认框里「已暂存的状态不会保留」每次都显示：可以改成只在有暂存文件时显示。不在本次范围。（2026-12-22：确认步骤去掉后不再需要）
5. 「在 TortoiseSVN 中打开」按钮：不在本次范围。

## 10. 相关

- 设计 `docs/superpowers/specs/2026-11-28-update-conflict-resolve-in-jkk-design.md`：树冲突仍回退的出处。
- 预研 `docs/superpowers/specs/2026-11-25-update-conflict-resolve-in-jkk-analysis.md` §5.1：树冲突命令行解法的实测。
- 计划 `docs/superpowers/plans/2026-11-30-sync-in-never-strand.md`：恢复框的来历。
- 设计 `docs/superpowers/specs/2026-09-12-svn-git-hybrid-design.md` §7.2 第 5 条：A3 偏离的条款。
