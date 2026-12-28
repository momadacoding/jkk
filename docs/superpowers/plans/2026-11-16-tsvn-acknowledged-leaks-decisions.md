# TortoiseSVN 提交时已确认的泄漏不再拦自动跟进：实现日志

设计：[`../specs/2026-11-16-tsvn-acknowledged-leaks.md`](../specs/2026-11-16-tsvn-acknowledged-leaks.md)（方案 A）。
没有单独的计划文件，设计 §9 的五步即 Task 划分。

## 进度总账

| Task | 状态 | 产出 | 验证 |
|---|---|---|---|
| T1 `TsvnEvent.warned`、`WarnedHunk`；Check-commit 写事件 | 完成 | `tsvn_inbox::{TsvnEvent::warned, WarnedHunk}`；`tsvn_hook_cli::{check_commit, repo_paths}` | `tests/tsvn_hook_cli.rs` 改 4 条、新增 3 条，30/30 |
| T2 收件箱 C↔P 配对、已确认集合、清理 | 完成 | `tsvn_inbox::{HookEvidence::acknowledged, latest_before, check_of, is_lead_up}`；`read_evidence`、`prune_inbox` | `tests/tsvn_inbox.rs` 新增 11 条，25/25 |
| T3 跟进拆分 `leaks` / `acknowledgedLeaks`；journal 兼容 | 完成 | `FollowReport::acknowledged_leaks`、`FollowOutcome::NeedsManual::acknowledged_leaks`、`ManualNeeded`、`Who::acknowledged`、`split_acknowledged`、`OthersCtx::acknowledged` | `tests/svn_follow_hooks.rs` 新增 11 条（含 review 后补的 1 条），24/24；`svn_backend.rs` 序列化与旧 journal；`svn_follow.rs` 的 `NeedsManual` 解构补字段 |
| T4 前端报告分节 | 完成 | `svnFollow.ts` 的 `acknowledgedLeaks` 类型、`acknowledgedLeaks` 节、冲突框的 `ackedLeakSection` | `svnFollow.test.ts` 新增 5 条；`FollowReportDialog.test.tsx` 新增 1 条 |
| T5 E2E 5d、独立 review、PR | 完成（PR 187，Draft） | E2E 5d 写进 `e2e/2026-11-02-svn-c1h-tsvn-hooks-e2e.md`；review 修复见 T5 节 | review 后 `svn_follow_hooks` 24/24、`tsvn_hook_cli` 30/30，fmt / clippy 干净；E2E 5d 4/4 步通过（2026-11-20，真 TortoiseSVN 1.14.9） |

T1–T4 的整体验证（2026-11-20，本 worktree）：

- `cargo fmt --check` 通过；`cargo clippy --all-targets` 无告警。
- `cargo test` 分三批（全量一次跑会被系统以内存不足停下）：`--lib` 177、`svn_backend` 35、`svn_follow_hooks` 23、`svn_leak` 51、
  `tsvn_hook_cli` 30、`tsvn_hooks` 28、`tsvn_inbox` 25；`svn_follow` 137、`svn_follow_auto` 38；`svn_follow_snapshot` 12、
  `svn_sync_in` 77、`svn_follow_replay_budget` 1、`svn_follow_scan_budget` 1。全部通过。其余测试二进制只确认了能编译（`cargo build --tests`），没有跑。
- `pnpm build` 通过；`pnpm test` 104 个文件 1856 条全过。
- 没跑 `pnpm test:layout`：没改弹框组件和样式，只改了 `src/engine/svnFollow.ts` 给出的节。

## 决策条目

### 开工前定下的（设计 §8 的未决问题）

- **§8 第 2 条 分节 level**：用 `info`。用户在提交框里已经确认过，再标成要处理的一项等于第三次问；分节保留作留档。
- **§8 第 3 条 窗口**：沿用 `PAIR_WINDOW_MS`（10 分钟），没有实测数据前不另起常量。
- **§8 第 4 条**：留到 T5 的 E2E 5d 实测。实测之前，配对规则按设计要求路径集合完全相同；万一 Proceed anyway 之后 PATH
  不同，结果是配不上、照旧拦（安全方向），不会错误放行。
  **2026-11-20 实测（TortoiseSVN 1.14.9）**：Proceed anyway 之后 `pre_commit` 的 `paths` 与 `check_commit` 完全相同（都是
  `["Code/L.cs"]`）。用户盯着警告框的那段时间计入 C→P 间隔，这次 18.3 秒，远小于 10 分钟窗口。

