# 按组提交到 SVN（PR2：L1 + L2）实现日志

计划：`docs/superpowers/plans/2026-12-20-svn-group-commit-pr2.md`。按 AGENTS.md §2.1：进度总账每完成一个 Task 立即更新；
决策条目按 Task 分节，每节覆盖「偏离计划 / 计划的错误 / 计划没写的坑 / 为什么这么改是安全的」四类。

## 进度总账

| Task | 状态 | 产出文件 | 验证 |
|---|---|---|---|
| 0 实测与依赖接入 | 完成（Windows 部分待用户机器） | `src-tauri/core/Cargo.toml`、`src-tauri/Cargo.lock`、`src-tauri/tests/svn_group_deps_probe.rs`、`svn_group_parse.rs` 里的探针单测 | Linux：探针 5 + 11 条通过 |
| 1 读版本与解析的公共部分 | 完成 | `src-tauri/core/src/engine/svn_group_parse.rs`、`src-tauri/tests/svn_group_parse.rs` | `cargo test --test svn_group_parse` 4 条通过 |
| 2 L1 tree-sitter | 完成 | `svn_group_syntax.rs`、`svn_group_commit.rs`（`Blocker::SyntaxError`、接入）、`tests/svn_group_syntax.rs`、`tests/svn_group_commit_checks.rs` | 纯函数 7 条、fixture 用例 17（Lua、C#、HEAD 已坏、整组能解析）通过 |
| 3 L1 LuaJIT 与路径设置 | 完成 | `svn_group_luajit.rs`、`svn_config.rs`（`luajit`、`set_luajit`）、`commands/svn_sync.rs`、`lib.rs`、`tests/svn_group_luajit.rs` | 9 条 + LuaJIT 裁决的 fixture 1 条通过；`commands_are_async` 通过 |
| 4 L2 名字依赖 | 完成 | `svn_group_names.rs`、`svn_group_commit.rs`（新字段、接入）、`tests/svn_group_names.rs`、`tests/svn_group_commit_checks.rs` | 纯函数 7 条、fixture 用例 18 的六种情形与白名单外不算通过 |
| 5 提交前核对警告 | 完成 | `svn_group_commit.rs`（`acknowledged`、`verify_expect`）、`tests/svn_group_commit_checks.rs` | 4 条通过；PR1 的三个测试文件 80 条照旧通过 |
| 6 前端 | 完成 | `src/engine/svnGroupCommit.ts`、`src/store/repoStore.ts`、`src/components/GroupCommitDialog.tsx`、`svnGroupCommitFlow.ts`、`RepoTab.tsx`、`src/styles.css`、`tests/layout/{scenarios.ts,harness.tsx}`、三个 vitest 文件 | `pnpm build` 通过；`pnpm test` 2644 条通过；`pnpm test:layout` 329 条通过（Linux 上的有头 Edge，见下） |
| 7 收尾 | 完成（Windows 实机待用户） | `tests/svn_group_checks_perf.rs`、`README.md`、`THIRD_PARTY_NOTICES.md`、本文件 | 两侧全量见下；Windows 上的 MSVC 编译与 `pnpm tauri dev` 待用户机器 |

## 写计划时（2026-12-20）

在 scratch 目录（不在仓库里）跑的实测，结论已写进计划的「已实测的事实」表。Task 0 要在仓库里把它们固化成测试。

- crate：tree-sitter 0.27.3、tree-sitter-lua 0.5.0、tree-sitter-c-sharp 0.25.0，Linux 上一起编过，ABI 都是 15。Windows MSVC 没测。
- tree-sitter 的错误位置：Lua 少 `end` 时 MISSING 节点在文件末尾或下一条语句，父节点起始行才是没闭合的块；C# 少 `}` 只有一个整文件范围的 ERROR。
  所以计划不承诺 C# 括号问题的精确行号。
- tree-sitter-lua 按 Lua 5.4 解析，放行 `//`、`<const>`；LuaJIT 2.1 两者都报错。LuaJIT 放行 BOM 与首行 `#!`。
- `git grep -o -w -F` 多 `-e` 一次查完，输出带匹配到的名字；没匹配退出码 1。
- 计划写完后 master 合进了 #254：引擎搬到 `src-tauri/core`（crate jkk-core）。计划里的引擎路径与加依赖的 `Cargo.toml` 已改成 core 下的。

