# 白名单里有嵌套 git 仓库时的录基线与预检

> 现场：2026-12-11 用户机器上一个混合仓库，自动跟进连续失败，手动跟进连撞 20 轮冲突。
> 本文的路径、文件名一律是占位：`Tools/Nested` 是受 SVN 管、同时自己也是 git 仓库的目录，
> `Tools/Nested-*` 是它的 git worktree（SVN 不管）。

## 1. 问题

### 1.1 git 对带 `.git` 的目录的处理

git 遍历工作区时，遇到「索引里没有它下面的条目、里面又有 `.git`（目录或文件）」的目录，不进去收文件，
只在目录的位置记一条子模块指针（mode `160000`）。嵌套仓库一个提交都没有时，`git add -A` 直接失败：
`error: 'X/' does not have a commit checked out`（git 2.51 实测）。

录基线、更新 / 交付预检、手动体检都在临时索引上 `git add -A` 或 `git ls-files -o`，所以都会撞上。

### 1.2 现场的失败链

1. 从旧基线起步录：19 个 SVN 不管的 worktree 各被记成一条指针，纳入集合核对报「不该被跟踪、实际跟踪了」。
2. 退回空索引重录（`svn_follow.rs` 的 `record_from_old_base`）：空索引里 `Tools/Nested` 下没有条目，
   整个目录也被记成一条指针。
3. 把本地改过的 `Tools/Nested/x.py` 换回服务器内容时撞上这条指针，整批拒绝（`svn_baseline.rs` 的
   `displaced_entry`），提示「一个是文件、一个是目录」，说法不准。

### 1.3 现有代码为什么没挡住

- 展开 SVN 报 `?` / `I` 的目录时（`svn_dirty.rs` 的 `expand_dir`），里面的文件都判成剔除；但目录那一条
  没有扩展名，被 `explained_paths` 滤掉，没人去摘那条指针。
- 纳入集合的期望清单（`svn_include_check.rs` 的 `walk`）会走进嵌套仓库，git 却不进去，两边对不上。

## 2. 目标与非目标

- 目标：白名单里出现嵌套仓库或 worktree 时，录基线、更新 / 交付预检、手动体检得到的文件集合与「没有 `.git`」时相同。
- 非目标：不读 `svn:ignore`；不改白名单 / 扩展名的配置方式；手动跟进的冲突（修法 C）另开 PR，见第 6 节。

## 3. 两类目录怎么认

都从已有的 `svn status --no-ignore -v` 结果（`read_dirty`）里认，不另外遍历磁盘：

| 类别 | 判据 | 处理 |
|---|---|---|
| SVN 不管的目录 | `item` 是 `unversioned` / `ignored`、磁盘上是目录、名字不是 `.git` | A′：`git add` 时整个排除 |
| SVN 管的嵌套仓库 | 名字是 `.git` 的条目（`?` / `I`），取它的父目录；父目录是仓库根时跳过 | B：起步前放一条占位条目 |

SVN 管的目录里的 `.git` 在 `svn status` 里列成 `?`（svn 1.14 实测），所以第二类不需要额外遍历。
SVN 不管的目录里的 `.git` 不会单列（svn 不进 `?` 目录），归第一类管。

## 4. 修法 A′：排除 SVN 不管的目录

`git add -A` 时给每个这类目录加 `:(exclude,literal)<目录>`，git 根本不进去。

- 结果不变：这些目录里的文件录完之后本来就要全部剔除（`Fix::Drop`）。
- 更快：不再扫这些目录。
- 嵌套仓库没有提交时也不再报错。
- 目录多时命令行可能超过 Windows 约 32K 字符的上限，所以 pathspec 一律从 stdin 传
  （`--pathspec-from-file=- --pathspec-file-nul`）。`--pathspec-from-file` 不能与命令行上的 pathspec 并用，
  白名单的 pathspec 也一起走 stdin。
- git 自己忽略的目录（`.gitignore` 命中它或它的祖先）不排除：排除一个被忽略的目录时，`git add` 会报
  `The following paths are ignored…` 并以 1 退出（git 2.51 实测）；git 本来就不进被忽略的目录，不排除结果不变。
  哪些被忽略由一次 `git check-ignore --stdin` 给出（`svn_gitignore::query_verdicts`）。
- `git ls-files` 没有 `--pathspec-from-file`：预检拿到 `ls-files -o` 的输出后，把落在这些目录里的条目滤掉
  （没提交的嵌套仓库在输出里只多一条 `目录/`，不会失败）。