### T1 Check-commit 写事件

- 事件的 `paths` 用与 Pre / Post 同一个转换（抽成 `repo_paths`）。全在仓库外时不写事件，判定照旧返回，与 Pre / Post「空事件不写」一致。
- `warned` 取 `local_only_leaks_on_disk` 的每个 hunk，Present 和 Unknown 都算：弹框里两种都列了，用户看过的就是这些。
- 写事件放在判定之后、返回之前，失败只记日志。用测试钉住：收件箱的位置被文件占住时，有泄漏照样退出 1，没有泄漏照样退出 0。
- 原来的 `check_commit_writes_no_event_and_exits_zero` 实际测的是「目录不是 git 仓库 → 算不出 → 放行」，改名为
  `check_commit_in_a_directory_that_is_not_a_repo_writes_no_event_and_exits_zero`，断言不变（仍然不写事件）。

### T2 配对与清理

- **计划没写的坑**：原来的 `prune_inbox` 对「不是 Pre」的事件一律按 `processed` 删，跟进传的 `processed` 是「早于读收件箱的时刻」。
  Check-commit 事件如果走这条，用户盯着警告框时恰好跑了一次跟进（自动跟进由别人的提交触发），C 会被清掉，之后点 Proceed
  anyway 写下的 P / Q 就配不上了（结果是照拦，方向安全，但功能失效）。所以 Check-commit 和 Pre 一样归为「只靠配对才有意义的事件」
  （`is_lead_up`）：不按 `processed` 直接删，跟着配上的已处理 Post 一起删，配不上的按 `ORPHAN_PRE_TTL_MS` 删。设计 §5.3 的
  「孤儿 C 按 24 小时删」就是这个意思，这里把它落实成不被 `processed` 提前删。
- 孤儿的定义：没有被「某条成功 Post 配上的 Pre」配上。失败的 Post（有 error）配不上任何 Pre，它的 P 和 C 都按孤儿 TTL 删，
  与原来 Pre 的处理一致。
- `pair_of` 抽成 `latest_before(events, i, kind)`，P↔Q 与 C↔P 共用同一套条件（路径集合相同、不晚于、窗口内、取最晚），
  原来 P↔Q 的行为没变（原有用例全过）。
- 没有 `warned` 字段的 `check_commit`（手写、或以后格式变了）照样读得懂，但不算确认。

### T3 跟进拆分

- **偏离设计**：设计 §5.3 写「其他分支：`plan_others` 本期不拆分」。核对代码发现 `plan_other` 把其他分支的泄漏也并进
  `report.leaks`，而 `auto_blocker` 条件 8 看的是整个 `report.leaks`。不拆的话，只要另有一条分支带着同一个 Local-Only commit
  （从工作分支切出来的分支都带着它），自动跟进照样被挡，目标落空。所以 `plan_other` 也拆，但**拆完照旧不移动那条分支**（仍进
  `behindBranches`，原因文案不变），设计 §2.2「本期不处理其他分支的落后基线」照样成立。拆的判据与当前分支相同，含 commit OID：
  OID 相同才算同一个已确认的 commit，各自重写过的照旧拦（与 §8 第 1 条的倾向一致）。测试
  `a_sibling_branch_with_the_same_commit_stays_behind_without_stopping_auto_follow`。
- 已确认集合只在钩子健康时才有（`Who::events` 只在 `HookHealth::Healthy` 时读）。钩子失效时即使收件箱里有完整的 C→P→Q 也不用：
  测试 `acknowledgement_is_not_used_when_hooks_are_not_healthy`。
- **计划没写的坑**：部分自动跟进（`held_candidates` 留下文件之后的第二遍）的报告是排除留下的文件之后算的，留下的那个文件的泄漏
  不在 `report.leaks` 里，只出现在 `heldBack` 的原因里。这是原有行为，与本改动无关；测试 `only_the_unacknowledged_file_stays_behind`
  按这个形状断言（初稿断言 `leaks == [B]`，跑出来是空，改了断言，不是改了代码）。
- 冲突出口（`ManualNeeded`，含 `stale_disk`）同样拆，`NeedsManual` 新增 `acknowledgedLeaks`。`held_candidates` 对冲突出口只看
  `m.leaks`，已确认的不再以「泄漏」为由留下（冲突文件照样以冲突为由留下）。
