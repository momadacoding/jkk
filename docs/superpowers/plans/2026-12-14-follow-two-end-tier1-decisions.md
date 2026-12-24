# 2026-12-14 跟进冲突时的两端判定（档 1）— 决策日志

设计：[2026-12-14-follow-two-end-design.md](../specs/2026-12-14-follow-two-end-design.md)。没有单独的计划文件，本文按
Task 记进度与决策。

## 进度总账

| Task | 状态 | 产出文件 | 验证 |
|---|---|---|---|
| T1 失败用例 | 完成 | `src-tauri/tests/svn_follow_two_end.rs`（11 个，review 后 13 个） | 改动前 5 个档 1 用例失败（都是 `NeedsManual`），6 个「照旧冲突 / 不判定」的通过 |
| T2 位置守卫（纯函数） | 完成 | `src-tauri/src/engine/svn_follow_two_end.rs`（`guard_passes` + 9 个单元测试） | `cargo test --lib svn_follow_two_end` 9 过 |
| T3 档 1 判定接入重放 | 完成 | `svn_follow_two_end.rs`（`tier_one`）、`svn_follow.rs`（`replay_with_two_end`，当前分支与其他分支）、`svn_follow_disk.rs`（两个公开的小函数） | 新用例 11 过；变异核对见 T3 |
| T4 跟进报告 | 完成 | `FollowReport::two_end`、`src/engine/svnFollow.ts`「换成 SVN 版本的路径」一节的说明 | 新增 vitest 1 个（改前失败）；`svn_backend` 序列化断言 |
| T5 验证、review、PR | 完成 | | 见「验证」与「独立 review」 |

### 验证（2026-12-14，worktree `svn-follow-two-end-tier1`）

- Rust：`cargo fmt --check` 干净；`cargo clippy --all-targets` 无告警；`cargo test --lib` 275 过；`svn_follow_two_end` 11 过；
  `svn_follow` 155 过；`svn_follow_hooks` 57 过（改了 3 个用例的形状，见 T3）；`svn_backend` 37 过；
  `svn_follow_auto` 44、`svn_follow_resolve_with_disk` 10、`svn_follow_snapshot` 12、`svn_follow_squash_with_disk` 3、
  `svn_follow_index` 35、`svn_follow_mark` 52、`svn_follow_disk` 19 过，其余 `svn_follow_*` 预算类与杂项全过。
  全量 `cargo test` 会被内存回收，按测试二进制分批跑。
- 前端：`pnpm build` 过；`pnpm test` 130 个文件 2488 过。没动弹框，不跑 `pnpm test:layout`。
- 真实窗口（`pnpm tauri dev --config` 换 identifier 隔离，核对过运行的是本 worktree 的 `target\debug\app.exe`；
  临时 SVN fixture，经 CDP 调 `svn_init_hybrid` 初始化）：造 S5 形状、没有线索（`svnUser` 设成别人，用 `svn` 命令行
  提交，没有钩子事件）。窗口重新加载后**自动跟进直接完成**（2.1 秒），横幅「已自动跟进 SVN 侧的新内容」；详情里
  「换成 SVN 版本的路径」列出两个提交，说明写着 `Code/A.cs` 是按两端合并认出的；两个中间提交丢弃，`work` 是
  `svn/base` 加上「别的本地工作」，`HEAD:Code/A.cs` 是 SVN 版本，`git status` 干净。验完删掉了两个 identifier 目录。

## 动手之前：方向的核对

- **我在 review 里说错的一处**：review 时说「S5 形状有钩子也卡」。实际 `supersede_safe` 在冲突时只核对冲突块以外，
  中间版本能换，`two_commits_squashed_into_one_tortoise_commit_are_superseded_without_a_usable_mark` 早就覆盖。
  档 1 真正补的是**没有任何线索**的情况；分析报告原来那句「有钩子事件时已能靠 reflog 认出」是对的。
- **用户在对话里定的三点**：方向认可（不换 merge，加两端判定）；档 2 不让自动跟进做；PR 2（档 2 一键跟进）先不做。
- **分析报告里的现场标识**：报告引用了用户项目的真实文件名、revision 号、提交 hash、工作机路径。设计文档与用例一律
  换成占位（`Code/A.cs`、`mid` / `final` / `svn`），AGENTS.md §11.1。

## T1 失败用例

