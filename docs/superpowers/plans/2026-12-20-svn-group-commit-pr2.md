# 按组提交到 SVN（PR2：L1 语法检查 + L2 名字依赖）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 按组提交的预检在 L0（文本依赖）之外再查两层：L1，拆开后只含这一组改动的文件还能不能解析，不能就拦住；
L2，这一组新用到的名字是不是只在留在本地的提交里定义。高置信的要勾「我确认没有依赖」才能提交，低置信的只折叠提示。
L3（LuaLS）、L4（ast-grep）在 PR3。

**Architecture:** 两个新的后端模块，都只读：`svn_group_syntax.rs`（L1：tree-sitter 解析 Lua / C#，用户配了 LuaJIT
时再用它查 Lua）与 `svn_group_names.rs`（L2：tree-sitter 抽定义与引用，一次 `git grep -o` 定置信度）。PR1 的
`preview_inner` 在算出 T、F 之后、走网络之前调用它们；L1 的结果进 `blockers`，L2 的进新字段 `warnings` / `hints`，
没查成的写进 `unchecked`。G0 在锁里跑同一个 `preview_inner`，所以提交前会再查一遍，再核对用户勾过的警告。
LuaJIT 的路径按仓库存在 `.git/mygitclient.json`（`SvnConfig::luajit`），在弹框的「检查」区里设置。

**Tech Stack:** Rust（tree-sitter 0.27 + tree-sitter-lua 0.5 + tree-sitter-c-sharp 0.25，git CLI 读树；cargo test + SVN fixture）、
React 18 + TypeScript（vitest、@testing-library/react）、Playwright 布局测试。

**Spec:** `docs/superpowers/specs/2026-12-17-svn-group-commit-design.md` §5.2、§5.3、§5.6、§6，验收用例 §10 第 17、18 条。

**前置：** PR #253（PR1）合并进 `master` 之后，从最新 `master` 开新分支做本计划；不叠在 PR1 的分支上（AGENTS.md §4.5 末条）。
Task 0 的实测不依赖 PR1 的代码，可以先做。

## 已实测的事实（写计划时，2026-12-20，Linux 容器）

写计划前先在 scratch 目录里跑过，Task 0 在仓库里把它们固化成测试，并补上 Windows 的部分。

| 事实 | 影响 |
|---|---|
| tree-sitter 0.27.3 的 `LANGUAGE_VERSION` 15、最低兼容 13；tree-sitter-lua 0.5.0、tree-sitter-c-sharp 0.25.0 的 ABI 都是 15，`set_language` 成功 | 三个 crate 可以一起用。ABI 不匹配时 `set_language` 报错，按 spec §6 在测试里钉住 |
| Lua 少一个 `end`：tree-sitter 给 `MISSING end`，位置在**文件末尾或下一条语句**，不在漏写的地方；它的父节点（`function_declaration` / `if_statement`）的起始行才是没闭合的那个块 | 报行号用父节点的起始行：「第 2 行的 function 没有对应的 end」 |
| C# 少一个 `}`：只有一个从第 1 行到文件末尾的 `ERROR` 节点，没有 MISSING | tree-sitter 定位不了 C# 的括号不配对。报「第 1–13 行之间括号不配对」，不假装给出精确行号 |
| C# 多余的符号（`int x = ;`）、Lua 多余的 `=`：`ERROR` 节点精确到行列 | 直接报该行 |
| tree-sitter-lua 按 Lua 5.4 语法：放行 `7 // 2`、`local a <const> = 1`，也认 `goto`、`::label::`、`1ULL`、UTF-8 BOM、首行 `#!` | 没配 LuaJIT 时，LuaJIT 项目里的 5.3+ 写法会漏报（只漏不误拦）。spec 已接受「没配就只用 tree-sitter 兜底」 |
| LuaJIT 2.1（stdin + `loadstring`，spec §5.2 的命令）：少 `end` 报 `a.lua:7: 'end' expected (to close 'function' at line 2) near '<eof>'`；`//`、`<const>` 报错；BOM、首行 `#!` 放行 | 配了 LuaJIT 时以它为准（spec §5.2）。行号取消息里的 `at line N`，没有就取冒号后的行号 |
| tree-sitter-c-sharp 认 `#if` 预处理、CRLF、BOM、`$"…"` | 不需要预处理 |
| `git grep -o -w -F -e A -e B <tree> -- '*.lua' '*.cs'` 每个匹配一行 `<tree>:<path>:<名字>`；没匹配退出码 1 | L2 的置信度一次 grep 查完所有候选，按输出的名字计数；退出码 1 不是错误 |

## Global Constraints