- 同一文件里只有部分 hunk 被警告过时，按 hunk 拆成两条 `Leak`（同 branch / commit / path），一条进 `leaks`、一条进 `acknowledgedLeaks`。
- **为什么这么改是安全的**：放行的唯一路径是 `report.leaks` 里的 hunk 被挪到 `acknowledgedLeaks`，条件是 `(commit, path, oldStart,
  lines)` 与一条 Check-commit 的 `warned` 完全相同，且那条 C 经 P 配上了一条成功的 Post，且钩子健康。设计 §5.2 表里每个「拦」的场景
  都有测试：只有 C（命令行提交）、只有 P→Q（关掉拦截 / Check-commit 算不出）、commit 重写过、同文件另有没警告过的 hunk、钩子失效。
  跟进的写入路径没有改动，只改了「拦不拦」这个判定。

### T4 前端

- 新节 `acknowledgedLeaks` 放在 info 节的最前（文件清单之前），文件清单可能上千行。已丢弃的提交照「泄漏告警」一节的规则单列
  「已从分支移除」一组（`isRemoved`：提交在 `dropped` 里、且分支不在 `behindBranches` 里）。
- 冲突框（`describeFollowOutcome` 的 `needsManual`）里加一段「提交时已确认的 Local-Only 改动：…」，只有未确认泄漏时才出原来那段。
- 旧后端没有字段时按空处理，不出这一节。

### T5 独立 review（opus 子代理，2026-11-20）

0 阻断、2 建议、3 nit。处理：

1. **建议，已修**：`proceed_anyway_leak_does_not_stop_auto_follow` 断言收件箱清空，但事件时刻是 1970 年，按 14 天 TTL 本来就全删，
   测不到 C / P / Q 连带删除（虚假信心）。改用真实时刻，另放一条将来时刻的事件，断言只剩它一条。
2. **建议，不改代码、记入设计 §6**：Abort 之后 10 分钟内再提交，这次 Check-commit 算不出或写不进事件时，P 会配上前一次的 C。
   reviewer 提的收紧办法（C 与 P 之间不能有别的 P）挡不住这个场景（Abort 不写 P），所以没采用。用户看过的就是同一批 hunk，接受。
   设计 §5.2 表第 6 行补上前提「窗口内没有更早的 C」。
3. **nit，已补**：跟进层补了「Abort → 删补丁 → 干净的第二次检查」的用例 `a_clean_recheck_after_an_abort_is_the_one_that_counts`
   （手写干净的 C2，补丁仍上了服务器，照旧拦）。
4. **nit，不改**：整文件判定的哨兵 `(0, 0)` 与「文件开头纯插入」的 hunk 同形。只有磁盘与 NEW 对二进制的判断不一致、且补丁另从别处上了
   服务器时才会误认，本期不改；以后要收紧，就在 `WarnedHunk` 里区分整文件。
5. **nit，已补**：两条「写事件失败」的用例加断言：收件箱位置仍是那个文件，确实没写进去。

### T5 E2E 5d（2026-11-20）

- 环境：真 TortoiseSVN 1.14.9；本分支 `pnpm tauri dev`，用 `--config` 换成独立 identifier，核对过进程路径在本 worktree 下；
  fixture 在 scratch 目录。TortoiseSVN 的按钮用 Windows UI Automation 找到后发 `BM_CLICK` 点击（这些 Win32 按钮被 UIA 报成 Pane，没有 Invoke）。
- 结果：第 1–3 步见上面 §8 第 4 条。第 4 步：应用启动即自动跟进（1.3 秒），不出泄漏横幅；报告的「提交时已确认的 Local-Only 改动」
  一节列 `Code/L.cs`，在「已从分支移除」组下；「丢弃的 commit」是 `2abbb6b`，判定依据是钩子事件；收件箱跟进后清空（C / P / Q 连带删除，
  与 T2 的清理规则一致）。
- **计划没写的坑**：中间 dev 应用被系统以内存不足停掉过一次，重启后由「打开仓库时的自动跟进」完成第 4 步，不需要再点回窗口。
- 收尾：用 `tsvn_hooks_unregister` 撤销 fixture 的钩子注册，`HKCU\Software\TortoiseSVN` 的 `hooks` 值恢复为不存在（注册前就不存在）；
  删掉 fixture 目录与该 identifier 的 `%APPDATA%`、`%LOCALAPPDATA%` 目录。

