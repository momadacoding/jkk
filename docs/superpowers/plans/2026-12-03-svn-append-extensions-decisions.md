# 2026-12-03-svn-append-extensions 实现日志

计划：[2026-12-03-svn-append-extensions.md](2026-12-03-svn-append-extensions.md)。

## 进度总账

| Task | 状态 | 产出文件 | 验证 |
|---|---|---|---|
| 0 准备 | 完成 | 本文件、计划 | worktree `worktree-svn-append-extensions`，基点 `8c99d14` |
| 1 exclude 文件头 | 完成 | `svn_exclude.rs`（`GENERATED_HEADER` 新文字、`LEGACY_HEADERS`）、`tests/svn_exclude.rs` 2 处 | `--test svn_exclude` 36 个全过 |
| 2 set_extensions | 完成 | `svn_config.rs`（`set_extensions`、抽出 `edit_keys`，`replace_file` 改 `pub(crate)`）、`tests/svn_config.rs` 2 个 | `--test svn_config` 32 个全过 |
| 3 svn_extend 引擎 | 完成 | `engine/svn_extend.rs`、`engine/mod.rs`、`tests/svn_extend.rs` 8 个 | 8 个全过；变异检查：去掉还原、去掉阻断各让对应用例失败（2 个 FAILED），改回后全过 |
| 4 命令 | 完成 | `commands/svn.rs`（`svn_extensions_preview`、`svn_append_extensions`）、`lib.rs` 注册、`tests/svn_extend.rs` +2 | `--test svn_extend` 10 个、`--test commands_are_async` 全过 |
| 5 前端 | 完成 | `src/engine/svnExtensions.ts`、`SvnExtensionsDialog.tsx`、`Toolbar.tsx` 菜单项、`RepoTab.tsx` 接线、`repoStore.ts`；`tests/vitest/` 3 个文件、`tests/layout/` 2 个场景 | `pnpm build`、`pnpm test` 全过；`pnpm test:layout` 254 过 |
| 6 文档 | 完成 | 主 spec §6.3 补「什么时候重新生成 exclude」 | — |
| 7 review / E2E / PR | 完成 | 见下文 Task 7 | 独立 review 无高危；4 条中等全修，见「Task 7 独立 review」 |

## 方案取舍（动手前）

- **做「追加扩展名」，不做「只显示」。** 2026-12-03 用户看过两方案报告后要求「从根本上解决问题」。
  只显示的方案（报告里的方案一）不做；报告中「交付会漏掉 `.cs.meta`」一条，用户说明目前没在用交付，
  不单独修，追加 `.cs.meta` 这类多段后缀本身就能根治它（`validate_new_extensions` 放行多段后缀）。
- **跟进放在前端、不放进后端命令。** 跟进（`follow_carrying`）自己拿同步锁，后端无法在同一把锁里接着做；
  而跟进的冲突框、报告框、落后分支提示都在前端流程里。后端只做「配置 + exclude + 重建」这段必须原子的部分，
  前端成功后立刻调现成的 `handleFollow`。两步之间的状态是「分支落后基线」，横幅本来就有「跟进」按钮兜底。
- **预览不预演 `.gitignore`。** 报告建议用探针目录预演新规则。重建自带的纳入集合预检
  （`dry_run_before_add`）会在动指针之前拦下，错误按规则分组、写明是哪个 `.gitignore` 第几行；失败时配置与
  exclude 逐字节还原。再写一套预演是第二个会分叉的事实源。
- **不允许追加 `*`。** 白名单目录里会一下纳入全部美术资源、二进制文件，不是这个入口该做的事。
- **本地删除 / 缺失 / 替换 / 冲突的新纳入文件挡住追加。** 删除了的文件会按 BASE 录进基线，而 HEAD 与磁盘都没有，
  跟进会报 `stale_disk` 要求手动跟进，手动跟进的 rebase 会把文件写回磁盘，等于撤销用户的 `svn rm`。
  先让用户在 TortoiseSVN 里提交或还原。
- **exclude 直接按新配置重新生成，不核对旧内容。** 文件头写明「请勿手工编辑」；按旧配置比对会把老版本
  生成器写的格式（比如后来才加的 `.svn/` 末行）误判成手工改动，挡住正常仓库。

## Task 1 exclude 文件头

### 计划没写的坑

- **旧文件头有两版，都发布过。** 计划只写了「新旧两种文件头都认」。`git log -S` 查到最早一版
  「由 mygitclient 自动生成，请勿手工编辑——改动会在下次打开仓库时被覆盖。」在 ca304d6（2026-09-14）
  写入，`git tag --contains` 显示 v0.10.0 起的正式版都带着它；第二版是 #93（2026-10-30）。两条都进
  `LEGACY_HEADERS`。原注释说「不需要兼容旧文字：`write_exclude` 只在刚 `git init` 的仓库上跑」，这个前提
  被本功能打破，注释已改。

