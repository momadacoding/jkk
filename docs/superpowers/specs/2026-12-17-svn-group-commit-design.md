# 按组提交到 SVN 设计

> 状态：已定稿（2026-12-17 用户确认第 11 节全部按推荐）。实现计划：`docs/superpowers/plans/2026-12-17-svn-group-commit-pr1.md`。
> 依据：jkk 0.11.1（master `c3b18f9`）代码；用户项目的只读统计；2026-12-16 本机临时目录实测
> （lua-language-server 3.19.2、ast-grep 0.51.3、git 2.55.0.windows.5、项目自带的 LuaJIT 2.1.0-beta3）。
> 本文只做设计，没有改代码。下文用 featureA / featureB、`main.lua` 指代用户的场景；revision 号一律是占位。

## 0. 结论

在 jkk 里加「按组提交」：按 commit 说明的前缀把本地提交分组，选一组，jkk 像 TortoiseSVN 一样只提交这一组改到的文件；
同一个文件里别的组的改动留在磁盘和分支上。不走「交付」。

- 只要求**这次提交的文件**没过期、且它们的基线与工作副本一致（逐文件，见 4.2 第 3 步），仓库整体可以是混合版本。
- 提交前做 5 层依赖检查（L0–L4），其中 3 层用外部工具（项目自带的 LuaJIT、lua-language-server、ast-grep），
  没装就跳过那一层并注明。
- 分 3 个 PR 实现，合计约 8–8.5 天（第 9 节）。

## 1. 问题与证据

### 1.1 场景

多个 agent 会话并行开发 featureA、featureB，都改了 `main.lua`。SVN 的 changelist 一个文件只能属于一个列表
（再执行 `svn changelist` 会把文件从原列表挪走），`svn commit` 也只能整文件提交，所以 `main.lua` 里 A 和 B
的改动在 SVN 这一侧分不开。

jkk 这一侧其实已经按 hunk 分开了：两个会话各自提交 git，featureA 的 commit 只含 A 的块。缺的是「只把这一组提交到 SVN」。

### 1.2 现有的「交付」在用户仓库里用不上

用户点交付时报 `sync_out_mixed_baseline`：基线 floor 停在一个旧 revision，另有 129 个文件在更新的 revision。
原因是交付有两道门槛，TortoiseSVN 都没有：

| 门槛 | 代码 | 在用户仓库里 |
|---|---|---|
| 基线必须是单一 revision | `svn_sync_out_check.rs` `refuse_mixed_baseline` | 每用 TortoiseSVN 提交一次，提交过的文件就停在更新的 revision，基线变成混合版本，只有「更新」能抹平 |
| 基线必须等于整个仓库的 HEAD | `svn_sync_out_check.rs` `remote_head_rev`（查仓库根 `@HEAD`） | 刚更新完，只要同事在仓库任何位置提交一次，交付就又被拦 |

TortoiseSVN 只要求这次提交的那几个文件没过期。用户现在的流程是 TortoiseSVN 提交 → jkk 钩子记事件 → 自动跟进；
跟进已能处理「文件只交了一部分」：换成 SVN 版本前先用三方合并核对（`svn_follow_disk.rs` `supersede_safe`，
决策日志 `plans/2026-11-27-follow-mark-gap-and-supersede-check-decisions.md`）。

## 2. 目标与非目标

- 目标：一次操作把一组改动交上 SVN；同一文件里别的组的改动留在磁盘和分支上；不要求基线单一、不要求等于仓库 HEAD，
  只要求这次提交的文件没过期、基线与工作副本一致；提交前尽量查出组间依赖。
- 非目标：不改 SVN changelist；不取代 TortoiseSVN（照样能用）；v1 不支持组里有删除或改名的文件；
  不做 C# 编译检查（要 Unity）；逻辑依赖不保证查全。

## 3. 方案取舍