## 后续：抵消掉的 Local-Only Revert（2026-12-24，PR 274）

现象：Local-Only 提交 A 和它的 Local-Only Revert R 抵消后，R 加回的行仍被判 `Present`。判定只拿 R 的父提交作基准，而那是打了
补丁的版本。

- **判据**：把 A 和 R 从这个文件的历史里拿掉，用三方合并重演中间的提交，结果与 R 逐字节相同才算抵消。一个 A 只能抵消一次；先逐个试，
  再试最近的连续几个。合并在内存对象库里做，不写仓库。只对已经判成泄漏的文件做，出错就照旧报（钩子出错是放行的，不能连累别的
  文件）；增删的行加起来不为零的组合不重演，否则 30 个补丁、30 个功能提交的分支上要 37 秒。
- **否决的做法**：拿 hunk 与 `svn/base` 比（看基线→NEW 有没有送上去、看基线→L 有没有碰到、看增删的行是否对调）。三轮 review 各找出 3 条
  漏报：删掉的行在基线之后改写过、块挪了位置、相同的行连片时 git 把改动滑到别处、分两步撤销功能、同样的行另有来历。
- **为什么要看 SVN BASE**：`svn update` 之后还没跟进时，A 可能把同事的改动也收了进去，R 就会撤销它。所以工作副本的 BASE（`.svn/pristine`
  的内容）必须与分支分叉点上的内容相同（分支落后时比 `svn/base` 早，不能拿 `svn/base` 比），比内容不比 revision（switch、退回旧版本时 revision 反而更小）。读不出来、找不到工作副本都照旧报。
- **为什么由钩子定、跟进沿用**：这一条只有提交那一刻看得到。钩子把认定的 hunk 写进 Check-commit 事件的可选字段 `cleared`，跟进经同一条
  C → P → Q 链取用；没有这条记录（绕过钩子、钩子失效）时跟进照旧拦。`EVENT_VERSION` 不变，旧版会忽略这个字段。
- **已知的多报**：只撤了一部分的 Revert；分支上有合并提交（一律不认定：新基线合进来之后分叉点会变，比不出补丁收没收同事的改动）；A 与 R 之间另有提交改了紧邻的行（三方合并会冲突）；展开了 svn 关键字的文件；还没跟进时。

## 后续：文件是同事改的，跟进也要认得抵消（2026-12-28）

现象：上一节的结论只随本机的 Check-commit 事件走。同事改了文件、`svn update` 拿到之后，本机没有这条事件，跟进就把 Revert 判成泄漏，
自动跟进被拦。

- **判据**：抵消照旧靠重演历史认定。「A 没有收进同事的改动」跟进时已经看不到，换成向服务器查证：从分叉点的基线到新基线，这个文件的
  每次提交作者都不是我（`svn_log::changed_only_by_others`）。这时不管 Revert 撤销了什么，都不是我带上服务器的。补丁本身照常判定。
- **为什么不能只看最后一次提交的作者**：我绕过钩子提交、同事接着又改，最后作者是同事，我那次就漏了。所以查整段 `svn log`。
- **没预料到的坑**：文件删掉又加回来时，`svn log -r 旧:新 url@新` 只给加回来以后的提交，退出码是 0、没有任何提示（真实 svn 实测）。
  `svn cat -r 旧 url@新` 会报 E195012，用它挡住。
- **独立 review 找出的两处漏报（合并前已修）**：
  1. 补丁把 `svn update` 拿到、还没跟进的同事改动一起收了进去，Revert 又一起撤掉：服务器上确实只有同事的提交，但这个 Revert 会把
     同事的改动改回去。现在另在新基线上重演一遍，带不带这对提交结果必须逐字节相同。
  2. external 换了地址：`units_cached` 按 `svn/base` 缓存，跟进时还是旧地址，问到的是另一个文件的记录。改为现枚举，并要求服务器上
     旧 revision 的内容就是分叉点的内容，否则新地址更早的提交里可能有我的，区间里看不到。
- **照旧拦的**：不知道我的 SVN 用户名；看不到作者；我在这段时间里提交过又没有钩子结论；文件删掉过；服务器问不通。用户名不分大小写。
- **代价**：只对已经报出来、又认出抵消的文件各跑两条 svn 命令；问失败一次，这次跟进就不再问。