### 为什么这么改是安全的

- 认旧文件头只影响「要不要先备份成 `exclude.bak`」。认错的最坏结果是少一份备份，而 exclude 的内容本来就
  由配置完全决定、可以重新生成。

## Task 2 set_extensions

### 偏离计划

- `set_svn_user` 的「读 JSON → 改键 → 临时文件 + rename」抽成 `edit_keys`，两处共用。`set_svn_user`
  行为不变（原有并发用例照过）。
- `set_extensions` 写之前过 `validate`（不是 `validate_new_extensions`）：清单是整个写回的，旧版本留下的
  坏扩展名过不了后者，会让老仓库永远追加不了。新追加的几项由 `svn_extend` 单独过 `validate_new_extensions`。

## Task 3 svn_extend 引擎

### 偏离计划

- **TDD 的顺序。** 测试与实现在同一轮写完，第一次运行就全过，没有看到红。用变异检查补：把阻断条件改成
  永不成立、把还原改成什么都不写，`a_locally_deleted_file_of_the_new_extension_blocks_the_append` 与
  `a_failed_rebuild_puts_config_and_exclude_back_byte_for_byte` 都失败；改回后全过。
- **已被现有扩展名覆盖的也拒绝。** 计划只写了「已存在（含大小写不同）」。W-file 按后缀、不分大小写判
  （`svn_scope::path_is_w`），清单里有 `.md` 时追加 `.x.md` 什么都不多收，却会白白重建一次基线。
- **留下的备份挡住下一次追加**（`svn_extensions_backup_exists`）。计划只写了「写回失败时给出备份位置」。
  上一次还原失败时备份里才是原件，再来一次会用现状把它们盖掉。
- 预览的计数：磁盘遍历（`expected_set`）只按新扩展名走，再去掉原来就算 W-file 的（单文件白名单条目不过
  扩展名过滤，两边都会收），再按「尊重 .gitignore」去掉被挡住的。`svn status` 不进 SVN 的目录只报一条，
  按其下新纳入的磁盘文件计数。

### 计划没写的坑

- **`check_sync` 里 `head_behind_base` 在刚建库之后就能造出来**：直接 `rebuild_baseline` 一次，HEAD 不动、
  基线前进。用例 `a_branch_behind_the_baseline_is_refused_until_followed` 就这么造。
- **`ExternallyAdvanced` 不能靠同事提交造**：wc1 没 update 时节点 revision 不变，判定仍是 InSync。用例里在
  wc1 直接 `svn commit` 一个 `.cs`（相当于自己用 TortoiseSVN 提交）。

### 已知限制

- 整个**目录**在 SVN 里 missing（磁盘上被删、没 `svn rm`）时，`svn status` 只报目录一条，不报其下的文件，
  它不带新扩展名，不会被列为阻断。其中 BASE 里的新扩展名文件会按 BASE 录进基线，跟进时报「磁盘是旧内容」
  要求手动跟进，手动跟进会把它们写回磁盘。现有「跟进」对任何 missing 目录本来就是这个行为，不是本功能新造的。

### 为什么这么改是安全的

- 三样东西（配置、exclude、基线）只在持锁的 `append_extensions` 里一起换；重建失败时指针没动（R4 以旧 OID 为
  条件更新），配置与 exclude 按读进内存的原始字节写回（临时文件 + rename），用例逐字节比对。
- 不写工作区、不动 HEAD 与索引。本地改过的新纳入文件按 SVN BASE 录（`Fix::TakeBase`），磁盘字节不变（用例断言）。
- 拒绝的情形都在写任何文件之前判完，用例对每一种都断言配置、exclude、`svn/base` 不变。

## Task 5 前端

### 偏离计划

- **多了一个只读命令 `svn_extensions`**（计划 §4 只列了预览与执行）。框一打开就要显示「现在的清单」，预览要等用户
  输入；从 `svn_sync_status` 之类的现有结果里拿不到扩展名。后来它还承担了「打开时收拾上一次没收尾的纳入」，
  见 Task 7 第 M3 条。
- **`ExtensionsPreview` 多了 `current`**（计划 §4.1 没有）：预览时刻的清单，框里据此写「会纳入扩展名为 X 的」。
- **菜单项的置灰条件跟着 `svnBlockedReason`**（同步进行中、未收尾等），与「更新」「交付」同一口径，title 写原因。
- **纳入进行中框关不掉**（起初允许关）：见 Task 7 第 M2 条。

### 计划没写的坑

