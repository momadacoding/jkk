# 手动体检逐文件核对本地改过的文件：决策日志

对应第 78 号 issue 第 3 条。没有单独的计划文件，本日志即实现记录。

## 进度总账

| Task | 状态 | 产出 | 验证 |
|---|---|---|---|
| 1. 失败测试 | ✅ | `src-tauri/tests/svn_health_manual_dirty.rs` | 改实现前 3 条失败、1 条（护栏）通过 |
| 2. 后端核对 | ✅ | `src-tauri/src/engine/svn_dirty_verify.rs`；`svn_init::check_current_baseline` 接入；`run_parallel` / `fetch_workers` 改 `pub(crate)` | 新测试全过；变异验证见下 |
| 3. 前端文案 | ✅ | `src/engine/svnInit.ts` 的 `describeHealth`；`tests/vitest/svnInit.test.ts` | `pnpm build`、`pnpm test` 通过 |
| 4. 独立 review | ✅ | 1 高 3 中 5 低，处理结果见「review 发现」 | — |
| 5. review 修复 | ✅ | 按属性判断不一致、撒谎前重读状态、不写对象库、`svn_xml::parse_prop_names`、`svn_baseline::hash_blob_dry`；新增 4 条测试 | 见「验证」 |

## 决策条目

### 计划的错误（issue 正文写错的地方）

- issue 说剩下的顾虑是「网络往返开销」。**实际没有网络往返**：核对用的是 `svn cat -r BASE`，读本地 pristine（`svn_pristine.rs` 的注释有 2026-09-16 断网实测）。issue 沿用的是 2026-09-21 决策日志 Task 3 里「改用服务器侧 `svn cat @rev`」那个备选方案的代价。
- issue 说「Phase 2a 已经把 EOL 定案落地，可以重新评估」，暗示 EOL 问题已解决。**只解决了 git 那一侧**（`* -text` 让 git 不再转换）；svn 那一侧 `svn cat` 仍然输出翻译过的字节，见下「计划没写的坑」第一条。

### 偏离 issue 的写法

- 核对只放在**手动体检**（`check_current_baseline`），不放进 `check_baseline` 本身。初始化、重建、S7 这些调用点用的是 `ExplainedOrigin::JustRecorded`，那批 blob 几毫秒前刚由同一条路径写进去，再核对一遍只是重复。

### 计划没写的坑

- **svn 说干净的文件，磁盘字节不一定等于 `svn cat`**（独立 review H1，评审者在 svn 1.14 上实测，本 PR 测试复现）。svn 判干净比的是规范化后的内容：
  - `svn:eol-style=native` 的文件被编辑器存成 LF，svn 仍说干净，`svn cat -r BASE` 给 CRLF；
  - `svn:keywords` 的文件磁盘上是没展开的 `$Id$`，svn 仍说干净，`svn cat` 给展开后的。
  
  干净时 `git add` 录下的是磁盘原字节，之后用户一改这个文件，第一版实现就把正确的基线判成撒谎。`docs/superpowers/specs/2026-11-25-svn-baseline-mismatch-design.md` 第 121、163 行早把这类状态列为已知。修法：blob 对不上时读这个文件在 BASE 上的属性（`svn proplist -r BASE`，只在对不上时问）。设了 eol-style 就两边归一成 LF 再比；设了 keywords 或 special 报未覆盖；属性读不到也报未覆盖；都没设才判撒谎。
- **第一版对 EOL 的推理是错的**。第一版日志写「EOL 那条顾虑在混合仓库里已经不存在」，只看了 git 一侧。变异验证（把带 `--path` 的 `hash_blob` 换成直接 hash 原始字节）三种行尾形态照过，这个观察本身成立：`* -text` 下 git 不做转换。但它说明不了 svn 一侧，测试名「every line ending shape」也说过头了，已改成 `locally_edited_files_whose_recorded_bytes_match_svn_cat_are_verified`。真正有风险的形态由新增的两条测试覆盖。
- **BASE revision 必须等于基线记账**：只对一个文件跑过 `svn update` 时，pristine 是更新后的内容。测试 `a_file_whose_base_moved_past_the_baseline_stays_disclosed` 钉住；变异验证（条件改成恒真）它会变红。
- **前端文案原来说「磁盘内容与服务器一致」**：核对过的脏文件不再出现在 `unverified` 里，可它们的磁盘内容是用户改的。改成「基线内容与服务器上该 revision 一致」。剩下的文件说「基线在这些文件上对不对仍然未知」，原因只举例。第一版写的「它们不影响上面的结论」说过头（review M2），已删。