| 方案 | 做法 | 优点 | 缺点 | 结论 |
|---|---|---|---|---|
| A：jkk 替你做一次 TortoiseSVN 式提交 | 临时把涉及的文件写成只含这一组 → `svn commit` 这几个文件 → 写回完整内容 → 记一条事件，交给跟进 | 所见即所交；没有交付的两道门槛；中途出错由 journal 恢复；收尾复用跟进 | 提交那几秒文件里缺别的组的块，agent、IDE 或热重载这时碰它会撞上（写回前核对兜住，见第 8 节） | 采用 |
| B：TortoiseSVN 提交框 + 钩子改文件 | Pre-commit 钩子去掉别的组的块，Post-commit 放回 | 提交入口不变 | 提交框里看到的 diff 和实际提交的不一样；钩子里改文件 TortoiseSVN 认不认没验证；钩子现在的约定是「只写事件、绝不挡提交」（`tsvn_hook_cli.rs` 模块头），改文件破坏这个前提 | 不采用 |
| C：交付加「勾选提交」 | 交付框里勾选，没勾的这次当「仅本地」 | 交付树与重放现成 | 两道门槛照旧，在用户仓库里几乎点不成；交付要把整个磁盘切到交付树，碰的文件多 | 不采用 |

## 4. 设计：按组提交

### 4.1 分组

- 约定：commit 说明首行以 `[组名]` 开头，例如「`[featureA] 加入口按钮`」。agent 的说明文件里加一句即可。
- jkk 列出 `svn/base..HEAD` 的提交，按前缀分组；没有前缀的归「未分组」，可单独勾选，列表里明显标出（前缀拼错的提交会落在这里）；
  标了「仅本地」的不参与。
- 选中的提交记作 **S**，其余（含仅本地）记作 **U**。三个版本：**BASE** = `svn/base`，**T** = BASE 加上 S，
  **HEAD** = 全部改动（= 磁盘）。

### 4.2 预检（只读，不动磁盘）

1. **前置**：混合仓库；没有进行中的同步（journal、同步锁）；git 不在 merge / rebase 中；HEAD 在工作分支上
   （沿用 `svn_sync_check.rs` `check_git_idle` 与 `attached_branch`）；仓库已装换行规则——G2 沿用 `svn_restore_local_only`
   的写法，它在没有换行规则时拒绝（`svn_restore_needs_eol_migration`），磁盘核对用的 `git hash-object` 也依赖同一套规则。
2. **算 T**：按原顺序把 S 重放到 BASE 上（`svn_replay.rs` `commits_between`、`replay_onto`，对象层 merge-tree，
   不碰磁盘）。冲突即 L0 文本依赖，拦。
3. **要提交的文件 F** = BASE 与 T 的差异。F 为空就拒绝（这一组没有净改动）。**绝不带空目标调 `svn commit`**：
   不带路径的 `svn commit` 会提交整个工作副本。
4. **基线与工作副本一致（逐文件）**：对 F 跑一次 `svn info`，逐个比较工作副本里该文件的 revision 与
   `BaseMap::rev_of(f)`；再比内容：`svn cat -r BASE` 的 blob 等于 BASE 里的 blob（`svn_base_blobs.rs` 有缓存）。
   - 为什么必须：`svn commit` 交的是「磁盘 − 该文件的 pristine」。磁盘上写的是 T，想交的是 T − BASE；
     pristine ≠ BASE 时，两者之间的差异会被一起交上去，例如把同事在中间 revision 的改动退掉，而 svn 不会拦
     （这个文件在它看来没过期）。只比 revision 不够：目录被复制回旧版本后，同一路径 revision 相同、内容不同
     （`svn_base_blobs.rs` 模块头，`tests/svn_follow_reuse_safety.rs` 实测）。
   - 只查 F，不要求仓库单一 revision。基线本来逐文件记 revision（`svn_basemap.rs` `BaseMap::revs`），
     用户用 TortoiseSVN 部分更新、部分提交后，跟进追平时这一条自然成立。它真正拦的是「TortoiseSVN 刚操作过、
     跟进还没处理」的窗口。
   - 对不上时**先自动跑一次跟进**，再从第 2 步重算 T 和 F；跟进后仍对不上才拒绝并列出文件。
