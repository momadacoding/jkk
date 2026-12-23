# 统一操作反馈 — 进度与决策

## 进度总账

| Task | 状态 | 产出 | 验证 |
|---|---|---|---|
| 0 反馈层 | 完成 | `store/feedbackStore.ts`、`components/FeedbackLayer.tsx`、`styles.css` 的 `.fb-*` | `feedbackStore.test.ts` 11 条、`FeedbackLayer.test.tsx` 9 条 |
| 1 体检基线框 | 完成 | `components/BaselineCheckDialog.tsx`、RepoTab `handleCheckBaseline` | `BaselineCheckDialog.test.tsx` 4 条；布局场景 2 个 |
| 2 git 操作返回成败 | 完成 | `gitOpRunner.ts`、RepoTab `runAndRefresh` / `runToolbar` | `gitOpRunner.test.ts` 新增 1 条 |
| 3 提交右键菜单 | 完成 | RepoTab `handleCommitAction` | jsdom 端到端（见下） |
| 4 侧栏与 stash 撤销 | 完成 | RepoTab `checkoutLocal` / `dropStash` / stash 应用、弹出 | jsdom 端到端 |
| 5 Rust stash_store | 完成 | `core/engine/stash.rs::store`、`Vcs::stash_store`、命令 `stash_store` | `tests/stash.rs` 新增 4 条，`svn_write_guard` 归为写方法 |
| 6 worktree 命名 | 完成 | `engine/worktreeName.ts`、RepoTab `createWorktree`、`WorktreeView.onCreate` 不再带名字 | `worktreeName.test.ts` 27 条 |
| 7 其余复制点与读状态 | 完成 | BranchView、FileHistoryView、LocalChangesView 的复制；钩子、拆分读状态进「进行中」 | `pnpm build` |
| 8 验证 | 完成 | | 见「验证」 |

## 决策

### 总体
- **偏离计划 / 环境**：会话没有 `EnterWorktree`。worktree 建在 `/home/user/jkk-ui-feedback`（不在仓库的 `.worktrees/` 下），因为只有这个目录能让会话的工作目录真正落在 worktree 里（AGENTS §4.1 的 MUST）；位置是 SHOULD，取舍记在这里。
- **原型对比（改之前实测）**：jsdom + 假后端，点完后屏幕上有什么——体检基线 0.2 秒 / 3 秒无变化，6 秒才弹结论（结论框还多一个没意义的 Cancel）；右键 Checkout 确认后框立刻关、3.7 秒内无变化；复制提交号无反馈；双击分支 3.8 秒内无变化；删 stash 不确认、无提示。

### Task 0
- **为什么失败不在反馈层报**：现有的错误出口（顶部红条、框内错误）都还在，反馈层再报一次就是同一个错误两遍。`track` 遇到异常只结束「进行中」、原样抛回；成功与否由 `ok` 回调看返回值决定。
- **scope（独立 review 第 2 条）**：所有标签都挂着、只是藏起来，状态却是全应用一份。不分仓库的话，A 标签的「体检基线」会出现在 B 标签的胶囊里，后台体检做完点「查看」会把框开在藏起来的 A 标签里——又是「点了没反应」。现在 job、提示、结局的勾都带仓库路径：胶囊只显示本标签的；别的标签的提示前面带仓库名，点它的动作先切过去。
- **计划没写的坑（独立 review 第 1 条）**：一件事结束时不分青红皂白地停掉上一件「已完成」的计时器，会让那个勾一直挂着。改成只有换上新的结局才停。
- **StrictMode（独立 review 第 3 条）**：后台体检做完的提示原来在 `setState` 的 updater 里发，开发模式会调两次、发两条。改成先从 ref 读「是不是放到后台了」，提示在 updater 外面发。

### Task 1
- **偏离原实现**：原来结论框是 `useConfirm` 拼的，「通过」时也有 Cancel 按钮，点哪个都一样。新框通过时只有「知道了」；撒谎时「先不管 / 重建基线」。结论文案仍只来自 `describeHealth`。
- 核对中按 Esc = 放到后台（关掉会让人以为取消了，其实还在跑）；`useFocusTrap` 管 Esc，符合 `dialogGuards`。
- 同一标签里核对还在跑时再点「体检基线」，只把框亮出来，不发第二次（原来可以并发好几次）。

### Task 2
- **为什么这么改是安全的**：`runGitOp` 只多了返回值，错误处理顺序不变；原有 5 条测试不改语义，只把「自己不抛」那条的期望从 `undefined` 改成 `false`。`Toolbar` 的 `onRun` 类型放宽到 `Promise<unknown>`，不改名。