### 偏离 spec（计划阶段就定下的，review 时逐条核对）

| 偏离 | 原因 |
|---|---|
| LuaJIT 不从 PATH 自动找（spec §6 写「默认从 PATH 找」） | L1 是硬阻断；项目不是 LuaJIT 时，PATH 上的 luajit 会把 5.3+ 写法判成错误，误拦 |
| N_U 用「T 与 HEAD 不同的文件」代替「U 改过的每个文件」 | 两者等价（HEAD = T + U），不用逐个提交列文件；仅本地的提交也自然算进 U |
| C# 也抽引用（spec 只写了 C# 定义） | S 的 C# 调 U 新加的 C# 方法是同一类依赖；与 N_U 取交集后噪音很小 |
| Lua 文件顶层 `local x = …` 算定义 | 同文件里 U 加的顶层 local 被 S 用到，拆开后变成未定义的全局 |
| L1 只报每个文件前 3 个错误 | 后面的多是同一处错误的连锁反应 |

## 接手（2026-12-22）

原会话在 Task 0 之前停在 5 小时额度上，改由另一个会话从最新 `master`（a874811，含 #253、#254、#257、#258、#260）开分支
`feat/svn-group-commit-pr2` 接着做。环境：Linux 容器，git 2.43、svn 1.14、LuaJIT 2.1（apt 装的）、Rust 1.99.1。

- 会话级切入：这个 agent 没有 `EnterWorktree`，每次命令的工作目录都会被重置回启动目录，没有办法把会话本身放进 worktree。
  所以每条命令都显式 `cd` 到 `.worktrees/svn-group-commit-pr2` 再跑，主工作区一行没动（AGENTS.md §4.1 的「切入」做不到，如实记下）。
- master 在这个容器里的基线（改动之前跑的，用来比较）：`tests/svn_recheck_wcdb.rs` 在 Linux 上编不过（用到只在 Windows
  编译的 fixture），排除；其余有 64 条集成测试 + 5 条 jkk-core 单测失败（root 身份、Windows 专属用例、git 2.43），
  jkk-core 的 `line_session_*` 两条挂住不返回，跑时 `--skip line_session`。按组提交的三个测试文件（80 条）全过。
  之后每次全量都与这份清单比，只看新增的失败。

## Task 0 实测与依赖接入

- 新增进 `Cargo.lock` 的包与计划预期一致：tree-sitter 0.27.3、tree-sitter-language 0.1.9、streaming-iterator、
  tree-sitter-lua 0.5.0、tree-sitter-c-sharp 0.25.0（regex 已在树里）。
- **偏离计划**：tree-sitter 的形状探针放在 `jkk-core` 的 `svn_group_parse` 单元测试里，不在 `src-tauri/tests/svn_group_deps_probe.rs`。
  那边要直接用 tree-sitter 的类型（`Node`）就得给 app 也加这三个依赖，否则是 ghost dependency（AGENTS.md §7.1）。
  探针文件里留 LuaJIT、`git grep`、`git log -S` 三类。
- **实测（固化在探针里）**：
  - Lua 少 `end`：MISSING `end` 在下一条语句（例子里第 9 行），父节点 `function_declaration` 起始行 2，与计划一致。
  - Lua `while … do` 没闭合：没有 MISSING，是一个从第 1 行到文件末尾的 ERROR（与 C# 少 `}` 同形）。计划只说了 C#，Lua 也会这样，
    文案走「第 a–b 行之间括号或块不配对」。
  - LuaJIT：`'end' expected (to close 'function' at line 2) near '<eof>'`；`//`、`<const>` 报 `unexpected symbol`；BOM、`#!`、GBK 字节、空文件、
    只有注释都放行；`os.exit(7)`、`io.open` 不执行（退出码 0、目录里没有新文件）。`luajit -v` 的版本行在 **stdout**。
  - `git grep -z -o`：每个匹配 `<tree>:<path>\0<名字>\n`（`-z` 只把路径后面的冒号换成 NUL，tree 后面的冒号还在）；
    `-w` 不匹配 `ShowAll`；同一行两次出两条；没匹配退出 1、无输出。
  - **计划没写的坑**：pathspec `*.cs` 大小写敏感，`D.CS` 匹配不上；而 `lang_of` 是大小写不敏感的。用 `:(icase)*.lua`、`:(icase)*.cs`。
  - `git log -S` 只认出现次数变了的提交（加名字的那个），之后在同一行改别处的提交不算；`-G` 两个都算。L2 用 `-S`。