5. **F 里有删除或改名**：v1 拒绝，提示用 TortoiseSVN。新增文件允许（`svn add` 后提交，父目录沿用
   `svn_sync_out.rs` `commit_targets` 的处理）。
6. **磁盘核对**：F 里每个文件的磁盘内容 == HEAD 里的 blob（`git hash-object` 比对）。不等说明有没提交进 git 的改动，
   拒绝并列出文件。只查 F，不像交付那样查整个白名单（`svn_sync_out_check.rs` `git_dirty`）。
7. **过期检查**：只对 F 跑 `svn status -u`（显式路径、`--depth=empty`），带 `*` 的文件同事改过，拒绝并提示先更新这几个文件。
   TortoiseSVN 在这里同样会失败，jkk 只是提前说。
8. **依赖检查 L1–L4**（第 5 节），结果进确认框。

### 4.3 提交流程

| 步骤 | 做什么 | 失败时 |
|---|---|---|
| G1 | 拿同步锁；写 journal（新 flow `GroupCommit`：opid、F、每个文件的 HEAD blob 与 T blob、提交前 F 的工作副本 revision、阶段）；`svn_changelist::record` 记下 changelist；挂起 watcher | 什么都没动，直接退出 |
| G2 | 对 F 的每个文件：再核对一次磁盘 == HEAD blob，写入 T 的内容，写后 hash 核对 == T blob（写法沿用 `svn_restore_local_only.rs` `restore_local_only`） | 已写的文件按 G4 写回，删 journal |
| G3 | 写 `pre_commit` 事件（`tsvn_inbox.rs` `write_event`，paths = F，`source` 见 4.5）；`svn commit`，参数沿用交付：`--depth=empty`、`-F` 消息文件 + `--encoding UTF-8`、`--with-revprop mygitclient:opid=<opid>`、`--` 后接 F | 按 `svn_sync_out.rs` `classify_commit_failure`：被拒 → G4 写回并报 svn 原话；结果未知 → G4 写回，journal 记「是否已提交未知」，交给恢复核对 |
| G4 | 写回：F 的每个文件，磁盘 == T blob 才写回 HEAD 内容；不等（提交期间有人改过）就不覆盖，列进报告并给「对比」按钮（HEAD 版本对磁盘） | 写不回的文件留在报告里；完整内容在分支 HEAD 里，不会丢 |
| G5 | 写 `post_commit` 事件（paths = F，revision = r）；删 journal；放锁；changelist `settle`，10 秒后 `recheck`（`svn_changelist.rs`）；触发一次自动跟进 | — |

### 4.4 中断恢复

- 启动或下一次同步操作发现 `GroupCommit` journal：F 的每个文件，磁盘 == T blob 就写回 HEAD blob；
  磁盘 == HEAD 不动；其他情况不动并报告。
- 判断提交有没有发生：`svn info` 看 F 的工作副本 revision 是否比 journal 记的新，或用 `svn log -r HEAD:<旧 rev>`
  按 `mygitclient:opid` revprop 找。已提交 → 补写 `post_commit` 事件；未提交 → 只恢复磁盘；拿不准 → 不写事件，
  交给跟进按基线映射推断（事件本来只是线索，`tsvn_inbox.rs` 模块头）。

### 4.5 和跟进的衔接

> **实现时修订（PR1 Task 0 实测）**：不写 TortoiseSVN 事件，改为按组提交自己的记录，跟进据此只换 S 的提交、其余提交在 F 上一律不换。原因与细节见 `plans/2026-12-17-svn-group-commit-pr1-decisions.md` 的 Task 0 一节；本节下面关于事件来源的第 1 条作废。

- **事件来源**：跟进按 Pre / Post 配对推断「本机在 t_commit 提交过哪些路径」（`tsvn_inbox.rs` `read_evidence`）。
  按组提交写的事件与钩子同格式，另加可选字段 `source: "group_commit"`（`serde(default)`，与 `warned` 同样做法，
  `EVENT_VERSION` 不变）。跟进照常当作本机提交处理，报告和诊断里能区分来源；旧版 jkk 读到时忽略该字段。