- 只新增 tree-sitter、tree-sitter-lua、tree-sitter-c-sharp 三个 crate（spec §11 决定 5 已确认），版本锁在 `0.27` / `0.5` / `0.25`。
  不加 npm 包。三个 crate 构建时用 cc 编译 C 语法，`cc` 已在 `Cargo.lock` 里。
- 新的检查全部只读：不写磁盘、不动 ref、不发 SVN 命令。读 blob 走 `git cat-file --batch`（经 `run_git` 家族），不经工作副本。
- **L1 只拦拆分造成的错误**：只有 T 版本出错、HEAD 与 BASE 版本都没错时才拦（spec §5.2）。项目里原本就解析不了的文件不拦。
  T 没错就不解析 HEAD 与 BASE（多数情况每个文件只解析一次）。
- **LuaJIT 只在用户配了路径时用**，不从 PATH 自动找（偏离 spec §6「默认从 PATH 找」，理由见 Task 3）。LuaJIT 起不来、超时、
  输出看不懂，都**不拦**：这一层退回 tree-sitter，并在 `unchecked` 里写明 LuaJIT 为什么没用上。
- **绝不让 LuaJIT 执行文件内容**：内容只从 stdin 进，只 `loadstring` 不调用；不把路径当位置参数传，不用 `-b`（spec §5.2）。
- L2 不拦，只出警告与提示；高置信警告要在弹框里勾「我确认没有依赖」才能提交，G0 再核对一次（Task 5）。
- 不改 PR1 已有命令的名字和参数；`GroupCommitPreview` 只加字段，`GroupCommitExpect` 加一个带 `#[serde(default)]` 的字段。
  新命令 `#[tauri::command(async)]`，注册在 `src-tauri/src/lib.rs`。
- 只看扩展名为 `.lua`、`.cs` 的文件（大小写不敏感）；其他文件 L1、L2 都跳过，不进 `unchecked`。
- 单个文件超过 4 MiB 不解析，进 `unchecked`（生成的数据表一类文件，解析慢且没意义）。
- 文件内容按字节处理：项目里有 GBK 编码的文件，tree-sitter 吃字节，名字用 `String::from_utf8_lossy` 只为显示与比较。
- 预检时间预算：F ≤ 50 个文件时 L1 + L2 合计 ≤ 3 秒（不含 LuaJIT 进程启动）；Task 6 在大树 fixture 上量一次写进决策日志。
- 文案：L1 拦住 `语法：拆开后有文件解析不了`；L2 警告标题 `可能依赖别的组`；勾选框 `我确认没有依赖`；提示 `另有 N 处同名，多半无关`；
  未检查前缀 `没有检查：`。
- 布局：弹框新增内容要在 `tests/layout/scenarios.ts` 与 `tests/layout/harness.tsx` 加超长场景，并跑 `pnpm test:layout`。
- fixture、测试、文档里的名字一律用占位（`featureA`、`featureB`、`main.lua`、`Code/A.cs`、`Util.NewFromB`、`Show`），AGENTS.md §11.1。
- 执行前在本目录建 `2026-12-20-svn-group-commit-pr2-decisions.md`（已建骨架），每完成一个 Task 更新。

## Review Focus

1. **误拦**：L1 是硬阻断，误报会让用户只能绕开 jkk。只算 T 独有的错误；LuaJIT 失败不拦；没配 LuaJIT 时 tree-sitter 只会漏不会多拦
   Lua 5.4 写法。→ Task 2 的 HEAD 已坏、BASE 已坏、LuaJIT 起不来各一例。
2. **LuaJIT 执行了内容**：内容里写 `os.exit(7)`、写文件的代码，检查后退出码与文件系统都不变。→ Task 3。
3. **警告的确认绑在什么上**：G0 重算出用户没勾过的警告时必须拒绝（`svn_group_needs_reconfirm`），不能因为前端传了 `true` 就放行。
   → Task 5。