### Task 3
- Checkout / Cherry Pick / Revert 的确认框走现成的 `action` + `busyLabel`：框留着、确认键转圈，做完再关。失败时 `runToolbar` 已经报到红条上，框照样关（与原来一致），只是不说「已完成」。
- **计划没写的坑（独立 review 第 4 条）**：`guardMerge` 的合并风险确认和这个确认框共用 `useConfirm` 的同一个框位，放进 `action` 里问会把转圈的框换掉。改成先问合并风险，再开确认框；`runToolbar` 加 `guarded` 参数跳过第二次问。顺序因此变成「合并风险 → 确认」，原来是「确认 → 合并风险」。

### Task 4 / 5
- **删 stash 不再静默**：原来 ✕ 不问就删、删完不说。选「直接删 + 撤销」而不是加确认框：删 stash 是常事，每次都问会练出不看就点确定的手。
- **为什么撤销是安全的**：`git stash drop` 只删 reflog 一行，提交还在对象库里；`git stash store -m <原说明> <oid>` 原样登记回来，内容不变（测试里 apply 出来核对过）。oid 只收 40 / 64 位十六进制，挡住以 `-` 开头被当成选项；普通提交不是 stash 的形状，git 自己拒绝（有测试）。SVN 混合仓库同步进行中拒绝（`assert_not_syncing`，与 `stash_drop` 同一道门）。
- 放回后是 `stash@{0}`，回不到原来的位置：stash 的序号就是 reflog 顺序，插不回中间。提示里说了「放回了列表最上面」。
- 撤销按钮 6 秒后随提示消失；之后要找回只能 `git fsck`（与原来一样）。

### Task 6
- 名字会成为 `.worktrees/<名字>` 目录和同名新分支，所以同时按 Windows 文件名和 git 分支名的规则校验；Windows 保留名（CON、NUL…）、与已有 worktree 或本地分支同名（不分大小写）都拦下（独立 review 第 5、6 条）。不合法时带着原因重新问，输入保留。
- `WorktreeView.onCreate` 不再带名字（独立 review 第 7 条：原来那个 `wt-<时间>` 被 RepoTab 忽略，两处默认名会悄悄分叉）。

### 验证
- `pnpm build` 通过；`pnpm test` 140 个文件 2681 条全过；`tsc -p tsconfig.layout.json` 通过。
- Rust（Linux 容器，先 apt 装了 Tauri 的 GTK/WebKit 开发库）：`cargo test --test stash --test svn_write_guard` 22 + 9 条全过；`cargo fmt --all --check` 通过；`cargo clippy -p app --lib --test stash --test svn_write_guard -D warnings`、`cargo clippy -p jkk-core --lib -D warnings` 通过。`--all-targets` 在 Linux 上卡在本分支没碰的 `svn_recheck_wcdb`、`external_launch` 和 `jkk-core` 测试里的 Windows 专用代码，master 上同样。
- 端到端（jsdom + 假后端，跑本分支的真实前端）：体检基线 0.2 秒就开框转圈、3 秒计到 2 秒、6.5 秒出结论；放到后台后做完给提示、点「查看」开框；右键 Checkout 确认后框留着转圈、做完提示；复制提交号、双击切分支、删 stash（含撤销）都有提示。未处理命令 0，错误 0。
- 当时没跑的 `pnpm test:layout`、`pnpm tauri dev` 真实窗口、Windows 全量 `cargo test`，2026-12-23 在 Windows 上补了，见「Windows 验证」。
- 独立 review 两轮：`/code-review high` 报 7 条（2 条重要、5 条小），全部已修并补测试；修完再跑 `/code-review medium` 报 10 条，处理见下。

### 第二轮 review
- **提示在弹框背后还能点（重要）**：`.fb-toasts` 压到遮罩（z-index 100）下面，框开着时看得见、点不着。
- **后台体检失败、人在别的标签（重要）**：失败时若框已放到后台，不自己弹框，给一条不自动消失的红色提示，带「查看」。
- **标签重新挂载后能再发一次体检（重要）**：组件状态丢了，改为再看一眼 store 里本仓库有没有在跑的「体检基线」。
- **路径写法不同（小）**：胶囊筛选、提示归属都改用 `samePath`，与 App 找标签一致。
- **提示的标签已经关了（小）**：点动作不执行，改说「那个仓库的标签已经关了」。
- **`@`、`HEAD` 当 worktree 名（小）**：拦下。
- **胶囊的读屏角色（小）**：按钮去掉 `role="status"`，外层挂 `aria-live`。
- **空说明（小，AGENTS §6.2）**：补测试时发现 **计划没写的坑**：说明为空的 stash 会让 `stash::list` 里 libgit2 的 `stash_foreach` 崩溃（Linux 实测 SIGSEGV）。`store` 收到空说明时换成固定的「jkk：撤销删除后放回」。这也意味着：用户在命令行 `git stash store -m ""` 放进去的 stash 会让 jkk 列 stash 时崩，那是 master 上就有的问题，本分支不修，单独记一条。
- **没改的两条**：(1) 提交右键菜单先问合并风险、再开确认框——review 认为顺序反了。放到确认框的 `action` 里问会把转圈的框换掉（第一轮第 4 条），放到确认之后再问就没有转圈的框了；两害取其轻，保留现在的顺序。失败时框照样关、错误在红条上，与原来一致。(2) stash 应用 / 弹出时，合并风险的问话期间胶囊已经在计时——要把 `guardMerge` 从 `runAndRefresh` 里拆出来，改动面大，影响只是多计几秒，不改。