- **新基线** = 旧基线 + F 换成 T 的内容（revision r）。跟进把 `svn/base..HEAD` 重放上去，分支末端的树 == 提交前的 HEAD
  == 写回后的磁盘，跟进不用写磁盘。
- **F2 ① 的 `supersede_safe` 与 `blocked` 规则**：
  - 某条路径上，**第一个改到它的 U 之前**的 S 提交：三方合并结果 == SVN 版本，可以换，重放时等于没改。
  - U 的提交：合并结果 ≠ SVN 版本，不换，照常重放。
  - **在该 U 之后**的 S 提交：被 `blocked` 挡住，也不换，照常重放到「新基线 + 前面的 U」上。它的改动已经在基线里，
    多数情况重放成空；与前面的 U 相邻时会冲突。
- **风险**：上面最后一种，以及 U 原来夹在 S 中间、现在要接在 S 的内容之后，相邻改动都可能冲突。冲突时走现有冲突框：
  磁盘就是正确结果，「用磁盘上的内容跟进」（`svn_follow_disk.rs`）能一键解决。T0 用 fixture 实测这两种情形。

## 5. 依赖检查

只查一个方向：S（要提交的）有没有依赖 U（留在本地的）。U 依赖 S 不影响，先交 S 即可。
每一层都只报「T 比 HEAD、BASE 多出来的问题」，也就是拆分带来的新问题；项目里原有的告警两边都有，互相抵消。

| 层 | 查什么 | 工具 | 结论 | 没有工具时 |
|---|---|---|---|---|
| L0 文本依赖 | S 改了 U 加的行；S、U 改了同一行或相邻行 | `git merge-tree`（已有） | 拦 | 内置 |
| L1 语法 | 只含 S 的文件能不能解析（拆开后 `function` / `end` 不配对等） | tree-sitter（编进 jkk）+ 项目自带的 LuaJIT | 拦 | 只用 tree-sitter |
| L2 名字依赖 | S 新引用的名字只在 U 里定义 | tree-sitter 抽取 + `git grep` 定置信度 | 高置信：警告；低置信：提示 | 内置 |
| L3 LuaLS 差分 | T 里新出现的 `undefined-global`、参数个数不符等 | `lua-language-server --check` | 警告 | 跳过，注明「未检查」 |
| L4 项目约定 | 项目特有的定义 / 引用写法，例如 `class("Name", Base)` 用字符串定义类 | `ast-grep scan` + 规则文件 | 并入 L2 | 跳过，注明「未检查」 |

### 5.1 L0 文本依赖

预检第 2 步已经算出。报告给出文件、行号、冲突双方的提交（短 hash + 说明）。git 把相邻行也当冲突，没有真依赖也会拦，
这是安全方向的误报。现有测试里没有专门钉「相邻行被当冲突、拦在动任何文件之前」的用例，T1 补上（第 10 节用例 3）。

### 5.2 L1 语法

- F 里每个 `.lua` / `.cs` 分别解析 T、HEAD、BASE 三个版本。只有 T 出错、HEAD 和 BASE 都没错，才算拆分造成的。
- tree-sitter（tree-sitter-lua、tree-sitter-c-sharp）：看 `ERROR` / `MISSING` 节点，给行号。
- LuaJIT：用户项目运行时是 LuaJIT 2.1，项目自带同版本的 `luajit.exe`（2.1.0-beta3）。路径在 jkk 设置里按仓库填，
  jkk 代码不写死任何项目路径。
- 调用方式（实测）：内容从 stdin 传入，chunk 名走环境变量 `JKK_CHUNK`，只编译不执行：

  ```text
  luajit -e 'local s=io.read("*a") local f,e=loadstring(s,"="..(os.getenv("JKK_CHUNK") or "?")) if not f then io.stderr:write(e) os.exit(1) end'
  ```

  语法错误时退出码 1，stderr 形如 `main.lua:7: 'end' expected (to close 'function' at line 2) near '<eof>'`；
  内容里写 `os.exit(7)` 不会被执行；不需要临时文件。