4. **命令行长度**：几百个候选名字拼成 `git grep -e …`，Windows 上命令行上限约 32K 字符。→ Task 4 分批，并有用例。
5. **置信度算错方向**：把 S 自己新加的那几处也算成「别处有」会把高置信降成提示（漏警告）。→ Task 4 用例 18 两半。
6. **跨平台**：C 语法在 Windows MSVC 上能编过（只能在用户机器或 release workflow 上验）；路径比较不受 `\` 影响；CRLF、BOM、GBK 内容。
7. **性能**：预检是异步命令，但它变慢用户会等在弹框里；`git grep` 一次查完，不按名字逐个跑。

---

### Task 0: 实测与依赖接入（决策日志）

**Files:**
- Modify: `src-tauri/core/Cargo.toml`（#254 起引擎在 jkk-core 这个 crate 里，依赖加在这里）、`src-tauri/Cargo.lock`
- Create: `src-tauri/tests/svn_group_deps_probe.rs`（实测用例，之后保留为回归测试）
- Modify: `docs/superpowers/plans/2026-12-20-svn-group-commit-pr2-decisions.md`

- [ ] **Step 1：加依赖**。`tree-sitter = "0.27"`、`tree-sitter-lua = "0.5"`、`tree-sitter-c-sharp = "0.25"`，各带一行中文注释写用途
  与「为什么是这个版本」（ABI 15）。`cargo build` 通过，记录新增进 `Cargo.lock` 的包（预期：tree-sitter、tree-sitter-language、
  streaming-iterator、两个语法 crate；regex 已在树里则不新增）。
- [ ] **Step 2：把上面「已实测的事实」表里的 tree-sitter 部分写成探针测试**：ABI 版本、两种语言 `set_language` 成功、
  Lua MISSING 的父节点行号、C# 大范围 ERROR、Lua 5.4 写法放行、BOM / CRLF / `#if`。断言写实际观察到的形状，
  将来升级 crate 时形状变了会在这里先红。
- [ ] **Step 3：LuaJIT 实测**（本容器可 `apt-get install luajit`；测试里找不到 `luajit` 时跳过并打印原因，不算失败）：
  spec §5.2 的命令对少 `end`、`//`、`<const>`、BOM、`#!`、GBK 字节、空文件、只有注释的文件的退出码与 stderr；
  内容含 `os.exit(7)` 与 `io.open("pwned","w")` 时退出码 0、目录里没有新文件。
- [ ] **Step 4：`git grep -o` 实测**：多 `-e`、名字是另一个名字的前缀（`Show` / `ShowAll`，`-w` 只匹配整词）、
  同一行出现两次（`-o` 出两行）、路径含空格与中文（加 `-z` 后的分隔形状）、没匹配时退出码 1。记录 `-z` 的输出格式，Task 4 按它解析。
- [ ] **Step 5：`git log -S` 实测**：在 `svn/base..HEAD` 上找「哪个提交加了名字 X」，对比 `-S` 与 `-G`；名字在同一提交里加了又改的情形。
  决定 Task 4 用哪一个。
- [ ] **Step 6：Windows 部分标「待用户机器」**：MSVC 编译三个 crate、`pnpm tauri dev` 下的冷启动增量、Windows 上 LuaJIT 的 stderr 编码。
  写进决策日志「计划没写的坑」，Task 7 收尾时由用户在 Windows 上补。

### Task 1: 后端：读文件版本与解析的公共部分

**Files:**
- Create: `src-tauri/core/src/engine/svn_group_parse.rs`
- Modify: `src-tauri/core/src/engine/mod.rs`
- Test: `src-tauri/tests/svn_group_parse.rs`

**Interfaces:**

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lang { Lua, CSharp }

/// 按扩展名（大小写不敏感）判断语言；不是 `.lua` / `.cs` 返回 None。
pub(crate) fn lang_of(path: &str) -> Option<Lang>;

/// 解析一段内容。tree-sitter 本身不会因为语法错误失败；返回 None 只在 `set_language` 失败（ABI 不配）
/// 或超过 `MAX_PARSE_BYTES` 时，调用方据此写 `unchecked`。
pub(crate) fn parse(lang: Lang, src: &[u8]) -> Option<tree_sitter::Tree>;

pub(crate) const MAX_PARSE_BYTES: usize = 4 * 1024 * 1024;

/// 一次 `git cat-file --batch` 读多个 blob；None 的 oid（文件在该版本里不存在）给 None。
pub(crate) fn read_blobs(repo: &str, oids: &[Option<&str>]) -> Result<Vec<Option<Vec<u8>>>>;