- **Windows 待用户机器**（Task 7 收尾时补）：MSVC 编三个 crate、`pnpm tauri dev` 冷编译多出的时间、Windows 上 LuaJIT stderr 的编码。
- **计划没写的坑**：加 crate 之后 `THIRD_PARTY_NOTICES.md` 要用 `node scripts/gen-notices.mjs` 重新生成，release 的预检查它。放在 Task 7 一起做。
- **为什么安全**：只加依赖，探针只读（临时目录里的 git 仓库与 LuaJIT 子进程）。

## Task 1 读版本与解析的公共部分

- **偏离计划**：函数是 `pub` 而不是 `pub(crate)`：集成测试在 `src-tauri/tests/`，跨 crate 看不见 `pub(crate)`（AGENTS.md §7.3）。
- `read_blobs` 复用 `svn_follow_disk::parse_batch` 与 `run_git_stdin_bytes`，没有另写 `cat-file --batch` 的解析；oid 去重后只读一次。
- `blobs_in_tree` 复用 PR1 的 `svn_group_commit::blobs_at`（`--literal-pathspecs ls-tree -z`），外面套 `cmdline_batches` 分批：
  L2 要对「T 与 HEAD 不同的所有文件」取 blob，可能上千个，`blobs_at` 本身不分批。空路径不起进程（空 pathspec 等于全部）。
- **为什么安全**：只读；`--literal-pathspecs` 下 `[x].cs` 按字面匹配（有用例）。

## Task 2 L1 tree-sitter

- **计划的错误**：块在**文件末尾**没闭合时（`if a then\n  b()\n` 到文件结束），tree-sitter 给的不是 MISSING `end`，而是一个大范围的
  ERROR；只有后面还有语句时才是 MISSING。所以「第 a–b 行之间括号或块不配对」这条文案 Lua 也会用到，不只是 C#。用例按实测改。
- **计划没写的坑**：ERROR 节点的结束位置常常落在下一行行首（换行符算进去了），按 `end_position().row + 1` 会多算一行；结束列为 0 时取上一行。
- 报错只取先序遍历的前 3 个 ERROR / MISSING，**不进入 ERROR 节点内部**：里面的 MISSING 是同一处错误。
- **偏离计划**：`SyntaxReport` 多一个 `checked`（查过的文件数），预览多一个 `syntaxChecked`：前端要写「✓ 语法：N 个文件都能解析」。
- **偏离计划**：`check_syntax` 之外导出纯函数 `check_contents(files, older, luajit)`，`older` 是按下标读 HEAD 与 BASE 的闭包。
  「T 没错就不读 HEAD 与 BASE」的计数探针数的是这个闭包被调用的次数（读不到就解析不了）。
- 接入位置：`preview_inner` 在白名单判断之后、`if !blockers.is_empty() { return }`（结构上提交不了就不问 SVN）之前。
  计划写「`NoChanges` / `Unsupported` 判断之后、基线核对之前」，这里与之一致；有别的阻断时 L1 / L2 照查，一次说全。
  只查 F 里**在白名单内**的 `.lua` / `.cs`：白名单外的已经被 `OutsideWhitelist` 拦了。
- HEAD 或 BASE「查不了」（超过 4 MiB）按「原本就坏」算、不拦：方向是少拦。
- **为什么安全**：只读（`cat-file --batch`、`ls-tree`），fixture 用例核对了预检前后 `git status`、HEAD、SVN HEAD revision、journal 都没变。
  只拦「T 坏、HEAD 与 BASE 都好」：HEAD 已坏的用例不拦（Review Focus 1）。PR1 的 fixture 里 `Code/A.cs` 的内容是数字行，
  C# 解析不了，但 HEAD 同样解析不了，所以 PR1 的 80 条用例照旧通过，正好是「项目里原本就解析不了的文件不拦」的现场。