- **计划没写的坑：S1 走不到重放**。分支上只有改过 A 的两个提交时，A 在分支顶端就等于 SVN，「已全部提交」捷径
  （`all_committed`）直接把分支移到新基线，不重放、不冲突。所以 S1、S5 都在分支上多放一个改 B 的本地提交，
  与 `svn_follow_hooks.rs` 里同类用例的做法相同。
- **发现的已有问题（不在本 PR 修）：「已全部提交」捷径会吞掉撤回**。S3 形状（一行改了交上 SVN，之后在 git 里改回，
  没交）且分支上没有别的改动时，A 的净改动为空，`all_committed` 只看「分支改过的路径」，A 不在里面，于是直接取
  SVN 版本，git 里的撤回没了。分析报告说「逐个重放在 S3 里保住了撤回」只在分支上还有别的改动时成立。
  这是捷径本身的行为，与档 1 无关；用例 `a_clean_replay_is_left_alone` 加了 B 的提交绕开它，问题记在 PR 正文里另开处理。
- **其他分支用例的现场**：checkout 到另一条分支时，磁盘上的 A 是 SVN 版本、与目标分支不同，用 `checkout -f`
  （临时 fixture 仓库），再 `svn revert` 让磁盘回到 SVN 版本，和现场「磁盘总是 SVN」一致。

## T2 位置守卫

- **做法与设计一致**：每行一个标记、每个行间隙一个标记，沿着改过 f 的各版本 `diff -U0`（libgit2 `Patch::from_buffers`，
  与 `svn_leak` 的 `spans` 同一套参数）传下去。`tip` → `NEW` 的改动块碰到块内的行、两侧间隙、紧挨着的上下行即不过。
- **「相邻」的取舍（设计里留的未决项）**：算重叠。理由：git 的三方合并本来就把挨在一起的两边改动当冲突；守卫不比它
  更宽。代价是同事改在我改过的那一行紧挨着时落到档 2（照旧冲突），不会合错。
- **S7 怎么拦下来**：加了又删掉的那一行留下一个碰过的间隙；`tip` → `NEW` 在那个位置插回 X，改动块的起点正是这个间隙。

## T3 档 1 判定接入重放

- **偏离设计（实现层面）**：设计写「判定出错退回现在的行为」。实现按文件隔离：一个文件判不了只记日志、不连累别的文件；
  整体读不出（列不出分支、读不出树条目）才整轮放弃。两者结论都是「照旧冲突」。
- **分支自己新建的文件不走合并判定**：`scope` 里没有的文件（两边都是新增），合并基础是空文件，几乎总是冲突，只认
  「条目相同」。设计里没写，补进设计 §4.2。
- **memo**：档 1 只换不与其他本地分支共享的提交，共享的那段 memo 不受影响；从第一个被换的提交起，上一遍的结果都从
  memo 去掉再重放。不去掉的话 `replay_onto` 会拿旧结果接在新链上，报「不接在当前的重放链上」。
- **报告**：档 1 换掉的路径进 `rewritten`（`split_snapshot` 的 F2 ① 规则带上档 1 的路径，免得被归到快照那一节），
  同时进 `two_end`；F2 ① 核对没通过、档 1 又换掉的，从 `not_rewritten` 里去掉，免得两节说法相反。
- **改了已有用例的形状（`svn_follow_hooks.rs`，都是「没有线索 → 冲突」的形状，现在档 1 能接住）**：
  1. `a_tortoise_commit_not_yet_in_the_new_baseline_is_not_used_by_reflog`：改断言为跟进完成且 `two_end` 有 A。
     reflog 若被误用，F2 ① 会在重放前换掉它、根本不冲突，`two_end` 就是空的，所以原来的意图（reflog 不认）仍然被钉住。
  2. `the_auto_conflict_names_my_own_tortoise_commit_on_the_file`：同事改的行从第 4 行换成紧挨着我第 1 行的第 2 行，
     守卫不放行，冲突留着，横幅文案的断言不变。
  3. `a_branch_left_behind_by_the_earlier_conflict_is_followed_once_the_commits_are_recognised`：第一次跟进用新增的
     `fault::without_two_end()` 关掉档 1，造出旧版本留下的「冲突后只发布了基线、分支落后」现场；第二次跟进照旧。