/// 一棵树里若干路径的 blob oid（`git ls-tree -z <tree> -- <paths>`），不存在的不出现在结果里。
pub(crate) fn blobs_in_tree(repo: &str, tree: &str, paths: &[&str]) -> Result<BTreeMap<String, String>>;
```

- [ ] **Step 1：失败测试**：`lang_of` 覆盖 `a.lua`、`A.LUA`、`Code/A.cs`、`a.lua.bak`、`a.csx`、无扩展名；`parse` 对两种语言各一个正确 / 错误输入；
  超过上限返回 None；`read_blobs` 一次读多个且保持顺序、None 透传、二进制与 GBK 字节原样；`blobs_in_tree` 路径含空格与中文。
- [ ] **Step 2：实现**。`read_blobs` 复用 PR1 里读 blob 的方式（Task 0 确认现有是否已有 `cat-file --batch` 的封装，有就复用，不另写）。
- [ ] **Step 3：`cargo test --test svn_group_parse`、`cargo clippy --all-targets`，更新决策日志。**

### Task 2: 后端：L1 语法（tree-sitter）

**Files:**
- Create: `src-tauri/core/src/engine/svn_group_syntax.rs`
- Modify: `src-tauri/core/src/engine/svn_group_commit.rs`（`Blocker` 加变体、`preview_inner` 接入）、`src-tauri/core/src/engine/mod.rs`
- Test: `src-tauri/tests/svn_group_syntax.rs`、`src-tauri/tests/svn_group_commit.rs`

**Interfaces:**

```rust
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyntaxIssue {
    pub path: String,
    /// 1 起。C# 括号不配对时 tree-sitter 只给一个大范围，`end_line` > `line`，前端显示成「第 a–b 行之间」。
    pub line: u32,
    pub end_line: u32,
    pub message: String,
    /// `"luajit"` 或 `"treeSitter"`：前端注明是谁说的。
    pub source: String,
}

// Blocker 新变体（`tag = "kind"`，前端 `kind: 'syntaxError'`）
SyntaxError { issues: Vec<SyntaxIssue> },

/// 每个文件的 T / HEAD / BASE 三个 blob（不存在给 None）→ 只在 T 出错、HEAD 与 BASE 都没错时报。
pub(crate) fn check_syntax(repo: &str, files: &[SyntaxInput], luajit: Option<&Luajit>) -> SyntaxReport;

pub(crate) struct SyntaxReport {
    pub issues: Vec<SyntaxIssue>,
    pub tool: SyntaxTool,           // LuaJit / TreeSitter / NotNeeded（F 里没有 .lua/.cs）
    pub unchecked: Vec<Unchecked>,
}
```

**报错信息（tree-sitter）：** 取深度优先遇到的前 3 个 `ERROR` / `MISSING` 节点（再多也只报 3 个，后面的通常是连锁反应）：

| 节点 | 行号 | 文案 |
|---|---|---|
| `MISSING end` | 父节点起始行 | `第 {父行} 行的 {function/if/for/while/do} 没有对应的 end` |
| `MISSING` 其他 | 节点所在行 | `第 {行} 行缺少 {kind}` |
| `ERROR`，跨 1 行 | 起始行 | `第 {行} 行有解析不了的写法` |
| `ERROR`，跨多行 | 起始–结束行 | `第 {a}–{b} 行之间括号或块不配对` |

- [ ] **Step 1：失败测试（纯函数，内存字符串）**：每行文案各一例；T 坏 HEAD 好 → 报；T 坏 HEAD 也坏 → 不报；T 坏 HEAD 好 BASE 坏 → 不报；
  新增文件（BASE 为 None）T 坏 HEAD 好 → 报；T 好 → 不解析 HEAD 与 BASE（计数探针）；超过 4 MiB → `unchecked`；非 `.lua/.cs` 跳过。
- [ ] **Step 2：失败测试（fixture，spec 用例 17）**：`main.lua` 里 `[featureA]` 加一个 `function M.a()`，`[featureB]` 在里面补一行、
  并把原来的 `end` 挪到自己加的块后面（拆开后 A 少一个 `end`；先用真实 `git merge-tree` 确认 L0 不冲突，否则换构造方式并记决策日志）。
  预览选 featureA → `Blocker::SyntaxError`，行号是 `function` 那一行；`target_tree` 仍给出、`files` 仍列出（便于用户看是哪些文件）；
  磁盘、服务器、journal 都没变。C# 版本一例：`Code/A.cs` 拆开后少 `}` → 报行范围。
- [ ] **Step 3：实现 `check_syntax` 与接入**：`preview_inner` 在 `NoChanges` / `Unsupported` 判断之后、基线核对之前调用；
  有 issue 推一个 `Blocker::SyntaxError`，继续跑后面的检查（与 PR1「一次告诉用户全部原因」一致）。
- [ ] **Step 4：`cargo test --test svn_group_syntax --test svn_group_commit`、`cargo clippy --all-targets`，更新决策日志。**

### Task 3: 后端：L1 的 LuaJIT 与按仓库的路径设置

**Files:**
- Create: `src-tauri/core/src/engine/svn_group_luajit.rs`
- Modify: `src-tauri/core/src/engine/svn_config.rs`（`luajit` 字段与 `set_luajit`）、`src-tauri/src/commands/svn_sync.rs`、`src-tauri/src/lib.rs`
- Modify: `src-tauri/core/src/engine/svn_group_syntax.rs`
- Test: `src-tauri/tests/svn_group_luajit.rs`

**Interfaces:**

```rust
// SvnConfig
/// LuaJIT 可执行文件的路径（L1 精确检查用）。缺省 None 且不写进文件：已有仓库的配置不变。
#[serde(default, skip_serializing_if = "Option::is_none")]
pub luajit: Option<String>,