## 5. 修法 B：给 SVN 管的嵌套仓库放占位条目

git 只要在索引里看到某目录下已有条目，就会走进带 `.git` 的目录收文件。所以起步前在临时索引里给每个
这类目录放一条**磁盘上不存在**的占位条目（`<目录>/.jkk-nested-seed`，空 blob）：

- `git add -A` 先遍历未跟踪文件（此时目录算已跟踪，会进去，新文件也收），再更新已跟踪条目：占位条目在磁盘上
  不存在，被当成删除摘掉。录完之后索引里没有它。git 2.51 实测。
- `git ls-files -o` 同理会列出里面的文件；占位条目本身是已跟踪的，不出现在输出里。
- 不从基线取条目：建库时还没有基线，基线里也可能还没有这个目录；占位条目对所有入口都一样。
- 占位名在磁盘上恰好存在时换一个后缀，保证它会被摘掉；录完再无条件摘一次兜底。

覆盖的入口：跟进退回空索引重录、建库、重建基线（录制共用 `record_server_index_timed`）；更新 / 交付预检
（共用 `dry_run_include_set_titled`）；手动体检（`svn_check_index::record_disk_tree`，含它的缓存路径）。

## 6. 修法 C（PR2，本文只记方向）

0.10.8 的 `whole_paths`（`svn_follow.rs`）已经在「分支顶端 = 新基线」时整条换。现场是 0.10.6，
且 work 上只有落后的中间版本、磁盘才等于 SVN。修法 C 把这条判据放宽到「跟进前磁盘 = 新基线」。
代价：一个提交的改动在磁盘上被（未提交地）改回、恰好等于 SVN 时，它会从 work 的历史里消失（磁盘不丢，reflog 有）。

## 7. 交付前的「未提交改动」不算未跟踪的嵌套仓库

交付前检查与交付途中的核对都用 `git_dirty`（`git status --porcelain --untracked-files=all`）。SVN 不管的
嵌套仓库在里面是一条 `?? X/`，被当成「还没提交的改动」，白名单里有一个 worktree，交付就永远过不去。
现场报告漏了这一处：它被手加的 exclude 规则挡住了，删掉那两行之后会出现。

`--untracked-files=all` 下只有嵌套仓库会以带尾斜杠的目录出现，这一类不再计入。它们在 git 里提交不了，
交付也不碰它们；受 SVN 管的嵌套仓库在 git 里有条目，里面的改动照常按文件列出。

## 8. 兜底

`displaced_entry` 撞上的若是子模块指针，提示改成点名「嵌套的 git 仓库」，不再说「一个是文件、一个是目录」。

## 9. 仍然认不出的形态

`.git` 本身被提交进了 SVN：`svn status` 不报它，两类都认不出，照旧被预检以「嵌套的 git 仓库」拦下。
`tests/svn_init.rs` 里原来用「SVN 不管的无提交嵌套仓库」制造预检失败的三条用例改用这一形态。

## 10. 不采用的方案

| 方案 | 原因 |
|---|---|
| 录完后剔掉与 SVN 目录同位置的指针 | 嵌套仓库在 `?` 目录深处时指针不在同一位置；没提交的嵌套仓库 `git add -A` 直接失败，走不到剔除；预检和体检也会看到指针 |
| 把 `svn:ignore` 同步成 exclude | 失败时根本没有 ignore 可同步；会挡掉被强制加进 SVN 的文件；exclude 只在建库和「纳入更多扩展名」时生成 |
| 遇到 `.git` 直接报「不支持」 | 这类目录会一直是 git 仓库，等于这个仓库永远不能用更新、交付 |
| 从基线取条目给 B 用 | 建库时没有基线；基线里没有该目录时还要另一条路，占位条目对所有入口相同 |

## 11. 测试

集成测试放 `src-tauri/tests/svn_nested_git.rs`，用 `common/svn_fixtures.rs` 的 svn fixture。
场景：SVN 管的嵌套仓库（有提交，含新文件）；它的 worktree（`.git` 是文件，SVN 不管）；SVN 不管、没有提交的嵌套仓库；
嵌套仓库在 `?` 目录深处；SVN 不管的目录多到 pathspec 超过命令行上限。断言：建库、跟进（含退回空索引）、
更新 / 交付预检、重建、手动体检都通过；基线里没有 `160000` 条目，嵌套仓库里受 SVN 管的文件都在。