- `useState` 起初放在了 `RepoTab` 里提前 `return` 之后，违反 hook 规则（只在加载态与就绪态切换时炸）。挪到组件前部
  与其他弹框状态放在一起。
- 布局测试要求点主按钮后最后一个 `.dlg-warning` 在视口里：阻断说明原本排在几百行文件清单之后，挪到清单前面。
  这也是对的顺序——那是用户先要去处理的。
- 「不在 SVN 里」一行起初写「加进 svn:ignore 就不会显示」，不对：git 不认 svn:ignore。改成直说。

## Task 7 真实窗口 E2E（2026-12-04）

做法：scratchpad 里建临时 SVN fixture（`Code/A.cs`、`a.md`、`b.md`、`e.md`，白名单外 `Art/x.psd`），`pnpm tauri dev
--config` 用独立 identifier `com.momadacoding.jkk.e2eext`，核对进程是 worktree 的 `src-tauri\target\debug\app.exe`；CDP 调
`svn_init_hybrid` 建库（`Code/` + `.cs`），改 `a.md`、`svn add c.md`、新建 `d.md`，Playwright `connectOverCDP` 驱动窗口。

| 情况 | 结果 |
|---|---|
| 纳入前 | `git status` 为空：三个 `.md` 改动 jkk 都看不见（复现原问题） |
| IPC 反例 | `svn_extensions_preview` 传 `exts` → `missing required key extensions`；正确参数名返回预览 |
| 菜单 → 框 | 「SVN ▾ → 纳入更多扩展名…」打开，显示「现在的清单：.cs」；输入 `md`（没写句点）点预览：会纳入 5 个、本地改过 1 个（a.md）、已 svn add 1 个（c.md）、不在 SVN 里 1 个 |
| 点「纳入」 | 框关掉，跟进报告「跟进完成，跟进了 3 个文件」（a.md、b.md、e.md），「工作区里的文件没有改动」 |
| 之后 | `git status`：` M Code/a.md`、`?? Code/c.md`、`?? Code/d.md`；`HEAD:Code/a.md` 是服务器内容 `a1`，磁盘仍是 `a1 local edit`；界面「Local Changes (3)」；配置 `.cs,.md`；exclude 第一行是新文件头 |

- **两轮 review 修完后重走（2026-12-04）**：同样的 fixture 与 identifier、核对 `app.exe` 路径。先造中断现场（写两份备份、
  配置加上 `.md`），重开窗口（reload）后备份没了、配置逐字节回到原样——同步状态检查收拾掉了。随后菜单 → 预览 → 纳入，
  结果与上表相同（跟进 3 个文件，` M Code/a.md`、`?? c.md`、`?? d.md`），新措辞显示正确、中文之间没有多余空格。
- **E2E 发现并已修**：框里两段长说明在 JSX 里折行，中文之间多出一个空格（「跟进移动不了的 其他」）。改成字符串拼接。
- **观察，未改**：跟进报告把新纳入的 3 个文件列为「跟进的文件」，作者、revision 取自 SVN（r1、最后提交人）。说法准确（它们确实是这次进基线的），
  只是看起来像 SVN 上有新提交。报告框是现有组件，不为这一处加特例。

## Task 7 独立 review（opus 子 agent，2026-12-04）

结论：无高危。逐条处理：

| 条目 | 处理 |
|---|---|
| M1 HEAD 游离、在 `svn/base` 上、分叉点不是基线时照样纳入，随后跟进拒绝 | **修**。写任何东西之前过跟进同一套前提（`attached_branch` + `branch_baseline`，改为 `pub(crate)` 复用），报 `svn_extensions_needs_branch`。用例 2 个，修之前两个都是「纳入成功」（红），修之后过 |
| M2 纳入进行中关掉框，失败的错误没处显示 | **修**。纳入进行中「取消」置灰、Esc 不关；预览中照关。组件用例 1 个（先红后绿） |
| M3 重建中途进程退出留下备份，下次只是拒绝，提示也不对 | **修**。改为自动收拾 `settle_interrupted`：按基线里有没有「只归新扩展名管」的文件判断那次成没成，成了只删备份，没成把原件写回。打开框（`svn_extensions`，有备份时才拿锁）与执行纳入时各收拾一次；认不出备份时原样留着、报错说明手工收拾。纳入集合不一致的报告在有备份时加一句指向这个框。用例 5 个 |
| M4 纳入与跟进之间新纳入的文件是未跟踪的，跟进失败时 Stash `-u` 会收走 | **记录，不另加拦截**。M1 修完后跟进拒绝的结构性原因没有了，剩下的是跟进中途失败（取消 merge driver 确认、`index.lock`、磁盘旧内容）。这时横幅有「跟进」，状态与原有「重建基线之后还没跟进」相同，不是本功能新造的；给 Stash 加按 `headBehindBase` 的拦截影响面更大，另开题 |
| P1 决策日志没跟上 | **修**。本文件进度总账与 Task 5 节 |
| L1 `write_exclude` 直接 rename，Windows 上会撞占用 | **修**。改用带退避的 `replace_file` |
| L2 `write_exclude` 遇到认不出的文件头留下 `exclude.bak`，还原时不删 | 不改。只在 exclude 不是我们写的时候出现，留着是用户原件的备份，删了反而丢东西 |
| L3 读清单失败时框一直「读取中…」 | **修**。显示原因、预览置灰。组件用例 1 个（先红后绿） |
| L4 测试空白 | 补：后缀已被覆盖（`.x.cs`、`.X.CS`）、不进 SVN 的目录按其下文件计数。尊重 `.gitignore` 模式与单文件白名单条目的预览计数没补：两者走的是 `expected_set` / `WScope` 的现有路径，已有各自的用例 |
| L5 措辞：「按服务器上的内容」实为工作副本检出的版本；阻断原因说得不对 | **修**。框与后端错误同步改 |