- 不要把文件路径当位置参数传给 luajit，那样它会执行这个文件。也不用 `luajit -b`：这份 exe 在别的工作目录下报
  `jit.* modules not installed`。
- 不用本机的 luac 5.4：它认 5.3 起才有的 `//`、`&` 等写法，实测 `local a = 7 // 2` 它放行、LuaJIT 报错，会漏报。
- 裁决：配了 LuaJIT 时以它为准；tree-sitter 只在没配时兜底，或用来补行号。

### 5.3 L2 名字依赖（主力）

1. U 提供的名字 N_U：对 U 改过的每个文件，抽取 HEAD 版本和 T 版本的定义，HEAD 有、T 没有的名字只靠 U 存在。
   整文件对比，不需要把 hunk 映射到行。
2. S 新引用的名字 R_S：对 F 的每个文件，T 版本的引用减去 BASE 版本的引用。
3. 候选 = R_S ∩ N_U。
4. 置信度：每个候选在 T 树上跑 `git grep -w -F`（白名单内 `.lua`、`.cs`）。除了 S 自己新加的那几处，T 里再也找不到
   → 高置信（S 用了只有 U 才有的东西）；T 里别处也有（例如很多类都有 `Show`）→ 低置信，只提示。

- Lua 定义：`function a.b()`、`function a:b()`、`function g()`、`local function f()`、`X = …`（全局赋值）、`t.k = …`、
  表构造里的 `k = …`。Lua 引用：标识符、`.字段`、`:方法`。
- C# 定义：类、方法、属性、字段、枚举成员。Lua 里 `CS.命名空间.类型.成员` 的各段当作引用，跨语言按名字匹配（xLua 从 Lua 调 C#）。
- 实测：在用户项目 HEAD 树上（约 6000 个 `.lua`，70 余 MB）`git grep` 查 1 个名字 363 ms；5 个名字一次查 `.lua` + `.cs` 729 ms。

### 5.4 L3 LuaLS 差分诊断

- 不能全量检查：对项目 Lua 目录直接跑 `--check`，预载 5000 余个文件只用 22 秒，但逐个文件诊断 15 分钟还没跑完一半（超时被停），
  内存约 5 GB。
- 做法：库模式。只诊断要提交的文件，项目其余部分当「库」：库里的文件只建索引、提供定义，不做诊断。
  1. 把 HEAD 树的 Lua 目录导出到临时目录（`git archive` 或 `checkout-index --prefix`，不碰工作副本），按 HEAD 树 OID 缓存。
  2. 建一个小工作区，只放 F 里的 `.lua`；`.luarc.json` 从项目复制（`runtime.version` 已是 LuaJIT），
     把 `workspace.library` 改成导出目录（去掉 F 里的文件，免得定义重复）。
  3. 跑 `lua-language-server --check=<小工作区> --checklevel=Warning --check_format=json --check_out_path=<文件>`，得到 HEAD 版本的诊断。
  4. 把小工作区里的文件换成 T 版本，库里 U 改过的文件也换成 T 版本（让 U 新加的定义消失），再跑一次。
  5. 只报 T 有、HEAD 没有的诊断（按文件 + code + 消息比，行号按 diff 映射）。
- 结果按「HEAD 树 OID + S 的提交集合」缓存，确认框反复开关不重跑。
- 实测（用户项目，工作区放 2 个文件，库为整个 Lua 目录）：一次 26–32 秒，内存峰值约 3.2 GB。两次合计约 1 分钟，顺序跑，不同时占两份内存。
- 合成文件实测库模式的语义：库里的文件不出诊断（Hint 级也没有）；库里的定义能被工作区引用到；
  U 新加全局函数、S 调用它 → T 版本报 `undefined-global`，HEAD 版本 0 条。
- 输出形状（实测）：有问题时退出码 1，JSON 是「文件 URI → 诊断数组」；没问题时退出码 0，JSON 是 `[]`。
  `.luarc.json` 里的路径要用正斜杠。