- **变异核对**（临时改代码，跑 `svn_follow_two_end`，改完还原）：
  - 守卫永远放行 → S6、S7 失败；
  - 不排除共享提交 → `a_commit_shared_with_another_branch_keeps_the_conflict` 失败；
  - 不排除 Local-Only → 第一版用例**没失败**（Local-Only 提交自己就冲突，排除与否结果相同），改成「补丁跟着最终版
    一起交上 SVN」的形状后失败：不排除时跟进悄悄完成、补丁的泄漏只剩一条告警。

## 为什么这样改是安全的

- 只在逐个重放已经冲突时介入：`replay_with_two_end` 第一遍不冲突就原样返回，与改动前逐字节相同
  （`svn_follow` 155 个、`svn_follow_auto` 44 个等已有用例全过）。
- 档 1 之后 f 等于新基线；合并结果 = 新基线说明分支的净改动都在里面，守卫排除了「撤回没交」，用例 S6、S7 钉住。
- 看的是分支顶端，不是磁盘：#246 放弃自动整条换的 3 个用例（部分提交时临时撤掉磁盘上的改动）全过。
- 不写磁盘、不动 ref：判定只读对象，合并用 `git merge-file -p --object-id`（结果输出到 stdout，不写对象），重放仍是
  对象层，发布与崩溃恢复沿用原流程。

## 独立 review（2026-12-14，独立 Opus agent，按 AGENTS.md §13）

| # | 级别 | 发现 | 处理 |
|---|---|---|---|
| 1 | 高危（已复现） | 守卫只看改动块两头的间隙。同事把「加了又删掉的那一行」上下两行都改了时，SVN 与顶端的差异是一整块，删除留下的间隙在块中间，守卫放行，跟进（含自动跟进）把用户在 git 里删掉的行悄悄带回来 | 改成看块内与两头的全部间隙。先补单元测试 `a_deletion_inside_a_multi_line_svn_hunk_blocks` 与集成测试 `a_deleted_line_inside_a_colleague_change_of_both_neighbours_is_caught`，改前都失败（集成测试改前是 `Done`），改后通过 |
| 2 | 重要 | F2 ① 的用例只断言结果，档 1 能接住同样的形状：F2 ① 坏了也照样通过；`a_branch_left_behind…` 第二次跟进就是这样 | `svn_follow_hooks.rs` 与 `svn_follow.rs` 的 `done` 都断言 `two_end` 为空；要档 1 出手的那一个用例改用 `done_any`。两个文件全过，说明现有 F2 ① 用例确实由 F2 ① 处理 |
| 3 | 小 | memo 清理与多轮判定没有真实形状的用例（S1、S5 第一个被换的提交都在下标 0，只有一轮） | 补 `a_second_file_is_recognised_in_a_later_round_after_a_clean_prefix`：干净的提交在前（进 memo），A 第一轮认出、C 第二轮认出 |
| 4 | 小 | 性能：每个 blob 起一个 `cat-file blob`；每轮重算 `shared_with_others` | 不改。只在逐个重放已经冲突时才走，冲突文件通常个位数；记作后续优化 |

**计划的错误（我自己的）**：T2 里写「S7 靠改动块的起点正是这个间隙」只对单行块或纯插入成立，多行块就是第 1 条的漏洞。

修复后重跑：`cargo fmt --check`、`cargo clippy --all-targets` 干净；`cargo test --lib svn_follow_two_end` 10 过；
`svn_follow_two_end` 13 过；`svn_follow_hooks` 57 过；`svn_follow` 155 过。守卫改动不涉及前端与报告字段，前端与真实窗口没有重跑。

## 第二轮 review（2026-12-15，用户贴来的 review 意见）

| # | 级别 | 发现 | 处理 |
|---|---|---|---|
| 1 | 中 | 档 1 换掉 A、之后在 B 上冲突时，冲突框只列 B；手动跟进的 rebase 原样 pick，先在 A 上停住。冲突清单与手动跟进不一致（不丢数据） | 修。`manual_follow` 开始前用 `manual_two_end` 在对象层按 rebase 会用的规则（只有快照规则）重放一遍并做两端判定，认出的路径并进 `snapshot_todo` 造 C'。新用例 `manual_follow_stops_on_the_same_file_as_the_conflict_box` 改前 rebase 停在 A，改后停在 B |
| 2 | 低 | `line_checkable_blobs` 把文件的每个版本整个读进内存，重复 OID 也重复读，内存按「提交数 × 文件大小」涨 | 修。按 OID 去重，各版本合计超过 64 MB 不判（`TWO_END_MAX_TOTAL_BYTES`），照旧冲突；单元测试钉住门槛 |