## Task 3 L1 LuaJIT 与路径设置

- 进程：`proc::hidden_command`、`proc::end_with_app`；超时照 `svn_cli::wait_svn_deadline`：stdout / stderr 各一个读线程，
  stdin 另开线程写（不然内容大于管道缓冲区、LuaJIT 先报错退出时会卡住），主线程 `try_wait` 轮询。每个文件 10 秒，`-v` 5 秒。
- **偏离计划**：LuaJIT 失败一次之后，这次预检里后面的 Lua 文件不再试 LuaJIT（直接 tree-sitter），「没有检查」只写一条。
  路径指向一个会挂住的程序时，不会每个文件各等 10 秒。
- LuaJIT 说 T 有错时，HEAD 与 BASE 也用 LuaJIT 判（同一把尺子）；中途 LuaJIT 失败就退回 tree-sitter。
- stderr 解析：`<chunk>:<行>: <消息>`；`'X' expected (to close 'Y' at line N)` 译成「第 N 行的 Y 没有对应的 X」，行号取 N；
  其余写成「第 L 行：<原话>」。看不懂的输出当作 LuaJIT 出问题（`Err`），不拦。
- `set_luajit` 走 `edit_keys`，只动 `luajit` 一个键（与 `set_svn_user` 同理）；校验不过时配置文件字节不变（用例逐个比）。
  `git`、不存在的文件、会挂住的脚本、输出 `Lua 5.4.6` 的冒牌货都拒绝。
- 命令 `svn_set_luajit(path, luajit)` 不包 `with_watch_suspended`：照 `svn_set_user`，只改 `.git/mygitclient.json`。
- **为什么安全**：内容只从 stdin 进、只 `loadstring` 不调用，用例里 `os.exit(7)`、`io.open(...)` 都没有执行（退出码 0、临时目录与
  当前目录都没有新文件）。路径不当位置参数传。只在用户配了路径时才起 LuaJIT。
- Windows 上 LuaJIT stderr 的代码页：按 UTF-8 lossy 读；路径里有中文时 chunk 名可能对不上 → 解析失败 → 退回 tree-sitter（不拦）。待用户机器实测。

## Task 4 L2 名字依赖

- 实现与计划的算法一致（N_U 用「T 与 HEAD 不同的文件」，见上面「偏离 spec」表）。补充：
  - `git diff-tree` 列出的 U 文件也要过白名单（`WScope::filter`），白名单外的文件不提供名字。
  - grep 用 `:(icase)*.lua`、`:(icase)*.cs`（Task 0 的坑）；结果再按白名单与 `lang_of` 过滤，白名单外的同名不算「别处有」（有用例）。
  - BASE 上只对 F 的文件 grep 一次，pathspec 用 `:(literal)`。
  - grep 输出按字节顺序解析：`<tree>:` 前缀 → 到 NUL 是路径 → 到 `\n` 是名字。路径里有 `:` 也不会切错（有用例）。
- **偏离计划**：Lua 的「文件顶层」判断是「父节点是 chunk」，`local x = function() local y end` 的 `y`、`if` 里的 `local` 都不算；
  抽左侧名字时不进入 `expression_list` / `block` / `function_definition`。
- **偏离计划**：`NamesInput.inside` 是白名单过滤的闭包（`&dyn Fn(&[String]) -> Result<BTreeSet<String>>`），
  不在 L2 里自己读配置：预检已经建好了 `WScope`，测试也能传「全部在内」。
- **计划没写的坑**：`grep -o` 也数注释和字符串里的同名（它不懂语法）。这只会让 `elsewhere` 偏大、把警告降成提示，
  与「低置信」的语义一致；反方向（漏数）不会发生。300 个名字的分批用例里，基线的注释正是用来造「别处有」的。