### 哪些文件仍然报未覆盖

结论不会比改动前更乐观：

| 情形 | 为什么不核对 |
|---|---|
| `added` / 未版本控制（Fix 是 Drop） | 服务器上没有，没有可比的东西 |
| BASE revision ≠ 基线记账 | 见上 |
| `replaced` | 不带历史的替换，pristine 是哪一版说不清 |
| 复制来的（`copied`） | `svn cat -r BASE` 取到的是复制源的内容 |
| 墓碑里的路径 | 基线树里本来就没有 |
| blob 对不上、设了 `svn:keywords` / `svn:special`，或属性读不到 | 说不清是关键字展开还是内容不同 |
| 基线树里是符号链接等非普通文件 | 录制与 pristine 的对应关系说不清 |
| `cat` / `hash-object` / `cat-file` 失败 | 说不清，照旧报未覆盖，不让整次体检失败 |
| 基线树里没有、但有只差大小写的同名文件 | Windows 上 svn 与 git 可能记下不同写法 |
| 判成撒谎后重读状态，revision 或 item 变了 | 读状态与读 pristine 之间有人跑过 update（review M3） |

### 为什么这么改是安全的

- **全程只读**：`svn cat`、`svn proplist`、`git ls-tree`、`git cat-file` 都只读；算 blob 用新加的 `hash_blob_dry`（不带 `-w`），不往对象库写东西。真实 index、HEAD、工作区都不碰。
- **判撒谎的条件很窄**：BASE 与记账一致、pristine 取得到、基线树里是普通文件、blob 不同、svn 没有翻译这个文件的字节（或翻译的只是行尾且归一后仍不同）、重读状态没变；或者基线树里根本没有这个文件且没有只差大小写的同名文件。
- **候选为空时一个进程都不起**：干净工作副本、只有新文件的工作副本，体检耗时与原来相同。属性只在对不上时才问。
- **不带 pathspec**：基线 blob 用 `ls-tree -r -z <tree>` 整棵列出，避开 glob 语义与空 pathspec（AGENTS.md §6.2）。

## review 发现

| 编号 | 级别 | 内容 | 处理 |
|---|---|---|---|
| H1 | 高 | eol-style / keywords 让干净文件的磁盘字节 ≠ `svn cat`，正确基线被判撒谎 | 已修，见「计划没写的坑」；新增 `a_native_eol_file_recorded_with_lf_on_disk_is_not_accused_after_an_edit`、`a_native_eol_file_with_wrong_content_is_still_caught`、`a_keyword_file_recorded_unexpanded_is_not_accused_after_an_edit`，前两条修复前失败 |
| M1 | 中 | 行尾测试名说过头、日志 EOL 推理错 | 测试改名、注释与日志改写 |
| M2 | 中 | 文案「不影响结论」说过头，原因列举不全 | 已改，vitest 加断言 |
| M3 | 中 | 读状态与读 pristine 之间的外部 update 会造成误报 | 判撒谎的重读一次 `svn status`，变了就降为未覆盖。**没有测试**：竞态在 fixture 里造不稳定 |
| L1 | 低 | 符号链接条目会被判撒谎 | 收进所有 blob 条目，非普通文件报未覆盖 |
| L2 | 低 | 大小写兜底只认 ASCII | 改用 `to_lowercase` |
| L3 | 低 | 体检往对象库写 loose object | 新增 `hash_blob_dry` |
| L4 | 低 | 「基线树里没有」分支无测试 | 新增 `a_locally_changed_file_missing_from_the_baseline_tree_is_caught`。大小写兜底、`conflicted`、取数失败三个分支仍没有测试 |
| L5 | 低 | 日志缺「计划的错误」一类、缺误报风险评估 | 已补 |

## 遗留

- 墓碑路径、`replaced`、复制来的、设了 `svn:keywords` 且对不上的文件仍然报未覆盖。要核对得拿服务器侧内容或自己做关键字归一，这次没做。
- M3 的重读、大小写兜底、`conflicted` 与取数失败分支没有测试覆盖。
- 没在 `pnpm tauri dev` 真实窗口里点过「体检基线」：命令签名与返回结构都没变，文案是纯函数，由 vitest 覆盖。