- **偏离之前的决定**：第一轮定的是「手动跟进不接档 1」（设计 §7）。这条 review 说明不接会让冲突框和手动跟进对不上，
  用户在对话里同意修，设计改为 §4.4「手动跟进接档 1」，F2 ① 仍然不接（与改动前相同）。
- **为什么手动跟进只按快照规则判**：rebase 只会套快照规则（`snapshot_todo`），判定要在同一个基础上做，认出的才是
  rebase 真会撞上的。对象层跟进时 F2 ① 换掉、手动跟进里又冲突的文件，档 1 按内容判也可能认出来，算顺带的好处。
- **安全性**：`manual_two_end` 只读对象、用自己的 memo，不写磁盘、不动 ref；出错只记日志，退回只按快照规则，
  rebase 照旧在这些文件上停住，和改动前一样。

修复后重跑：`cargo fmt --check`、`cargo clippy --all-targets` 干净；`cargo test --lib` 277 过；`svn_follow_two_end` 14、
`svn_follow` 155、`svn_follow_hooks` 57、`svn_follow_snapshot` 12、`svn_follow_auto` 44、`svn_follow_resolve_with_disk` 10、
`svn_follow_squash_with_disk` 3、`svn_follow_manual_scan_budget` 1、`svn_backend` 37 及其余 `svn_follow_*` 全过。没动前端。

## 手动跟进接 F2 ①（2026-12-23）

- **现象**：A 在 git 里只提交了中间版，最终版从工作区直接用 TortoiseSVN 提交；B 与同事真冲突。冲突框只列 B，
  手动跟进的 rebase 却先停在 A。档 1 认不出 A（分支顶端是中间版，设计 §5 的 S4）。
- **做法**：弹冲突框时存下 F2 ① 的结论，手动跟进核对分支、HEAD、新基线都一致后沿用（设计 §4.4）。
- **为什么不重算**：jkk 失焦会换掉快照，回归用例在两步之间重写了一次快照来钉住这一点。
- **为什么是安全的**：换掉的正是对象层那次已经核对过（`supersede_safe`）的路径，Local-Only 提交照旧不参与；
  原提交仍在 reflog 里。清单对不上时等于没有这份清单，也就是改动之前的行为。
- **没做的**：「切换并手动跟进」没有先弹冲突框，没有清单可用；冲突框里没有另外列出会被换掉的 A。

独立 review（2026-12-24）发现两条，都已修，各有先失败的用例：

| # | 级别 | 发现 | 处理 |
|---|---|---|---|
| 1 | 重要 | 冲突之后的提交把目录换成同名文件时，`commit_without` 报错，手动跟进每次都起不来 | 换不成的提交原样重放并记日志（内容等于 SVN 版本时快照规则也会命中，改动前就有同样的报错，一起修）；后面的提交在同一路径上也不再换，免得丢掉它们的改动。`a_directory_turned_into_*_does_not_block_manual_follow` 两条 |
| 2 | 重要 | 关掉冲突框、失焦后再点「跟进」，重算出的空清单盖掉了好的那份 | 分支跟进入口先把对得上的清单并进 F2 ① 的结论再重放。`following_again_keeps_what_the_first_conflict_box_superseded` |

第二轮 review（2026-12-24，用户贴来的意见），两条都先复现再修：

| # | 级别 | 发现 | 处理 |
|---|---|---|---|
| 1 | 中低 | 原样重放的提交把继承来、自己没改过的路径也挡掉，后面的提交又停在那些文件上 | 只挡它真的改过的路径（`touched_paths`），算不出来时全挡。`a_commit_replayed_as_is_does_not_keep_paths_it_never_changed` |
| 2 | 低 | 清单只有一份，另一条分支弹冲突框会盖掉这条分支的 | 按分支名存；新基线变了就清掉其他分支的旧记录。`a_conflict_box_on_another_branch_keeps_this_branch_record` |

- **复现时看到的已有问题，没有改**：路径在基线里是目录、之后被换成同名文件时，对象层跟进自己就以
  `svn_follow_replay_failed` 拒绝，走不到冲突框。与手动跟进无关，另开处理。