- 定义它的提交：`git log --format=%H%x00%s -S<名字> 基线..HEAD -- :(literal)<文件>`，取最新的、不在 S 里的。查不到给 None。
- 候选为空时不跑 grep（多数预检的情形）。grep 失败（退出码不是 0 / 1）写「没有检查」，不报错、不拦。
- **为什么安全**：只读；L2 不拦，只影响要不要勾选。

## Task 5 提交前核对警告

- 与计划一致：`GroupCommitExpect.acknowledged`（`#[serde(default)]`，PR1 的前端不传也能反序列化，有用例）；`verify_expect` 在原有核对之后，
  G0 重算出的每条警告的 `key()`（`名字 + \0 + used_in`）都要在里面，否则 `svn_group_needs_reconfirm`。
- 错误文案列出没确认的名字与文件，前端照 PR1 的处理回到确认视图重新预检。
- **为什么安全**：拒绝发生在 G0（锁内、journal 之前），用例核对了磁盘、分支、SVN revision、journal 都没变。不信前端传来的「已勾选」，
  只认逐条的键（Review Focus 3）。

## Task 6 前端

- 与计划一致：类型逐字对应后端；`warningKey`、`describeSyntaxIssue`、`describeDependency`、`canSubmit`；`svnSetLuajit` 的参数名 `luajit`
  与后端 `svn_set_luajit(path, luajit)` 对齐（AGENTS.md §7.3，Tauri 命令签名的实机验证见 Task 7）。
- **偏离计划**：另加 `describeHint`（提示一行要多写「别处另有 N 处同名」）与 `syntaxOkText`（「✓ 语法：N 个文件都能解析（…）」）。
  `commitBlockedReason`、`expectFromPreview` 加一个可选参数 `acknowledged`（默认 false），PR1 的调用不变。
- **偏离计划**：「选择…」用 `@tauri-apps/plugin-dialog` 的 `open`，但不在 `svnGroupCommitFlow` 里直接调：流程是不依赖 Tauri 的纯模块（有 node 环境的测试），
  所以 `pickFile` 从 `RepoTab` 注入，`GroupCommitRequest` 多 `setLuajit` / `pickLuajit` 两个字段。`dialog:allow-open` 已在 capabilities 里。
- **计划没写的坑**：保存 LuaJIT 成功后要重新预检，而预检期间「检查」区整个收起（`preview` 置空），设置行的状态（展开、路径、版本行、错误）放在行里会丢。
  组件测试抓到了：状态提到框里（`luajitEdit`），行只负责显示。
- 勾选「我确认没有依赖」每次重新预检都清空（警告可能变了）；提交时把**当前全部**警告的键交上去，后端逐条核对。
- 语法阻断复用 PR1 的阻断清单：清单下面列的是「文件 第几行 …（LuaJIT / tree-sitter）」而不是文件名，同样先列 8 条、其余折起。
- 布局：新增两个超长场景 `group-commit-checks-long`（20 条语法问题、30 条警告、200 条提示点开、5 条没检查、超长路径与名字）、
  `group-commit-luajit-long`（30 条警告、超长 LuaJIT 路径、设置行点开）。后端在语法有错时不查名字，前一个场景两样同时铺满只为量最坏的长度。
- **验证环境**：`pnpm test:layout` 在 Linux 容器里跑的是 Linux 版 Microsoft Edge（`playwright install msedge`），有头窗口开在 `xvfb-run` 的虚拟显示上，
  不是 headless。与 Windows 上的 Edge / WebView2 字体、滚动条可能不同，Windows 上再跑一次为准。另截了两张新场景的图人工看过：
  警告、勾选框、提示、没检查、LuaJIT 设置行都在右栏里滚得到，按钮条与说明不被挤走。

## Task 7 收尾

- **性能**（`cargo test --test svn_group_checks_perf -- --ignored --nocapture`，6000 个 `.lua`、F = 20、U = 30、20 条警告，Linux 容器，**debug 构建**）：
  L1 约 0.09 秒；L2 约 2.6 秒，其中整棵 T 上的一条 `git grep` 约 0.34 秒；合计约 2.7 秒，在计划的 3 秒预算内。
  L2 的大头是给 20 条警告各跑一次 `git log -S` 找「是谁加的」（逐个名字，`-S` 只收一个字符串）。实际预检多半 0–3 条警告，这部分随之缩小。
  release 构建：L1 约 0.09 秒，L2 约 2.2 秒（一条 `git grep` 约 0.43 秒），合计约 2.3 秒；时间都花在起 git 进程上，不在解析。
  在预算内，算法没有改。