/// 校验后保存：跑 `<path> -v`（5 秒超时），stdout 以 `LuaJIT ` 开头才算数，返回版本那一行。空串清除并返回 None。
pub fn set_luajit(repo_root: &str, path: &str) -> Result<Option<String>>;

pub(crate) struct Luajit { pub path: String }

/// 只编译不执行（spec §5.2 的命令）。Ok(None) = 能解析；Ok(Some(issue)) = 语法错误；Err = LuaJIT 自己出了问题
/// （起不来、超时、退出码不是 0/1、stderr 看不懂），调用方退回 tree-sitter 并写 `unchecked`。
pub(crate) fn luajit_check(lj: &Luajit, chunk: &str, src: &[u8]) -> Result<Option<SyntaxIssue>>;
```

命令（JS 侧参数名）：

| Rust | JS | 返回 |
|---|---|---|
| `svn_set_luajit(path: String, luajit: String)` | `invoke('svn_set_luajit', { path, luajit })` | `string \| null`（版本行） |

预览结果加 `luajit: Option<String>`（已配的路径，前端显示「用 LuaJIT 查」或「设置 LuaJIT…」）。

- **为什么不从 PATH 自动找（偏离 spec §6）**：L1 是硬阻断。项目运行时不是 LuaJIT（比如 Lua 5.4）而 PATH 上恰好有 luajit 时，
  `//`、`<const>` 会被它判成语法错误，按组提交被误拦。用不用 LuaJIT 只有用户知道，所以只认设置里的路径。
- 进程：`proc::hidden_command`（Windows 不闪黑框）、`stdin` 写内容后关闭、stdout 丢弃、stderr 收集，每个文件 10 秒超时，
  随 jkk 退出结束（`proc::end_with_app`）。超时实现参照 `svn_cli::wait_svn_deadline` 的读管道线程，不新写第三套。
- chunk 名走环境变量 `JKK_CHUNK`，值是仓库相对路径；不出现在命令行上。
- 解析 stderr：`^<chunk>:(\d+): (.*)$`；消息里有 `at line (\d+)` 时行号取它（没闭合的块的起始行）。stderr 按 UTF-8 lossy 读；
  Windows 上代码页的形状由 Task 0 Step 6 补测。
- 只有 Lua 文件走 LuaJIT；同一个文件 LuaJIT 说没错、tree-sitter 说有错时以 LuaJIT 为准（spec §5.2「裁决」）。
- G0 在锁里也会跑 LuaJIT（同一个 `preview_inner`）；配置在预览与 G0 之间被改，以 G0 读到的为准。

- [ ] **Step 1：失败测试（`set_luajit`）**：有效路径保存并返回版本；指向 `git` / 不存在的文件 / 一个会挂住的脚本（超时）都返回错误且配置不变；
  空串清除；配置文件里原有的键不丢（`edit_keys`）。
- [ ] **Step 2：失败测试（`luajit_check`，找不到 luajit 时跳过）**：少 `end` → 行号是 `function` 那一行；正确文件 → None；
  `os.exit(7)` 与 `io.open` 不执行（退出码、目录内容不变）；路径指向一个立刻以 3 退出的假可执行文件 → Err；
  用例 17 在配了 LuaJIT 时 `source == "luajit"`；LuaJIT Err 时 `source == "treeSitter"` 且 `unchecked` 里有一条说明。
- [ ] **Step 3：实现**；命令包在 `with_watch_suspended` 里与否，照 `svn_set_user` 的做法（它只改 `.git/mygitclient.json`）。
- [ ] **Step 4：`cargo test`（相关目标）、`cargo clippy --all-targets`、`commands_are_async`，更新决策日志。**

### Task 4: 后端：L2 名字依赖

**Files:**
- Create: `src-tauri/core/src/engine/svn_group_names.rs`
- Modify: `src-tauri/core/src/engine/svn_group_commit.rs`（预览新字段、接入）
- Test: `src-tauri/tests/svn_group_names.rs`、`src-tauri/tests/svn_group_commit.rs`

**Interfaces:**