### Windows 验证（2026-12-23）
- `pnpm test:layout`：329 条全过，含 `baseline-check-lying-long`、`baseline-check-failed-long`。
- `pnpm tauri dev` 真实窗口（临时 fixture 仓库、隔离的 identifier）：体检基线（前台、放到后台再「查看」、服务器不可达）、右键 Checkout、删 stash 再撤销（两条，oid 不变）、WORKTREES「+」（`a/b`、`CON`、已有分支名都拦下）都正常。
- Rust 全量：142 个测试程序，2971 条通过、5 条忽略、1 条失败：`svn_group_commit_probe::step3_info_and_status_in_a_mixed_working_copy`。它按 `Code/A.cs` 查找，而 Windows 的 svn 输出 `Code\A.cs`，与本分支无关（`2026-12-22-gpui-commit-detail-decisions.md` 记过同一条），没有混在这里修。
- **真实窗口里发现的缺陷，已修**：没连上服务器时结论框说「基线未经体检」，工具栏胶囊却闪绿勾「✓ 体检完成」——`handleCheckBaseline` 不看结论一律报完成。改成由 `healthDoneText` 决定，只有体检通过才闪；没核对成、基线与服务器不符时不闪，由结论框或右下角提示来说。`svnInit.test.ts` 补了 3 条；真实窗口复验了通过、不可达、不可达且放到后台三种，「与服务器不符」只有单元测试。

### 第三轮 review（2026-12-23，`/code-review medium`，报 6 条，全部已修）
- **删 stash 可能删错一条（重要）**：`stash_drop` 只认序号，界面列表过期时（连点两次 ✕、外部刚压了一条）删掉的是另一条，「撤销」放回的却是界面上那条，真正丢的没人提起。命令加必填参数 `oid`：位置上不是它就拒绝（`stash_changed`）。选必填而不是可选：参数名写错时可选会静默变成不核对。核对与删除之间还有一次 git 调用的缝，删完按 git 报出的 OID 再认一次，删错了放回（做法与 `svn_sync_stash::drop_wip_seen` 一致；这个竞态没有单独造测试）。前端在删除进行中不发第二次，被拒绝后重读列表。
- **「撤销」失败后没有退路（重要）**：oid 只记在那条提示里，点了就关。改为 `store/stashUndo.ts`：失败给一条不自动消失、带「重试」的提示；动作标 `standalone`，标签关了也能放回。**偏离规则 3**（失败沿用原出口）：这里失败在提示里报、不进顶部红条，因为标签可能已经关了，红条没人看得到。
- **标签关掉重开后「查看」打不开框（重要）**：体检状态从 `RepoTab` 的 state 挪到 `store/baselineCheckStore.ts`，按仓库路径存。标签卸载时当作放到后台。
- **旧的体检提示点了没反应、或打开别的结论（重要）**：再体检一次、关掉结论框时，上一条提示作废。
- **要紧的提示被普通提示挤掉（重要）**：超过 `MAX_TOASTS` 时只挤普通提示，报错的、带动作的留着。取舍：全是要紧的时会超过 4 条。
- **最后一个标签关了之后「查看」没反应（重要）**：没有当前标签也算「别处」，照样说「标签已经关了」。
- **验证**：`pnpm build`；`pnpm test` 142 个文件 2696 条全过；`cargo fmt --all --check`、`cargo clippy --workspace --all-targets` 无告警；Rust 全量 2972 条通过、5 条忽略、1 条失败（仍是上面那条 `step3_info_and_status_in_a_mixed_working_copy`）；布局 329 条全过；真实窗口验了连点两次 ✕、关标签后撤销、关标签重开后「查看」、没有标签时「查看」。
- **计划没写的坑**：编译过 Rust 之后 `pnpm test:layout` 首个场景会超时、`pnpm tauri dev` 白屏一两分钟，因为 vite 监视 `src-tauri/target`（2.4 万个文件，首个模块 97 秒未返回；排除后 2.9 秒）。上面的布局结果是用排除了该目录的临时 vite 配置跑的。`vite.config.ts` 没在本分支改，另开 PR。