- 两侧全量（Linux 容器）：
  - 前端：`pnpm build` 通过；`pnpm test` 136 个文件 2644 条通过；`pnpm test:layout` 329 条通过。
  - Rust：`cargo fmt --check` 通过；`cargo clippy`（排除 Linux 上编不过的 `svn_recheck_wcdb`）只剩 master 原有的 Linux 告警
    （`git_remote.rs`、`external_launch.rs`、`svn_sync_check.rs` 里只在 Windows 用到的测试函数）；`cargo test` 与 master 基线比：
    没有新增失败。全量第一遍抓到 `no_console_window::every_output_goes_through_the_timed_wrapper`（LuaJIT 的 `spawn()` 没走 `ProcTimer`），
    已改：`run_deadline` 用 `ProcTimer` 从 spawn 计到 wait，并登记进 `SPAWN_ALLOWED`。
- `THIRD_PARTY_NOTICES.md` 用 `node scripts/gen-notices.mjs` 重新生成（按 `x86_64-pc-windows-msvc` 过滤），257 → 262 个组件，多出的正是这 5 个 crate。
- README「SVN 按组提交」补了三档结果、怎么设置 LuaJIT、为什么不用 PATH 上的 luajit、已知会漏的情况。
- **待用户机器（Windows）**：MSVC 编三个 crate；`pnpm tauri dev` 里 `svn_set_luajit` 的参数真的通、选文件框、在临时 fixture 混合仓库上走用例 17、18；
  冷编译多出的时间；Windows 上 LuaJIT stderr 的编码；`pnpm test:layout` 在 Windows Edge 上再跑一次。

## Task 7 独立 review（`/code-review high`，2026-12-22）

在实现会话里发起，reviewer 是另起的 agent，读的是 PR #261 的 diff。8 条（2 条重要、6 条小），全部已修并补了回归测试；
前三条 reviewer 用真 git / 真 LuaJIT 复现过，修之前跑过对应的新用例，确认它们会红。

| # | 级别 | 问题 | 处理 |
|---|---|---|---|
| 1 | 重要 | 用户 git 配了 `grep.lineNumber` / `grep.column` / `color.grep` 时 `git grep -z -o` 的输出多出字段，所有候选都数成 0 处，提示全变成警告 | grep 加 `--no-line-number --no-column --no-color`；用例 `the_users_grep_config_does_not_turn_hints_into_warnings` |
| 2 | 重要 | 路径超过约 59 字节时 LuaJIT 把 chunk 名截断，报错对不上，整次预检退回 tree-sitter；Windows 上 `os.getenv` 按 ANSI 代码页给出中文路径同样对不上 | chunk 名固定为 `jkk`，路径由调用方记；用例 `a_long_path_keeps_its_issue`（路径含中文） |
| 3 | 小 | 树里有二进制的 `.lua` / `.cs` 且含候选名字时，`git grep` 打 `Binary file … matches`，解析失败，整层没查 | 加 `-I`；用例 `a_binary_lua_file_does_not_switch_the_check_off` |
| 4 | 小 | 用户环境有 `LUA_INIT` 时 LuaJIT 每次检查都执行它，违背「不执行」 | 加 `-E`；用例 `lua_init_is_not_run` |
| 5 | 小 | 组里有 Lua 也有 C#、配了 LuaJIT 时，通过那一行写「（LuaJIT）」，C# 其实是 tree-sitter 查的 | 前端 `syntaxOkText` 在有 `.cs` 时写「LuaJIT / tree-sitter」；vitest 补一条 |
| 6 | 小 | 语法问题的说法可能重复（同一行两处 ERROR），React key 撞车 | key 带上位置 |
| 7 | 小 | `set_luajit` 收裸名字（每次去 PATH 上找，与「不用 PATH 上的 luajit」矛盾）与相对路径（按 jkk 启动目录解析） | 只收已存在文件的绝对路径；`set_luajit_refuses_…` 补两例 |
| 8 | 小 | 白名单过滤失败时 L2 返回 `Err`，预检与锁内重算整个失败，而 L2 本该只提醒 | 改成写「没有检查」并返回已查到的；用例 `a_failing_whitelist_lookup_is_unchecked_not_an_error` |