```rust
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NameDependency {
    /// 名字本身（`NewFromB`）；`qualified` 是定义处的写法（`Util.NewFromB`），只用于显示。
    pub name: String,
    pub qualified: String,
    /// S 在 T 里新用到它的第一处。
    pub used_in: String,
    pub used_line: u32,
    /// 定义它的文件（HEAD 里），与加它的那个留在本地的提交；只有高置信的才查提交，低置信的为 None。
    pub defined_in: String,
    pub defined_by: Option<CommitRef>,   // { oid, summary }
    /// T 里除 S 新加的之外还有几处同名（0 = 高置信）。
    pub elsewhere: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unchecked { pub layer: String, pub reason: String, pub files: Vec<String> }

// GroupCommitPreview 新字段
pub warnings: Vec<NameDependency>,   // elsewhere == 0
pub hints: Vec<NameDependency>,      // elsewhere > 0
pub unchecked: Vec<Unchecked>,
pub syntax_tool: String,             // "luajit" / "treeSitter" / "notNeeded"
pub luajit: Option<String>,
```

**算法（spec §5.3，按实际实现细化）：**

1. **U 提供的名字 N_U**：`git diff-tree -r -z --name-only <T> <HEAD>` 列出 T 与 HEAD 不同的文件（只取 `.lua` / `.cs`、在白名单内的）。
   HEAD = BASE + S + U，T = BASE + S，两者不同的文件正是 U（含仅本地的提交）改过的文件。对每个文件抽 HEAD 版本与 T 版本的**定义**，
   HEAD 有、T 没有的名字进 N_U，记下定义处的文件与 `qualified` 写法。
   （与 spec「对 U 改过的每个文件」等价，但不用逐个提交列文件。写进决策日志「偏离计划」。）
2. **S 新引用的名字 R_S**：对 F 里每个 `.lua` / `.cs`，T 版本的**引用**名字集合减去 BASE 版本的（新增文件 BASE 为空集），记第一处的行号。
3. **候选** = R_S ∩ N_U。空集时不跑 grep，直接返回。
4. **置信度**：一条 `git grep -z -o -w -F -e n1 -e n2 … <T> -- '*.lua' '*.cs'`，结果按白名单过滤后按名字计数，得 `total_T(n)`；
   同样在 BASE 树上只对 F 的文件跑一次，得每个文件的 `base(f, n)`；`s_new(n) = Σ_f∈F max(0, t(f, n) − base(f, n))`；
   `elsewhere = total_T(n) − s_new(n)`。0 → 警告，否则 → 提示。
   - 名字很多时按命令行长度分批（上限 24 000 字符，留余量给 Windows 的 32 767），每批一条 grep；`-e` 在每个名字前，名字不会被当成选项。
   - 退出码 1（没匹配）当作空结果；其他非 0 → 这一层进 `unchecked`，不拦。
5. **定义它的提交**（只对警告）：`git log --format=%H%x00%s -S<名字> svn/base..HEAD -- <定义文件>`（Task 0 Step 5 决定 `-S` 还是 `-G`），
   取最新的、不在 S 里的提交。查不到给 None，前端只写文件。

**定义与引用（tree-sitter 节点，按 Task 0 Step 2 打印的真实树确认）：**

| 语言 | 定义 | 引用 |
|---|---|---|
| Lua | `function_declaration` 的名字（`identifier`、`dot_index_expression` / `method_index_expression` 的最后一段）；`local function f`；顶层 `variable_declaration` 左侧的名字；顶层 `assignment_statement` 左侧的 `identifier`（全局赋值）与 `dot_index_expression` 最后一段（`t.k = …`）；`table_constructor` 里 `field` 的键 | 所有 `identifier` 节点（含 `.字段`、`:方法` 的那一段），排除它本身是定义名的那一处 |
| C# | `class` / `struct` / `interface` / `enum` / `record` / `delegate` 声明名；`method_declaration`、`property_declaration`、`field_declaration` 下的 `variable_declarator`、`enum_member_declaration`、`event` | 所有 `identifier` 节点，排除定义名 |

- C# 的引用是 spec 没写的（spec 只写了 C# 定义，引用只算 Lua 经桥接访问的点号链）。加上它是因为 S 的 C# 代码调 U 新加的 C# 方法是同一类依赖，
  而交集 R_S ∩ N_U 已经把噪音压得很小。写进决策日志「偏离计划」。
- Lua **文件顶层**的 `local x = …` 也算定义（spec 的清单里没有）：U 在 `main.lua` 顶上加 `local helper = …`、S 在同一文件里用 `helper`，
  拆开后 `helper` 在 T 里变成未定义的全局，运行时是 nil。函数体里的局部变量不算：它们离开函数就不可见，不会被别处的提交用到。
  写进决策日志「偏离计划」。