### 为什么自动收拾是安全的

- 只碰配置与 exclude 两个文件，基线与工作区不动。判断依据是基线树（R4 以旧 OID 为条件发布、是最后一步）：
  基线里有新扩展名才有的文件 ⇔ 那次的指针已经发布。
- 写回与删备份都可以重复：中途再失败，下次打开照样走同一判断。
- 那次成了但新扩展名一个文件都没收进来时，会被判成没成、退回原配置。此时基线里本来就没有这类文件，
  退回后三者仍一致，只是要再纳入一次。
- 认不出备份（不是 JSON、没有 `extensions`）时不替人做主，原样留着。
- `the_mismatch_report_points_at_an_interrupted_append` 是先写实现后写的用例，没有看到红。

## Task 7 第二轮独立 review（只看第一轮修复的增量，2026-12-04）

结论：无高危。逐个中断点核对了「成没成」的判断，全部正确。

| 条目 | 处理 |
|---|---|
| M-A 最常见的中断（重建中途关窗口）配置与 exclude 彼此一致，纳入集合核对不报错，第一轮加的提示根本不出现 | **修**。`svn_sync_status` 开头发现备份就尽力收拾：拿锁失败（纳入正在跑）或收拾失败只记日志，不让同步状态失败。打开仓库、刷新都会走到。原来的提示用例名字改成它真正覆盖的「配置换了、exclude 没换」。新用例：`the_sync_status_check_settles_...`（先红后绿） |
| M-B 备份与写回没有 `sync_all`，断电后可能把空的 exclude 备份抄回去，丢掉 `.svn/` | **修**。`put_atomically` 加 `sync_all`；备份也走它（临时文件 + 落盘 + rename），落盘之后才动原件。写回 exclude 前先看备份像不像完整的（文件头是我们的、无 NUL、以换行结尾），不像就按旧清单重新生成。认不出配置备份时的提示不再说「备份是原件」。新用例：全零的 exclude 备份（先红后绿） |
| 低 1 跟进的另两道前提（没做完的 merge 等、索引锁）没查 | **修**。`check_git_idle` + `require_index_free`（改为 `pub(crate)`），报 `svn_extensions_git_busy`。用例（先红后绿） |
| 低 2 写回整份旧配置会抹掉期间存的 SVN 用户名 | **修**。`restore_config`：除 `extensions` 外的键没变就逐字节写回，变了就只改 `extensions`。`restore_after` 与收拾共用。用例（先红后绿） |
| 低 3 只剩配置备份时会盖掉已经写回的 exclude | **修**。只有 exclude 已经是新规则时才重新生成 |
| 低 4 收拾时的 IO 错误原样抛给用户 | **修**。包一层「收拾上一次没收尾的纳入时出错」 |
| 低 5 纳入进行中还能改输入，预览随之作废 | **修**。纳入进行中输入框禁用。组件用例加断言（先红后绿） |
| 低 6 测试空白 | 补：删备份删到一半、写回写到一半、没有 exclude 备份时重新生成（这 3 个补的是已有行为，第一次就过）。`svn_follow_branch_unrelated` 那条拒绝路径直接复用跟进的函数，跟进那边已有用例，这里没补 |

## Task 4 命令

### 为什么这么改是安全的

- 执行命令走 `hold_for_baseline_move`：先判混合仓库（不会在普通目录里凭空建 `.git`，有用例），再查未收尾的
  journal、拿同步锁，与「重建基线」同一道。预览拿 `background_read`，同步进行中不发 `svn status`。