- 能力边界：U 给全局表加字段、S 调这个字段 → 不报；S 调 `self.view:NewMethod()` → 不报。这两种靠 L2。
- 没采用的：常驻 LSP 服务（`didOpen` 覆盖内容、按需拉诊断），预热后每次只要几秒，但要常驻约 3 GB 内存，还要在 jkk 里实现
  LSP 客户端。等库模式的 1 分钟确实嫌慢再做。

### 5.5 L4 ast-grep 项目约定规则

- 为什么要：项目用 `local Foo = class("Foo", Base)` 定义类，类名以字符串登记成全局。LuaLS 认不出，项目的 `.luarc.json`
  因此手工列了大量 `diagnostics.globals`；L2 只认语法上的定义，也认不出。规则文件让这类约定不改 jkk 代码就能加进来。
- 做法：规则文件放在 jkk 的仓库配置里（不进 SVN），每条规则用 `metadata.role` 标 `define` 或 `reference`，用 `$NAME`
  捕获名字（去掉引号）。jkk 对 T、HEAD、BASE 三个版本的相关文件跑
  `ast-grep scan --rule <文件> --json=stream --include-metadata`，结果并入 L2 的 N_U 与 R_S。
- 实测（ast-grep 0.51.3）：下面这条规则在合成文件上抓到 `"Panel"`，输出里带 `ruleId` 和 `metadata`；
  `-p 'function $T.$N($$$A) $$$B end'` 抓到 `Util.NewFromB`，`-p '$O:$N($$$A)'` 抓到 `self.view:NewMethodFromB`。

```yaml
id: class-define
language: lua
rule:
  pattern: class($NAME, $$$REST)
metadata:
  role: define
```

### 5.6 结果怎么展示

| 档 | 来源 | 确认框行为 |
|---|---|---|
| 拦 | L0、L1 | 提交按钮不可用，列出文件、行号、相关提交 |
| 警告 | L2 高置信、L3 | 列出「S 的哪一行用了哪个名字，它在 U 的哪个提交里定义」，勾选「我确认没有依赖」才能提交 |
| 提示 | L2 低置信 | 折叠显示条数，可展开 |
| 未检查 | 工具没装或超时 | 写明哪一层没查、为什么，例如「没装 lua-language-server，L3 未检查」 |

确认框还提示：提交期间（几秒）先别让 agent、IDE 或游戏热重载碰这些文件。

## 6. 新增依赖

| 依赖 | 类型 | 用途 | 没有时 |
|---|---|---|---|
| tree-sitter | Rust crate | L1、L2 解析 | 必需 |
| tree-sitter-lua | Rust crate（C 语法，构建时由 cc 编译） | Lua 语法 | 必需 |
| tree-sitter-c-sharp | Rust crate | C# 语法与定义 | 必需 |
| LuaJIT 2.1 | 外部可执行文件（项目自带） | L1 精确语法 | 只用 tree-sitter |
| lua-language-server | 外部可执行文件 | L3 | L3 跳过 |
| ast-grep | 外部可执行文件 | L4 | L4 跳过 |

- 三个 crate 按 AGENTS.md §1.2 需要用户确认（第 11 节待决项 5）。替代方案：L2 改用 ast-grep 内置规则，不引入 crate，
  代价是没装 ast-grep 时主力的 L2 也查不了。推荐保留 tree-sitter。
- crate 版本在实现时锁定，并确认核心库与语法 crate 的 ABI 兼容（不兼容时 `Parser::set_language` 返回错误，要在测试里覆盖）。
  构建多一步 C 编译，release workflow 的 windows-latest 自带 MSVC。
- 外部工具不随 jkk 分发：默认从 PATH 找，设置里可改路径。

## 7. 和交付的关系

交付保持不变。按组提交是另一个入口，不复用交付的 journal flow 与两道门槛；复用的只有底层函数
（`commits_between`、`replay_onto`、`commit_targets`、`classify_commit_failure`、`restore_local_only` 的写法、changelist 记录与补挂）。

## 8. 为什么这么做是安全的