- **偏离计划**（由第 7 条引出）：计划写「有效路径保存」，没限定绝对路径。现在只收绝对路径，界面上「选择…」给的就是绝对路径。
- 是否满足 AGENTS.md §4.1「独立于实现者」：review 由实现会话发起、另一个 agent 执行，请合并前的 reviewer 判断。

## Windows 实机验证（2026-12-22）

在 Windows 11 上补上面「待用户机器」的各项，用提交 e705344：

- MSVC 编三个 tree-sitter crate 通过；全部测试冷编译 4 分 10 秒（`-j 4`，机器上同时有别的编译）。没有量 master，「多出的时间」仍不知道。
- `cargo test` 全量：149 个测试程序，3028 条通过、1 条失败、6 条忽略。失败的是 `svn_group_commit_probe` 的
  `step3_info_and_status_in_a_mixed_working_copy`：Windows 的 svn XML 写 `Code\A.cs`，断言找 `Code/A.cs`。本 PR 没改这个文件，这里不修。
- `pnpm test:layout` 在 Windows Edge 上 329 条通过。
- `pnpm tauri dev` + 临时 fixture 混合仓库：用例 17、18、勾选后提交、提交后自动跟进都对；`svn_set_luajit` 参数对得上，
  四种坏路径都拒绝且配置不变；选文件框能弹出、能取消。
- 性能（debug 构建）：L1 约 0.17 秒，L2 约 2.74 秒，合计约 2.9 秒。
- 真 LuaJIT 当天没装，次日装上后补验，见下一节。

验证发现三处，已修：

| # | 问题 | 处理 |
|---|---|---|
| 1 | `luajit_check_timeout` 只有 Unix 用例用，Windows 上 clippy 报未使用的导入 | 导入加 `#[cfg(unix)]` |
| 2 | 找 LuaJIT 用 `sh -c "command -v luajit"`，Windows 上得到 `/c/...`，装了 LuaJIT 反而会红 | 改成自己按 PATH 找，返回本机绝对路径（`svn_fixtures::luajit_in`）；用例 `the_lookup_gives_a_native_absolute_path` |
| 3 | 有警告、提示时，保存 LuaJIT 失败的错误落在右栏可视区外 | 错误用 `Reveal` 滚进视野；重新预检时清掉旧错误，免得换组后又滚过去。组件测试一条，`tests/layout/luajit.layout.ts` 两条，都先确认会红 |

### 真 LuaJIT（2026-12-23，LuaJIT 2.1.0-beta3，Windows）

- 真实窗口：设置路径后显示版本行并重新预检，语法改由 LuaJIT 判，用例 17 报第 7 行；中文目录下的文件正常检查、没有退回
  tree-sitter；清除后配置里没有这个键。
- stderr 的编码：`os.getenv` 按 ANSI 代码页转，代码页 1252 上中文 chunk 名成了 `??`。产品代码的 chunk 名是固定的 `jkk`，不受影响；
  探针 `luajit_rejects_lua_53_syntax_and_accepts_bom_shebang_and_odd_bytes` 的中文断言改成只在 Unix 上查。

| # | 问题 | 处理 |
|---|---|---|
| 4 | `luajit_version` 跑 `-v` 没带 `-E`：LuaJIT 打印版本之后照样执行用户环境里的 `LUA_INIT`，违背「不执行」（独立 review 第 4 条只改了语法检查那一处）。并行跑测试时 `lua_init_is_not_run` 因此偶发失败 | 改成 `-E -v`；`lua_init_is_not_run` 在同一个环境里也查 `luajit_version`，修之前必红 |
| 5 | 带上 `-E` 后，不认它的程序（git）把整段用法说明写进 stderr，全进了错误信息 | 只取第一行；用例 `the_refusal_quotes_only_the_first_line` |

