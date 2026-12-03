# SVN 混合仓库：在应用里追加扩展名

日期 2026-12-03。决策日志：[2026-12-03-svn-append-extensions-decisions.md](2026-12-03-svn-append-extensions-decisions.md)。

## 1. 问题

白名单目录里扩展名不在清单的文件（`.md`、`.meta`、`.json`……）jkk 完全看不见：建库时生成的
`.git/info/exclude` 先排除整个目录、再只放回清单里的扩展名，而应用里没有任何修改清单的入口
（`svn_exclude.rs` 的 `GENERATED_HEADER` 注释）。2026-12-02 实测一个真实仓库里有 51 个这种
SVN 有改动、jkk 却不显示的条目。

只把它们「显示出来」治标不治本：看得见也管不了，还得回 TortoiseSVN。这里做的是根本解法——
让用户在应用里把扩展名追加进清单，之后这些文件和 `.cs` 一样走分支、stash、交付。

## 2. 目标与非目标

- 目标：SVN 菜单里「纳入更多扩展名…」，输入若干扩展名，先看预览（会纳入多少文件、哪些本地改过、
  哪些会显示成新文件），确认后一次完成，本地改过的文件出现在「本地改动」里。
- 非目标：删除扩展名、修改白名单目录、切换「尊重 .gitignore」、追加 `*`。删除要把已跟踪文件从基线
  和所有分支里摘掉，牵扯历史提交和 stash，代价大于收益。

## 3. 为什么不能只改配置

判 W-file 的口径只有一个 `WScope`（配置），而 exclude 决定 git 看得见什么、基线决定 git 记着什么。
三者任一不同步，纳入集合核对就报 `include_set_mismatch`，跟进、更新、交付都会停住；更糟的是
exclude 改了而基线没跟上时，新纳入的文件在 git 里是未跟踪的，工具栏 Stash（`-u`）会把它们收走。
所以「写配置 → 重新生成 exclude → 重建基线」必须放在同一次持锁操作里，失败一起还原。

## 4. 流程

### 4.1 预览（只读、不拿锁）`svn_extensions_preview(path, extensions)`

1. 规范化输入：去空白；拒绝空列表、`*`、过不了 `validate_new_extensions` 的、和已有扩展名重复的
   （按 ASCII 大小写不敏感比，Windows 上 `.MD` 与 `.md` 是同一批文件）。
2. 磁盘上白名单里匹配新扩展名的文件数（`expected_set`）。
3. 对白名单跑一次 `svn status --xml --no-ignore --ignore-externals`（现跑，不进扫描缓存），按新扩展名
   筛出：本地已修改（M / 属性改动）、已 `svn add`、未纳入 SVN（unversioned / ignored，目录条目按其下
   匹配文件计数）、**挡住追加的**（deleted、missing、replaced、conflicted、obstructed、incomplete、树冲突）。
4. 返回 `{ added, files, modified[], svnAdded[], unversioned, blocking[] }`（列表截断到 200 条，另给总数）。

### 4.2 执行 `svn_append_extensions(path, extensions)`

后端持 `hold_for_baseline_move` 的锁：

1. 再做一遍 4.1 的规范化与预览；`blocking` 非空就拒绝。
2. `check_sync`：判定必须是 `InSync`，且当前分支不落后基线。否则拒绝，说明先「跟进」。
3. 记下 `mygitclient.json` 与 `info/exclude` 的原始字节，各写一份备份 `*.jkk-append.bak`。
4. 写配置：只改 `extensions` 一个键（照 `set_svn_user` 的写法），其余字段原样保留。
5. 写 exclude：`generate_exclude(whitelist, 新清单)`，文件头换成新文字（新旧两种文件头都认作我们写的）。
6. `rebuild_baseline`：录新基线。本地改过的新纳入文件按 SVN BASE 内容录（`TakeBase`），已 `svn add`
   的不进基线（`Drop`）。磁盘不动、HEAD 不动。
7. 失败：把两个文件的原始字节写回，删备份；写回也失败时错误里写明备份位置和恢复步骤。
8. 成功：删备份，返回新扩展名清单与 `RebuildReport`。

前端接着调现成的「跟进」流程（`svnSyncFlow.handleFollow`）：分支在对象层重放到新基线，索引换成新树，
不写工作区。本地改过的新纳入文件变成「未暂存的修改」，已 `svn add` 的变成未跟踪的新文件。跟进的冲突、
报告、落后分支提示全部复用现有界面。

## 5. Task

| Task | 内容 | 验证 |
|---|---|---|
| 1 | exclude 文件头：新文字 + `LEGACY_HEADERS`，`write_exclude` 认两种 | `tests/svn_exclude.rs` |
| 2 | `svn_config::set_extensions`：只改一个键、保留未知字段、临时文件 + rename | `tests/svn_config.rs` |
| 3 | `engine/svn_extend.rs`：规范化、预览、执行与还原 | `tests/svn_extend.rs`（fixture） |
| 4 | 命令 `svn_extensions_preview` / `svn_append_extensions`，注册，序列化字段名断言 | `cargo test` |
| 5 | 前端：store、`src/engine/svnExtensions.ts`、`SvnExtensionsDialog.tsx`、SVN 菜单项、RepoTab 编排、布局场景 | `pnpm build`、`pnpm test`、`pnpm test:layout` |
| 6 | 文档：spec 的 exclude 说明、README（如涉及） | 人工 |
| 7 | 独立 review、`pnpm tauri dev` + fixture E2E、Draft PR | — |

## 6. 测试（Rust fixture：白名单 `Code/`、扩展名 `.cs`，追加 `.md`）

1. `Code/a.md` 本地改过、`Code/b.md` 干净、`Code/c.md` 已 `svn add`、`Code/d.md` 未纳入 SVN：预览计数正确；
   执行后 `svn/base` 含 a.md（BASE 内容）与 b.md，不含 c.md、d.md；a.md 磁盘字节不变；配置只多了 `.md`，
   未知字段保留；exclude 等于 `generate_exclude` 的输出；没有备份文件残留，没有 `exclude.bak`。
2. 跟进之后 HEAD 含 a.md、b.md；`git status` 里 a.md 是修改、c.md / d.md 是未跟踪。
3. 有 `svn rm` 的 `.md`：预览列为 blocking，执行拒绝，什么都没写。
4. 注入重建失败（不尊重模式下一个 `.gitignore` 挡住 `*.md` → `include_set_mismatch`）：配置、exclude
   与操作前逐字节相同，`svn/base` 没动。
5. 判定不是 InSync（同事提交了新内容）或分支落后基线：拒绝，什么都没写。
6. 输入校验：空列表、`*`、已存在（含大小写不同）、全角字符：拒绝。
7. 旧文件头的 exclude：被当成我们写的，不产生 `exclude.bak`。