- [ ] **Step 1：失败测试（纯函数）**：定义 / 引用抽取，表里每种写法各一例（Lua、C#）；`a.b.c` 的每段都是引用；定义名那一处不算引用；
  `elsewhere` 计算：S 新加两处、BASE 已有一处、别的文件一处 → 1；grep 输出解析（`-z` 形状、路径含 `:`）。
- [ ] **Step 2：失败测试（fixture，spec 用例 18）**：
  - `Code/Util.lua` 里 `[featureB]` 定义 `function Util.NewFromB()`；`main.lua` 里 `[featureA]` 调 `Util.NewFromB()` → 选 featureA：
    `warnings` 一条，`name == "NewFromB"`、`used_in == "main.lua"`、`defined_by` 是 featureB 的提交。
  - `[featureB]` 在 `Code/B.lua` 定义 `function B:Show()`，`[featureA]` 调 `self.view:Show()`，而 `Code/C.lua` 早就有 `function C:Show()` →
    `hints` 一条，`elsewhere >= 1`；`warnings` 为空。
  - 反方向（featureB 用 featureA 的名字，提交 featureA）→ 什么都不报（spec §5：只查 S 依赖 U）。
  - featureA 自己定义又自己用 → 不报。
  - 仅本地提交里定义、S 用了 → 警告（仅本地提交也是 U）。
  - 300 个候选名字 → 分批，结果与不分批一致（把上限临时调小来测，常量做成参数）。
- [ ] **Step 3：实现与接入**：L1 有 issue 时不跑 L2，`unchecked` 写「语法有错，名字依赖没查」；`preview_inner` 里 L2 在 L1 之后、基线核对之前。
- [ ] **Step 4：`cargo test --test svn_group_names --test svn_group_commit`、`cargo clippy --all-targets`，更新决策日志。**

### Task 5: 后端：提交前核对警告

**Files:**
- Modify: `src-tauri/core/src/engine/svn_group_commit.rs`（`GroupCommitExpect`、`verify_expect`）
- Test: `src-tauri/tests/svn_group_commit.rs`

```rust
// GroupCommitExpect 新字段
/// 用户勾「我确认没有依赖」时看到的高置信警告（`name` + `\0` + `used_in`）。没有警告时为空。
#[serde(default)]
pub acknowledged: Vec<String>,
```

- `verify_expect`：在现有的 head / baseline / target_tree / files / blockers 核对之后，G0 重算出的每条 `warnings` 的键都必须在
  `acknowledged` 里，否则 `svn_group_needs_reconfirm`（「什么都没有改动，请重新确认一次」），没动任何东西。
- 为什么 G0 重算而不是信前端：L2 只取决于 BASE、T、HEAD 三棵树和白名单，`verify_expect` 已经钉住前两者与 head，重算的结果应当与预览相同；
  重算的代价是几次解析加一两条 grep。真不同（白名单改了、crate 行为变了）时拒绝是安全方向。
- `hints` 不需要确认。

- [ ] **Step 1：失败测试**：用例 18 的高置信情形，`acknowledged` 为空 → `svn_group_needs_reconfirm`，服务器、磁盘、journal 都没变；
  带上键 → 提交成功；只有提示时空 `acknowledged` 也能提交；`acknowledged` 多出不存在的键不影响。
- [ ] **Step 2：实现，跑 `cargo test --test svn_group_commit`，更新决策日志。**

### Task 6: 前端：纯逻辑、store、弹框

**Files:**
- Modify: `src/engine/svnGroupCommit.ts`（类型、文案、`canSubmit`）
- Modify: `src/store/repoStore.ts`（`svnSetLuajit`）
- Modify: `src/components/GroupCommitDialog.tsx`、对应样式
- Modify: `tests/layout/scenarios.ts`、`tests/layout/harness.tsx`
- Test: `tests/vitest/svnGroupCommit.test.ts`、`tests/vitest/GroupCommitDialog.test.tsx`

**Interfaces:**

```ts
export interface SyntaxIssue { path: string; line: number; endLine: number; message: string; source: 'luajit' | 'treeSitter' }
export interface NameDependency { name: string; qualified: string; usedIn: string; usedLine: number; definedIn: string; definedBy: { oid: string; summary: string } | null; elsewhere: number }
export interface Unchecked { layer: string; reason: string; files: string[] }
// Blocker 加 { kind: 'syntaxError'; issues: SyntaxIssue[] }
// GroupCommitPreview 加 warnings / hints / unchecked / syntaxTool / luajit

export function warningKey(w: NameDependency): string            // 与后端 `name + '\0' + usedIn` 一致
export function describeSyntaxIssue(i: SyntaxIssue): string     // 「main.lua 第 2 行的 function 没有对应的 end（LuaJIT）」
export function describeDependency(w: NameDependency): string   // 「main.lua 第 12 行用了 Util.NewFromB，它在 5d6e7f8「[featureB] …」里定义」
/** 没有阻断，且有警告时已勾选。 */
export function canSubmit(p: GroupCommitPreview, acknowledged: boolean): boolean
```