1. **空目标**：F 为空直接拒绝；`svn commit` 的 `--` 之后至少一个路径，并带 `--depth=empty`。有专门的测试断言此时没有起 svn 进程。
2. **不多交**：F 里每个文件的基线与工作副本逐文件一致（revision 与内容），否则先跟进、再不一致就拒绝；
   交上去的只有 T − BASE，不会捎带或退掉别人的改动。
3. **只写 F**：磁盘写入只发生在 F 上；写之前核对 == HEAD，写回之前核对 == T。任何一步不等就不写，完整内容在分支 HEAD 里，可以取回。
4. **换行**：沿用 `restore_local_only` 的写法，没有换行规则的仓库在预检就拒绝，不会把整个文件的行尾改掉交上去。
5. **不动 git 历史和索引**：提交过程只写 F 的工作区文件；分支由之后的跟进移动，跟进有自己的 journal。
6. **提交被拒**：服务器没变，磁盘写回，回到提交前的状态。
7. **和其他流程互斥**：持同步锁；journal 存在时 changelist 补挂等会跳过（`svn_changelist.rs` `flow_in_progress`）。
8. **提交那几秒的外部修改**：写回前的核对兜住，不覆盖；报告里给对比按钮。

## 9. 实现任务与工作量

| Task | 内容 | 产出 | 估时 |
|---|---|---|---|
| T0 实测 | fixture：部分提交后跟进；U 夹在 S 中间、S 在 U 之后时跟进是否冲突；`svn status -u` 与 `svn info` 在混合工作副本里的输出；在开发机上复测 LuaLS 库模式的耗时 | 决策日志 | 0.5 天 |
| T1 分组与预检 | 分组、T、F、逐文件基线核对与自动跟进、换行规则前置、磁盘核对、过期检查、L0 | 后端模块（暂名 `svn_group_commit.rs`）+ 集成测试 | 1 天 |
| T2 提交流程 | G1–G5、journal 新 flow、中断恢复、事件（含 `source` 字段）、changelist | 同上 + 命令 | 2 天 |
| T3 前端 | 分组列表、确认框（新弹框要加布局场景）、结果报告 | 组件 + store + vitest + `test:layout` | 1 天 |
| T4 L1 语法 | tree-sitter Lua / C#、LuaJIT 差分、LuaJIT 路径设置 | 后端模块 + 测试 | 0.5 天 |
| T5 L2 名字依赖 | 定义 / 引用抽取、`git grep` 定置信度 | 同上 | 1 天 |
| T6 L3 LuaLS | 导出 HEAD 树并缓存、库模式小工作区、两次检查、差分、结果缓存、超时与取消 | 同上 | 1 天 |
| T7 L4 ast-grep | 规则加载、扫描、并入 L2 | 同上 | 0.5 天 |
| T8 review | 每个 PR 一次独立 review、修复、两侧全量测试 | — | 0.5–1 天 |

合计约 8–8.5 天。PR 拆分：PR1 = T0–T3，能用的按组提交，只有 L0（约 4.5 天）；PR2 = T4–T5（约 1.5 天）；PR3 = T6–T7（约 1.5 天）。

## 10. 验收用例

全部在临时 fixture 仓库（SVN 服务器 + 混合仓库）里跑，参照 `src-tauri/tests/fixtures.rs`。