补测（同日，真实窗口 + 临时 fixture，另加跨平台用例）：

- C#：拆开后少 `}` 拦住，写「第 1–9 行之间括号或块不配对（tree-sitter）」；正常文件通过；调用只有别的组定义的方法出警告；
  配了 LuaJIT 时 C# 仍由 tree-sitter 判。
- LuaJIT 配好之后被删：退回 tree-sitter，照样拦住第 7 行，并写「LuaJIT 没用上」与原因。
- 原来的退回用例靠 shell 脚本，只在 Unix 上跑。新增 `a_broken_or_missing_luajit_falls_back_on_every_platform`（冒充 LuaJIT 的是
  测试程序自己，退出码 101；另一种是程序不存在）与 `a_check_past_its_deadline_is_killed_on_every_platform`（期限给 0）。
  `luajit_check_timeout` 因此在 Windows 上也用到了，上面第 1 条的 `#[cfg(unix)]` 随之去掉。
- 已知、没改：退回之后设置行仍写「语法用 LuaJIT 查（路径）」，它显示的是配置，实际用了什么看「没有检查」那一行。

## 合并前独立 review（2026-12-23）

reviewer 是另起的 agent，没有参与实现，读的是整个 PR（c0bcd93）。4 条重要、2 条小，逐条核实都成立，全部已修；
第 2–6 条的回归用例在修之前都确认会红。

| # | 级别 | 问题 | 处理 |
|---|---|---|---|
| 1 | 重要 | `gpui/` 是独立 workspace，按 path 依赖 jkk-core，`gpui/Cargo.lock` 没有新增的 crate，`--locked` 直接失败 | 合进最新 master 后更新锁文件（多 5 个包），`gpui/` 下 fmt、clippy、test 都跑过 |
| 2 | 重要 | 保存 LuaJIT 的几秒里换了组，回来后用旧组的提交重跑预检，检查结果盖到新组上（后端核对 `target_tree`，不会交错） | 从 ref 取当时选着的提交；组件测试一条 |
| 3 | 重要 | LuaJIT 判完 T、查 HEAD / BASE 时才出错：T 按 LuaJIT、旧版本按 tree-sitter，原本就有的 `//` 被误拦 | T 的结论作废，三个版本都由 tree-sitter 重判；用例 `luajit_breaking_after_the_target_does_not_mix_judges` |
| 4 | 重要 | S 自己定义并使用的名字，U 碰巧也加了同名的，出高置信警告 | 见下面「偏离计划」；用例四条 |
| 5 | 小 | `-S` 认出现次数，后来只多调用一次的提交被当成定义者 | 见下面「偏离计划」；用例一条 |
| 6 | 小 | Windows 的 stdin 是文本模式，LuaJIT 读到 0x1A 就停：漏报，或把合法文件判成缺 `end` | 脚本开头用 ffi 的 `_setmode` 改成二进制（没有 ffi 时照旧，且先看 `package.preload.ffi`，免得 `require` 执行当前目录的 `ffi.lua`）；用例 `a_ctrl_z_byte_does_not_cut_the_file_short` |

- **偏离计划**（第 4 条）：置信度多一个条件，S 自己新加了同名**定义**时算「别处有一处」，警告降成提示，不是完全不报：按名字匹配分不出
  调的是谁的。`local X = Util.X`、`{ X = Util.X }` 这种别名不算自己的定义，仍出警告。
  首版只对变量、赋值、字段认别名，复查指出 C# 属性与类型同名（`public Data Data { get; set; }`）、`=>` 转发、Lua 转发函数
  这几种真依赖被降成了提示；现在定义的其余部分（类型、值、函数体）只要又出现同名就不算自己的，类型声明除外（构造函数与类同名）。
  代价：S 的递归函数遇上 U 的同名定义仍出警告。
- **偏离计划**（第 5 条）：计划写「取最新的、不在 S 里的提交」。有好几个时改成取最新的、真正加了定义的那个（比较该提交与父提交的定义集合），
  都认不出时才取最新的；只有一个时不多读。
- **已知、没改**（master 上就有）：`svn_group_commit::blobs_at` 不分批，一组几百个长路径时可能超过 Windows 的命令行上限。