**界面（「检查」区，PR1 的位置不变，按层逐行）：**

```text
├ 检查 ───────────────────────────────────────────────┤
│ ✓ 文本依赖：没有冲突                                   │
│ ✗ 语法：拆开后有文件解析不了                            │
│     main.lua 第 2 行的 function 没有对应的 end（LuaJIT）│
│ ⚠ 可能依赖别的组（2）                                  │
│     main.lua 第 12 行用了 Util.NewFromB，               │
│       它在 5d6e7f8「[featureB] …」里定义                │
│     ☐ 我确认没有依赖                                   │
│ ▸ 另有 5 处同名，多半无关                    （展开）   │
│ 没有检查：LuaJIT 起不来（…），语法只用 tree-sitter 查了 │
│ 语法用 tree-sitter 查 · 设置 LuaJIT…                   │
```

- 每层一行状态：`✓` / `✗` / `⚠` / `没有检查：`；L1 通过时写 `✓ 语法：N 个文件都能解析（LuaJIT / tree-sitter）`；F 里没有 `.lua/.cs` 时这一行不显示。
- 勾选框只在有警告时出现；每次重新预检都清空（警告可能变了）；主按钮旁的原因写 `先确认「可能依赖别的组」`。
- 提示默认折叠，只显示条数；展开后与警告同样一行一条，没有勾选框。
- `设置 LuaJIT…` 点开在同一位置展开一行：路径输入框、`选择…`（`@tauri-apps/plugin-dialog` 的 `open`，已在依赖里）、`保存`、已配时 `清除`。
  保存调 `svnSetLuajit`，成功后显示版本行并重新预检；失败把后端的话显示在这一行下面，不关掉这一行。提交中不可用。
- 提交时把 `acknowledged` 设为当前全部警告的 `warningKey`。

- [ ] **Step 1：失败测试（纯函数）**：`describeSyntaxIssue` 单行 / 多行范围 / 两种来源；`describeDependency` 有无 `definedBy`；
  `canSubmit` 的四种组合（有无阻断 × 有无警告已勾）；`warningKey` 与后端格式一致（含 `\0`）。
- [ ] **Step 2：失败组件测试**：语法阻断时主按钮不可用并显示文件与行号；有警告时主按钮不可用，勾选后可用；重新预检后勾选清空；
  提交时 `acknowledged` 正确；提示折叠 / 展开；`设置 LuaJIT…` 保存成功重跑预检、失败显示错误；`unchecked` 每条都显示。
- [ ] **Step 3：实现**。
- [ ] **Step 4：布局场景**：确认视图加一个「检查区超长」场景（20 条语法问题、30 条警告、200 条提示已展开、5 条未检查、超长路径与名字、
  LuaJIT 设置行展开），`scenarios.ts` 与 `harness.tsx` 两处都加。
- [ ] **Step 5：跑 `pnpm build`、`pnpm test`、`pnpm test:layout`，更新决策日志。**

### Task 7: 收尾

- [ ] **Step 1：性能**：fixture 里生成约 6000 个 `.lua` 的树（脚本放 `src-tauri/tests/`，不提交生成的文件），量一次 F = 20 个文件时
  L1 + L2 的耗时与 `git grep` 的耗时，写进决策日志；超过预算时先报告，不擅自改算法。
- [ ] **Step 2：两侧全量**：`pnpm build`、`pnpm test`、`pnpm test:layout`；`src-tauri/` 下 `cargo fmt --check`、`cargo clippy --all-targets`、`cargo test`。
- [ ] **Step 3：`pnpm tauri dev` 实机**（用户 Windows 机器）：`svn_set_luajit` 的参数名真的通；在临时 fixture 混合仓库上走用例 17、18；
  MSVC 能编过三个 crate；记下冷编译多出来的时间。
- [ ] **Step 4：独立 review**（AGENTS.md §4.1、§13），先读决策日志的「偏离计划」。修完高危问题。
- [ ] **Step 5：README「SVN 按组提交」一节**补：三档结果各是什么意思、怎么设置 LuaJIT、为什么不自动用 PATH 上的 luajit、哪些情况会漏（L3 / L4 在下个版本）。
- [ ] **Step 6：决策日志进度总账全部更新，随 PR 提交；PR 为 Draft。**