| # | 场景 | 期望 |
|---|---|---|
| 1 | `main.lua`：A 改 1–5 行，B 改 20–25 行，提交 A | 服务器只有 A；磁盘仍是 A + B；跟进后分支只剩 B 的提交，末端树 == 提交前 HEAD |
| 2 | A 改了 B 新加的行 | 预检拦（L0）；磁盘、服务器、journal 都没变 |
| 3 | A、B 改相邻行 | 预检拦（L0，已知误报），拦在动任何文件之前 |
| 4 | F 里某文件已被同事改过（过期） | 预检拦，什么都没动 |
| 5 | F 里某文件有没提交进 git 的改动 | 预检拦 |
| 6 | G3 期间（探针）改了 F 里某个文件 | 该文件不写回、报告列出；其他文件写回；HEAD 内容可从分支取回 |
| 7 | `svn commit` 被拒 | 服务器没变；磁盘写回；journal 删除 |
| 8 | G2 之后、G3 之后各模拟一次崩溃 | 重开后磁盘恢复；已提交的补写事件，跟进认出 |
| 9 | 组里没有净改动（F 为空） | 拒绝，没有起 svn 进程 |
| 10 | A 新增了文件 | `svn add` 后提交；B 的改动不受影响 |
| 11 | 组里有删除 | v1 拒绝 |
| 12 | 仓库是混合版本（floor 之外有若干文件在更新的 revision），F 里的文件基线与工作副本一致 | 正常提交，不要求单一 revision |
| 13 | TortoiseSVN 刚单独更新了 F 里某个文件，跟进还没跑 | 预检先自动跟进，再重算后提交；服务器上只有 A 的改动，同事在中间 revision 的改动没被退掉 |
| 14 | F 里某文件 revision 相同、内容与基线不同（目录被复制回旧版本） | 跟进后仍不一致则拒绝并列出 |
| 15 | 仓库没有换行规则 | 预检拒绝，什么都没动 |
| 16 | 提交顺序 S1 → U1 → S2，都改 `main.lua` | 服务器是 S1 + S2；跟进后分支只剩 U1，末端树 == 提交前 HEAD；相邻冲突时走冲突框，「用磁盘上的内容跟进」能解决 |
| 17 | L1：拆分后少了 `end` | 拦，给行号 |
| 18 | L2：A 调 `Util.NewFromB`（只在 B 里定义）；A 调 `Show`（别处也有） | 前者高置信警告；后者低置信提示 |
| 19 | L3：A 用了 B 新加的全局函数 | 警告；没装 LuaLS 时显示「L3 未检查」 |
| 20 | L4：A 用了 B 用 `class("X", Base)` 新定义的类 | 警告 |

## 11. 决定（2026-12-17 用户确认，全部按推荐）

| # | 问题 | 决定 |
|---|---|---|
| 1 | 分组约定 | commit 说明首行前缀「`[组名]`」；未分组在列表里明显标出。agent 的说明文件里加一句 |
| 2 | L1 语法错误 | 硬拦，不允许强制提交（只报拆分新造成的错误） |
| 3 | L3 何时跑 | 确认框打开就在后台自动跑，结果按 HEAD 树 + S 缓存；跑完之前可选「不等了，直接提交」；设置里给开关 |
| 4 | 删除、改名 | v1 不支持，提示用 TortoiseSVN |
| 5 | 新 crate | 同意引入 tree-sitter、tree-sitter-lua、tree-sitter-c-sharp（PR2） |

## 12. 相对使用报告初稿的修订

| 修订 | 原因 |
|---|---|
| 预检加「F 的基线与工作副本逐文件一致（revision + 内容），不一致先自动跟进」 | 初稿没有这一条；TortoiseSVN 刚操作过、跟进还没跑时，会把中间 revision 的改动退掉 |
| 4.5 写明 `supersede_safe` 的 `blocked` 规则 | 初稿说「S 的提交可以换成 SVN 版本」，只对第一个改到该路径的 U 之前的 S 成立 |
| 前置加换行规则 | `restore_local_only` 在没有换行规则时拒绝，初稿没列 |
| 事件加 `source` 字段，恢复时可按 opid revprop 找提交 | 跟进默认事件来自 TortoiseSVN，需要能区分 |
| 5.1 去掉对 `svn_sync_out.rs` 一处行号的引用 | 初稿说那是相邻行冲突的测试，实际是 `sync_out_not_fast_forward` 的报错文案；改为 T1 补测试 |
| 确认框提示热重载；L3 结果缓存 | 提交窗口的外部读取；避免反复占 3 GB 内存 |
| T2 1.5 → 2 天；新增用例 12–16；待决项 5 | 中断恢复与崩溃探针用例工作量；覆盖新增的预检与跟进情形；新 crate 需确认 |
| 代码引用改为函数名、去掉行号；真实 revision 号、本地路径、项目内部文件名改为占位或泛化 | 行号会漂移；AGENTS.md §11.1 |
