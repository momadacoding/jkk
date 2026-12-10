# C1a「混合版本基线 + 跟进」手工测试指引

**对应分支：`worktree-svn-mixed-baseline-c1a`（PR：momadacoding/jkk 第 98 号）。** 配套
`docs/superpowers/plans/2026-10-31-svn-mixed-baseline-c1a.md` 与同目录的 `-decisions.md`，
设计见 `docs/superpowers/specs/2026-10-30-svn-mixed-revision-baseline-analysis.md`。

> 这份文档假设你**没看过这期的代码**，照着从上往下做就行。
> 所有 PowerShell 代码块都能**原样复制粘贴**，不需要手工替换任何占位符。

## 这一期验的是什么

在 TortoiseSVN 里只提交、不更新，或者只对子目录局部更新之后，切回 jkk，顶部出现黄色横幅
「SVN 侧有 N 个文件有新内容」，点「跟进」，基线就推进到各文件的真实 revision。跟进之后：

- 「本地改动」里只剩还没提交到 SVN 的改动，同事的改动不算到你头上；
- 暂存区里的中间版本、分支上的中间 commit 自动让位给你已提交的最终版；
- 同事的改动与你的暂存做三方合并；
- 其他分支（feature）一起跟上，冲突的标「落后基线」，切过去时走「手动跟进」；
- Local-Only 补丁不会被吞掉，带上服务器时会告警；
- 跟进本身不写工作区里的任何文件。

新增的 Tauri 命令（`svn_follow`、`svn_follow_continue`、`svn_follow_manual`、`svn_follow_mark`、
`svn_wc_db_stamps`、`svn_branches_behind`、`svn_get_user`、`svn_set_user`）参数名的
`snake_case` ↔ `camelCase` 转换**没有编译期检查**（`AGENTS.md` §7.3），自动化测试只钉到了命令函数层。
场景 1 走通就证明 `svn_follow`、`svn_wc_db_stamps`、`svn_follow_mark`、`svn_set_user` 接对了；其余命令在各自场景里验证。

## 状态

| 项 | 状态 |
|---|---|
| 自动化验证（`cargo test` 1474 过、`pnpm test` 998 过、`pnpm build`、`fmt`、`clippy`） | ✅ 2026-11-01，见决策日志 |
| 下面的真实窗口场景 | ✅ 2026-11-01 场景 1–12、14、15 全部通过；场景 13 已并入 C1h E2E（`2026-11-02-svn-c1h-tsvn-hooks-e2e.md` 场景 2，2026-11-02 通过）。由 Claude 在 `pnpm tauri dev` 真实窗口里驱动：WebView2 远程调试端口点按钮、读界面，「离开 / 点回应用」用系统调用真实切换前台窗口 |

⚠️ **没跑的别勾。** 空着是如实，勾上是谎报。

- [x] 场景 1：只提交、不更新 → 横幅 → 跟进 → 「本地改动」只剩没提交的；填「我的 SVN 用户名」
- [x] 场景 2：暂存了中间版本，提交的是最终版 → 中间版本的暂存被丢弃
- [x] 场景 3：commit 了好几个中间版本，提交的是最终版 → 中间 commit 被收掉
- [x] 场景 4：子目录局部更新 → 同事的改动进基线、与你的暂存合并；没改内容的文件不报
- [x] 场景 5：stash → 修 bug 提交 → 跟进 → stash 照常放回
- [x] 场景 6：feature 分支 → 在 work 上修 bug 提交 → 跟进后 feature 一起跟上
- [x] 场景 7：feature 与提交冲突 → 标「落后基线」→「切换并手动跟进」→ 解冲突 → 继续
- [x] 场景 8：「仅切换」到落后分支 → 横幅「当前分支落后基线」→ 跟进 → 转手动跟进
- [x] 场景 9：Local-Only 补丁 + 「提交后恢复」只提交功能改动 → 不告警、补丁还在；整文件提交 → 告警
- [x] 场景 9B：跟进后自动把 Local-Only 补丁放回磁盘 → 磁盘带回补丁、git 干净；磁盘有自己的编辑时不写（2026-11-13 agent 经 CDP 驱动真实窗口跑过；修正了清单里漏的「commit 之后先点回应用」）
- [x] 场景 9C：提交 SVN 前去掉补丁 → 自动跟进直接完成并放回；同事改过的不自动放回、横幅「缺 Local-Only 补丁」放回 / 不放回（2026-11-13 同上；修正了同事那一步会造出空 commit 的命令）
- [x] 场景 10：只提交删除 → 跟进后记成墓碑
- [x] 场景 11：SVN 操作进行中切回 jkk → 「SVN 正在更新…」
- [x] 场景 12：周一根目录整体更新 → 跟进后基线回到单值旧格式
- [x] 场景 14（接在 12 之后）：暂存 / 改了没暂存 / 新增文件，经过跟进、手动跟进、工具栏 Stash 都还在
- [x] 场景 15（接在 14 之后）：切分支时的新增文件——跟着走、撞名被拒、同事的新文件在落后分支上被删后由手动跟进放回
- [x] 场景 13（可选）：用真的 TortoiseSVN 重走场景 2 → 已并入 C1h E2E 场景 2，那里的判定走钩子事件；没有钩子时带暂存走这条路没有单独跑

---

## 0. 准备

整个过程开**两个** PowerShell 窗口，加上应用本身，下文按用途称呼：

| 窗口 | 用途 |
|---|---|
| **应用窗口** | 跑 `pnpm tauri dev`，别的不干 |
| **操作窗口** | 造 fixture、扮演你自己在 TortoiseSVN 里提交、扮演同事提交、改文件、查结果 |

⚠️ 按 `AGENTS.md` 开篇的最高优先级约束，这份清单里的 git / svn 写操作**只能在临时 fixture 里做**。
**不要拿真实的 Unity 工程或任何真实的 SVN 工作副本来跑这份清单。** fixture 是 `%TEMP%` 下一个一次性的
SVN 仓库，跑完整个目录删掉。

### 0.1 起应用（应用窗口）

```powershell
cd C:\Users\liuhao\workspace\dev\Dev\mygitclient\.claude\worktrees\svn-mixed-baseline-c1a
pnpm tauri dev
```

> ⚠️ **必须在这个 worktree 里跑，不是主仓库。** 主仓库的 `master` 上没有这一期的代码。

### 0.2 造 fixture（操作窗口）

```powershell
cd C:\Users\liuhao\workspace\dev\Dev\mygitclient\.claude\worktrees\svn-mixed-baseline-c1a
pwsh -File scripts\e2e-svn-fixture.ps1
```

脚本在 `$env:TEMP\phase1c_xxxxxxxx\` 下建一个 SVN 仓库、**你的**工作副本 `wc1` 和**同事的**工作副本 `wc2`，
服务器停在 r1。

### 0.3 定义辅助函数（操作窗口，一次性粘贴）

```powershell
$fix = Get-ChildItem $env:TEMP -Directory -Filter 'phase1c_*' |
    Sort-Object CreationTime -Descending | Select-Object -First 1
if (-not $fix) { throw '没找到 fixture，先做 0.2' }
# 0.2 失败时，「最新的 phase1c_*」会是以前留下的旧 fixture，接着往下做会改坏它
if ($fix.CreationTime -lt (Get-Date).AddMinutes(-30)) {
    throw "最新的 fixture $($fix.Name) 是 $($fix.CreationTime) 建的，不是刚才 0.2 建的。先确认 0.2 成功了"
}
$WC = Join-Path $fix.FullName 'wc1'
$WC2 = Join-Path $fix.FullName 'wc2'
function Wc([string]$rel, [string]$content) {
    $p = Join-Path $WC $rel
    New-Item -ItemType Directory -Force (Split-Path $p) | Out-Null
    [IO.File]::WriteAllText($p, $content)
}
function Colleague([string]$rel, [string]$content) {
    svn update -q --non-interactive $WC2
    $p = Join-Path $WC2 $rel
    $isNew = -not (Test-Path $p)
    New-Item -ItemType Directory -Force (Split-Path $p) | Out-Null
    [IO.File]::WriteAllText($p, $content)
    if ($isNew) { svn add -q --parents --non-interactive $p }
    # --no-auth-cache：file:// 也会缓存用户名，不加的话之后 SvnCommit 的作者全变成 colleague
    svn commit -q --non-interactive --no-auth-cache --username colleague -m "colleague $rel" $WC2
    if ($LASTEXITCODE -ne 0) { throw 'svn commit 失败' }
}
function SvnCommit([string[]]$rels) {
    # @(...)：只有一个文件时管道结果是字符串，@paths 会把它拆成一个个字符传给 svn
    $paths = @($rels | ForEach-Object { Join-Path $WC $_ })
    # 显式带用户名：万一缓存里已经是 colleague（旧版辅助函数留下的），也不会记错作者
    svn commit -q --non-interactive --username $env:USERNAME -m "me: $($rels -join ', ')" @paths
    if ($LASTEXITCODE -ne 0) { throw 'svn commit 失败' }
}
function G { git -C $WC @args; if ($LASTEXITCODE -ne 0) { throw "git $args 失败" } }
function Base { git -C $WC log -1 --format=%B svn/base }
"WC = $WC"; "WC2 = $WC2"; "我的 SVN 用户名 = $env:USERNAME"
```

| 函数 | 扮演什么 |
|---|---|
| `Wc 路径 内容` | 你在 IDE 里改了一个文件（不写 BOM） |
| `SvnCommit 路径...` | **你在 TortoiseSVN 里只勾这几个文件提交**。作者是你的 Windows 登录名（`file://` 仓库就这么记） |
| `Colleague 路径 内容` | 同事在他的机器上改了一个文件并提交，作者是 `colleague` |
| `G ...` | 在 `wc1` 里跑 git，失败就抛错 |
| `Base` | 看当前基线 commit 的说明（记账写在这里） |

> 这些定义只在当前 PowerShell 会话里有效。**操作窗口别关。**

### 0.4 再铺几个模块，模拟 Unity 工程的目录（操作窗口）

```powershell
Wc 'Code/ModA/B1.cs' 'class B1 {}'
Wc 'Code/ModA/B2.cs' "// B2`nint l2;`nint l3;`nint l4;`nint l5;`n"
Wc 'Code/ModB/M1.cs' 'class M1 {}'
Wc 'Code/ModB/M2.cs' 'class M2 {}'
svn add -q --parents --non-interactive (Join-Path $WC 'Code/ModA') (Join-Path $WC 'Code/ModB')
svn commit -q --non-interactive -m 'modules' $WC
svn update -q --non-interactive $WC
svn info --show-item revision $WC
```

最后一行应当是 `2`：服务器在 r2，`wc1` 整体在 r2。

### 0.5 初始化成混合仓库（应用里）

在应用里打开 0.3 打印的 `WC` 路径（`...\wc1`），走完初始化向导：**白名单填 `Code/`，扩展名用默认的 `.cs`**。
走完之后停在 `work` 分支上，没有横幅。

```powershell
if (-not (Test-Path (Join-Path $WC '.git'))) { throw '还没初始化，先做 0.5' }
Base
```

最后一行应当是 `git-svn-id: file:///.../repo@2 <uuid>`：单值的旧格式。

### 0.6 界面怎么发现变化

| 变化 | 界面靠什么发现 | 应当在多久内反映出来 |
|---|---|---|
| 在操作窗口里提交（`SvnCommit` / `svn update`） | **点回应用窗口的那一刻**：比较 `.svn/wc.db` 的时间戳，变了才去问 `svn status` | 点回去后 1～3 秒 |
| 在操作窗口里改文件 | 文件监听（300ms 去抖） | 约 1 秒 |
| 跟进 / 手动跟进结束 | 后端结束时补发一次刷新 | 立刻 |

**本期最重要的一个习惯：** 下面每个场景里「点回应用窗口」都是一个真实的步骤，不是可有可无的。
点操作窗口的那一刻（应用失焦），jkk 会给当前分支和暂存区拍一份快照；点回应用（得焦）才会去检查 SVN。
「中间版本自动让位」靠的就是这份快照。

---

## 场景 1：只提交、不更新

**造现场（操作窗口）：** 改了 A 和 D，只在 TortoiseSVN 里提交 A。

```powershell
Wc 'Code/A.cs' 'class A { int mine1; }'
Wc 'Code/Deep/D.cs' 'class D { int wip1; }'
SvnCommit 'Code/A.cs'
```

**操作（应用）：** 点一下应用窗口。

**应该看到：**

- 1～3 秒内顶部出现**黄色**横幅 **「SVN 侧有 1 个文件有新内容」**，列出 `Code/A.cs`、`r3`、作者是你的登录名；
- 横幅上**只有一个**按钮 **「跟进」**，没有「体检基线」「重建基线」；
- 此刻「本地改动」里同时有 `Code/A.cs` 和 `Code/Deep/D.cs`：A 已经在 SVN 上了，基线还没跟上。

**操作（应用）：** 点「跟进」。

**应该看到：**

- 按钮在执行中变灰，不能连点；
- 弹出 **「跟进完成」**：「跟进的文件」一节按作者列出 `Code/A.cs`；
- 弹框页脚「判定依据」下面有一行 **「跟进用时 N 秒」**（2026-11-14 起；报告不等界面刷新完就弹，
  大工作副本上横幅可能在报告后面晚一两秒才消失）；
- 弹框里有一行 **「我的 SVN 用户名」** 输入框（`file://` 仓库没法自动探测，所以会出现）。
  填入 0.3 最后一行打印的登录名（例如 `ken`），保存，再点「知道了」。

**核对（操作窗口）：**

```powershell
G status --short
Base
Get-Content (Join-Path $fix.FullName 'wc1\.git\mygitclient.json') | Select-String svnUser
```

依次应当是：

- 只有一行 ` M Code/Deep/D.cs`——A 不再算你的本地改动；
- 基线说明里有 `Svn-Base-Floor: 2` 和 `Svn-Base-Rev: 3 Code/A.cs`，**没有** `git-svn-id` 行（混合版本的新格式）；
- `"svnUser": "ken"`（你的登录名）。

**看到别的说明：**

| 现象 | 含义 |
|---|---|
| 点回应用后没有横幅，要重开标签页才有 | 焦点检测没接上（`svn_wc_db_stamps` 的 invoke 写错，或焦点监听没挂）——打开 devtools 看 console |
| 横幅是红色「工作副本处于多个 revision」 | 跑的不是这个 worktree 的代码 |
| 点「跟进」没反应，或报参数缺失 | `svn_follow` 的 invoke 名或参数名写错——看 devtools console |
| 弹框里没有用户名输入行 | `svn_get_user` 没接上 |
| 保存用户名后报错 | `svn_set_user` 的参数名（`user`）不对 |
| `G status` 里还有 `Code/A.cs` | 跟进没把 A 收进基线 |

---

## 场景 2：暂存了中间版本，提交的是最终版

你的日常用法：改一版、暂存，再改、看 diff，最后在 TortoiseSVN 里提交最终版。

**造现场：**

1. **操作窗口：**

   ```powershell
   Wc 'Code/A.cs' 'class A { int v1; }'
   ```

2. **应用：** 点回应用窗口，在「本地改动」里**暂存** `Code/A.cs`。
3. **操作窗口**（点进来的这一刻，jkk 记下快照：A 的暂存版本是 v1）：

   ```powershell
   Wc 'Code/A.cs' 'class A { int v2; }'
   SvnCommit 'Code/A.cs'
   ```

**操作（应用）：** 点回应用窗口 → 横幅「SVN 侧有 1 个文件有新内容」→ 点「跟进」。

**应该看到：** 「跟进完成」弹框里有 **「丢弃的暂存」** 一节，列出 `Code/A.cs`，并说明旧暂存区备份在
`refs/mygitclient/follow/...` 里能找回。

**核对（操作窗口）：**

```powershell
G status --short
G diff --cached --name-only
Get-Content (Join-Path $WC 'Code/A.cs')
```

依次应当是：只有 ` M Code/Deep/D.cs`；空（没有任何暂存）；`class A { int v2; }`。

**看到别的说明：**

| 现象 | 含义 |
|---|---|
| A 出现在「拿不准的暂存」里，暂存还在 | 失焦时没写快照（`svn_follow_mark` 没接上，或写快照的条件判错了），或场景 1 的用户名没存上 |
| A 出现在「合并的暂存」或「丢失的暂存」里 | 作者判断没认出是你 |

---

## 场景 3：commit 了好几个中间版本，提交的是最终版

**造现场：** 每一步都要在两个窗口之间切换，因为快照是在你离开应用的那一刻拍的。

1. **操作窗口：** `Wc 'Code/ModA/B1.cs' 'class B1 { int w1; }'`
2. **应用：** 点回应用，暂存 `Code/ModA/B1.cs`，提交说明写 `wip1`，点提交。
3. **操作窗口：** `Wc 'Code/ModA/B1.cs' 'class B1 { int w2; }'`
4. **应用：** 暂存 `Code/ModA/B1.cs`，提交说明写 `wip2`，点提交。
5. **操作窗口：**

   ```powershell
   Wc 'Code/ModA/B1.cs' 'class B1 { int final3; }'
   SvnCommit 'Code/ModA/B1.cs'
   ```

**操作（应用）：** 点回应用 → 横幅 → 点「跟进」。

**应该看到：** 「跟进完成」弹框里有 **「丢弃的 commit」**，列出 2 个（`wip1`、`wip2` 的 OID 前 10 位），
以及「换成 SVN 版本的路径」。

**核对（操作窗口）：**

```powershell
G log --oneline svn/base..HEAD
Get-Content (Join-Path $WC 'Code/ModA/B1.cs')
G status --short
```

依次应当是：空（分支上没有自己的 commit 了）；`class B1 { int final3; }`；只有 ` M Code/Deep/D.cs`。

**看到别的说明：**

| 现象 | 含义 |
|---|---|
| 弹出「跟进遇到冲突」 | 中间 commit 没被认成「已被你更晚的提交取代」：快照没写，或 commit 不是快照 HEAD 的祖先 |
| `wip1`、`wip2` 还在 `svn/base..HEAD` 里 | 同上 |

---

## 场景 4：子目录局部更新

同事改了模块 A，你只更新了 `Code/ModA`。同时你自己暂存了 B2 的另一处改动。

**造现场：**

1. **操作窗口：**

   ```powershell
   Wc 'Code/ModA/B2.cs' "// B2`nint l2;`nint l3;`nint l4;`nint mine5;`n"
   ```

2. **应用：** 点回应用，暂存 `Code/ModA/B2.cs`。
3. **操作窗口：**

   ```powershell
   Colleague 'Code/ModA/B2.cs' "// B2 by colleague`nint l2;`nint l3;`nint l4;`nint l5;`n"
   Wc 'Code/ModB/M1.cs' 'class M1 { int local4; }'
   svn update -q --non-interactive (Join-Path $WC 'Code/ModA')
   svn status -v (Join-Path $WC 'Code/ModA')
   ```

   `svn status` 里 B1、B2 的节点 revision 都被推到了最新（局部更新会推高整个目录），但只有 B2 的内容真的变了。

**操作（应用）：** 点回应用。

**应该看到：** 横幅「SVN 侧有 1 个文件有新内容」，**只列 `Code/ModA/B2.cs`**，作者 `colleague`。
`Code/ModA/B1.cs` 不在列表里。点「跟进」→「跟进完成」里有「合并的暂存：`Code/ModA/B2.cs`」，
「跟进的文件」按作者分组，`colleague` 下是 `Code/ModA/B2.cs`。

**核对（操作窗口）：**

```powershell
G diff --cached Code/ModA/B2.cs
G show svn/base:Code/ModA/B2.cs
G status --short
```

- 暂存区的 diff **只有** `l5` → `mine5` 这一处，不含同事改的第一行（同事的改动不算到你头上）；
- 基线里的 B2 第一行是 `// B2 by colleague`；
- `status` 里有 `M  Code/ModA/B2.cs`（已暂存）、` M Code/Deep/D.cs`、` M Code/ModB/M1.cs`。

**看到别的说明：**

| 现象 | 含义 |
|---|---|
| 横幅里也列了 `Code/ModA/B1.cs` | 判定还在看节点 revision，没改看最后修改 revision（E12） |
| 暂存的 diff 里有同事的那一行 | 暂存没做三方合并，同事的改动被算成了你的 |
| B2 出现在「丢失的暂存」里 | 三方合并判成了冲突（两处改动隔了 3 行，不该冲突） |

**收尾（操作窗口）：** 把暂存的 B2 提交到 git，下一个场景从这里开始。

```powershell
G commit -qm 'e2e 4 B2'
```

---

## 场景 5：stash 去修 bug，回来继续

这一步在操作窗口里用命令做（只在 fixture 里）。工具栏上的 Stash 按钮在场景 14C 里单独验
（第 99 号 issue 之后它默认连新增文件一起收）。

**造现场（操作窗口）：**

```powershell
G stash push -q -m 'e2e5 wip'
G status --short
Wc 'Code/A.cs' 'class A { int fix5; }'
SvnCommit 'Code/A.cs'
```

`stash push` 之后 `status` 应当是空的。

**操作（应用）：** 点回应用 → 横幅 → 点「跟进」→「跟进完成」。

**核对（操作窗口）：**

```powershell
G stash pop -q
G status --short
Get-Content (Join-Path $WC 'Code/A.cs')
```

`stash pop` 不报冲突；`status` 里回来 ` M Code/Deep/D.cs` 和 ` M Code/ModB/M1.cs`；A 是 `class A { int fix5; }`。

**收尾（操作窗口）：** 把剩下的改动提交到 git，后面切分支要干净的工作区。

```powershell
G commit -qam 'e2e 5 leftovers'
```

---

## 场景 6：feature 分支跟着 bugfix 走

**造现场（操作窗口）：** 开 feature 分支改 M1，回到 work 修 bug 并在 TortoiseSVN 里提交。

```powershell
G switch -q -c feature
Wc 'Code/ModB/M1.cs' 'class M1 { int feature6; }'
G commit -qam 'feature M1'
G switch -q work
Wc 'Code/A.cs' 'class A { int fix6; }'
SvnCommit 'Code/A.cs'
```

**操作（应用）：** 点回应用 → 横幅 → 点「跟进」。

**应该看到：** 「跟进完成」里有 **「移动的分支：feature」**；左侧分支列表里 `feature` **没有**「落后基线」标记。

**核对（操作窗口）：**

```powershell
git -C $WC merge-base --is-ancestor svn/base feature; $LASTEXITCODE
```

应当是 `0`：feature 已经在新基线上。

**接着（应用）：** 在分支列表里切到 `feature`。不弹任何确认框，切完之后：

```powershell
svn status (Join-Path $WC 'Code')
```

列出 `M ... Code\ModA\B2.cs`、`M ... Code\Deep\D.cs`、`M ... Code\ModB\M1.cs` 三行——它们在场景 4、5 收尾时提交进了 git，但没提交到 SVN，对 SVN 来说本来就是已修改。
**关键是没有 `Code\A.cs`**：A 没有显示成「已修改」，切分支没有把旧的 A 写回磁盘。

**收尾（应用）：** 切回 `work`。

**看到别的说明：**

| 现象 | 含义 |
|---|---|
| `feature` 上有「落后基线」 | 其他分支没在对象层跟着重放 |
| 切到 feature 后 `svn status` 里有 `M Code\A.cs` | feature 没跟上，切分支把旧内容写回了磁盘——这正是本期要杜绝的 |

---

## 场景 7：feature 与提交冲突 →「切换并手动跟进」

**造现场（操作窗口）：** feature 上也改了 A，然后在 work 上修 bug、提交了不一样的 A。

```powershell
G switch -q feature
Wc 'Code/A.cs' 'class A { int feat7; }'
G commit -qam 'feature A'
G switch -q work
Wc 'Code/A.cs' 'class A { int fix7; }'
SvnCommit 'Code/A.cs'
```

**操作（应用）：** 点回应用 → 横幅 → 点「跟进」。

**应该看到：**

- 「跟进完成」里有 **「落后的分支」**，列出 `feature` 和原因；当前分支 `work` 照常跟进完了；
- 左侧分支列表里 `feature` 带 **「落后基线」** 标记。

**接着（应用）：** 在分支列表里切到 `feature`。

**应该看到：** 弹出 **「切换到落后基线的分支」**，两个按钮 **「切换并手动跟进」**（默认）和 **「仅切换」**，
警告条写着「仅切换」会把旧内容写回磁盘。点 **「切换并手动跟进」** → 再弹 **「手动跟进」** 确认框
（警告写着这一步会写工作区）→ 点「手动跟进」。

**应该看到：** 弹出 **「手动跟进遇到冲突」**，列出 `Code/A.cs`；顶部出现带「继续」「放弃」的横幅。

**接着（操作窗口）：** 手工解冲突。

```powershell
Wc 'Code/A.cs' 'class A { int fix7; int feat7; }'
```

**接着（应用）：** 在「本地改动」里暂存 `Code/A.cs` → 点横幅上的「继续」→ 确认。

**核对（操作窗口）：**

```powershell
git -C $WC merge-base --is-ancestor svn/base HEAD; $LASTEXITCODE
G symbolic-ref --short HEAD
Get-Content (Join-Path $WC 'Code/A.cs')
```

应当是 `0`、`feature`、`class A { int fix7; int feat7; }`；分支列表里 `feature` 的「落后基线」标记消失。

**收尾（应用）：** 切回 `work`。

**看到别的说明：**

| 现象 | 含义 |
|---|---|
| 切 feature 时没有确认框 | `svn_branches_behind` 没接上，或 `BranchView` 没读它 |
| 点「切换并手动跟进」后没有后续 | `svn_follow_manual` 的 invoke 写错——看 devtools console |
| 「继续」之后横幅不消失 | journal 没删 |

---

## 场景 8：「仅切换」到落后分支

**造现场（操作窗口）：**

```powershell
G switch -q -c side8
Wc 'Code/A.cs' 'class A { int side8; }'
G commit -qam 'side8 A'
G switch -q work
Wc 'Code/A.cs' 'class A { int fix8; }'
SvnCommit 'Code/A.cs'
```

**操作（应用）：** 点回应用 → 横幅 → 点「跟进」→「跟进完成」里 `side8` 落后。
在分支列表里切到 `side8` → 这次点 **「仅切换」**。

**应该看到：**

- 切过去之后，顶部出现**黄色**横幅 **「当前分支落后基线」**，带「跟进」按钮；
- 操作窗口里 `svn status (Join-Path $WC 'Code/A.cs')` 显示 `M`：旧内容被写回了磁盘（确认框警告过的那件事）。

**操作（应用）：** 点横幅上的「跟进」。

**应该看到：** **不会**直接「跟进完成」，而是弹出 **「跟进遇到冲突」** 或 **「这次要手动跟进」**，
说明分支和暂存区都没动，按钮是「手动跟进」。点「手动跟进」→ 遇到冲突时同场景 7 解掉
（`Wc 'Code/A.cs' 'class A { int fix8; int side8; }'`，暂存，点「继续」）。

**核对（操作窗口）：**

```powershell
git -C $WC merge-base --is-ancestor svn/base HEAD; $LASTEXITCODE
G status --short
```

应当是 `0`；`status` 里没有把 SVN 内容改回去的修改。

**收尾（应用）：** 切回 `work`。

**看到别的说明：**

| 现象 | 含义 |
|---|---|
| 切到 side8 后没有「当前分支落后基线」横幅 | 切分支后的检测没跑（`repo-changed` 里 HEAD 变化没触发第二档校验） |
| 点「跟进」直接「跟进完成」，之后 `G diff` 显示 A 从 `fix8` 改回 `side8` 之前的内容 | 磁盘还是旧内容时没有转手动跟进——最终 review 修过的那条（Review 3 第 2 条） |

---

## 场景 9：Local-Only 补丁 +「提交后恢复」

你的 ignore changelist 用法：同一个文件里，注释 log 的那块永远不提交，功能改动要提交。

**造现场 1（操作窗口）：** 先把 D 变成多行，提交并跟进一次，作为起点。

```powershell
Wc 'Code/Deep/D.cs' "class D {`n  int a;`n  int b;`n  int c;`n  int d;`n}`n"
SvnCommit 'Code/Deep/D.cs'
```

**应用：** 点回应用 → 跟进。

**造现场 2：**

1. **操作窗口**——加一行注释 log：

   ```powershell
   Wc 'Code/Deep/D.cs' "class D {`n  int a;`n  // log(""debug"");`n  int b;`n  int c;`n  int d;`n}`n"
   ```

2. **应用：** 暂存 D，提交说明写 `log patch`，**勾上「仅本地，不交付」**，点提交。图上这个提交带「仅本地」角标。
3. **操作窗口**——再改一处功能代码，然后模拟 TortoiseSVN 的「提交后恢复」：
   先把文件改成只含功能改动的版本提交，再恢复原样。

   ```powershell
   Wc 'Code/Deep/D.cs' "class D {`n  int a;`n  // log(""debug"");`n  int b;`n  int c;`n  int d9;`n}`n"
   $full = [IO.File]::ReadAllText((Join-Path $WC 'Code/Deep/D.cs'))
   Wc 'Code/Deep/D.cs' "class D {`n  int a;`n  int b;`n  int c;`n  int d9;`n}`n"
   SvnCommit 'Code/Deep/D.cs'
   [IO.File]::WriteAllText((Join-Path $WC 'Code/Deep/D.cs'), $full)
   ```

**操作（应用）：** 点回应用 → 跟进。

**应该看到：** 「跟进完成」里**没有**「泄漏告警」。

```powershell
G log --oneline svn/base..HEAD
G status --short
```

- `log patch` 还在 `svn/base..HEAD` 里，补丁没被吞掉；
- `status` 里没有 `Code/Deep/D.cs`：功能改动已进基线，log 那行由 Local-Only 提交管着。

**造现场 3（操作窗口）：** 这次整个文件直接提交，连 log 一起带上服务器。

```powershell
Wc 'Code/Deep/D.cs' "class D {`n  int a;`n  // log(""debug"");`n  int b;`n  int c9;`n  int d9;`n}`n"
SvnCommit 'Code/Deep/D.cs'
```

**操作（应用）：** 点回应用 → 跟进。

**应该看到：** 「跟进完成」里有 **「泄漏告警」**，列出 `log patch` 这个提交和 `Code/Deep/D.cs`。
因为补丁的内容已经整个在 SVN 上了，`log patch` 同时会出现在「丢弃的 commit」里，这是对的。

**看到别的说明：**

| 现象 | 含义 |
|---|---|
| 造现场 2 之后就出现泄漏告警 | 泄漏判定按文件而不是按 hunk——只提交功能 hunk 也被当成泄漏 |
| 造现场 2 之后 `log patch` 从 `svn/base..HEAD` 里消失 | Local-Only 提交被当成中间版本换掉了（Review 2 第 2 条） |
| 造现场 3 之后没有告警 | 泄漏漏报 |

---

## 场景 9B：跟进后把 Local-Only 补丁放回磁盘（使用报告 9.1）

2026-11-11 的真实现场：Local-Only commit 加了一行，之后一个普通 commit 在 git 里删掉了它，这个文件随 TortoiseSVN 提交上了 SVN。跟进后分支里有这一行，磁盘（= SVN）没有。

**造现场 1（操作窗口）：** 新建一个文件，提交到 SVN。

```powershell
Wc 'Code/Deep/R.cs' "class R {`n  int a;`n}`n"
svn add -q --non-interactive (Join-Path $WC 'Code/Deep/R.cs')
SvnCommit 'Code/Deep/R.cs'
```

**应用：** 点回应用 → 跟进。

**造现场 2（操作窗口）：**

```powershell
# Local-Only commit：加一行
Wc 'Code/Deep/R.cs' "---@class R`nclass R {`n  int a;`n}`n"
G add Code/Deep/R.cs; G commit -q -m "add class`n`nLocal-Only: true"
# 普通 commit：删掉这一行，另加功能
Wc 'Code/Deep/R.cs' "class R {`n  int a;`n  int b;`n}`n"
G add Code/Deep/R.cs; G commit -q -m '功能 A'
```

**先点一下应用窗口，再点回操作窗口**（真实工作流里这两个 commit 是在 jkk 里做的，切去 TortoiseSVN 的那一刻失焦快照才包含它们；漏了这一步，快照停在两个 commit 之前，跟进会把「功能 A」当成还没上 SVN 的提交照常重放，分支与磁盘一致，看不到放回）：

```powershell
SvnCommit 'Code/Deep/R.cs'
```

**操作（应用）：** 点回应用 → 跟进（或者等自动跟进）。前提：场景 1 里填过「我的 SVN 用户名」（`file://` 仓库探测不到；没填时所有提交都算别人的，同样看不到放回）。

**应该看到：** 跟进完成，报告「这次跟进做了什么」里有 **「已放回的 Local-Only 补丁」**，列出 `Code/Deep/R.cs ← <短 hash> add class`。摘要下面一行写「工作区里只放回了 1 个文件的 Local-Only 补丁，其余文件没有改动」。「分支与磁盘对不上」里**没有** R.cs，也没有放回按钮。

```powershell
Get-Content (Join-Path $WC 'Code/Deep/R.cs') -TotalCount 1   # ---@class R
G status --short                                              # 没有 R.cs
svn status (Join-Path $WC 'Code/Deep/R.cs')                    # M
```

**反例（操作窗口 + 应用）：** 磁盘上有你自己的编辑时不覆盖。重做造现场 2，换一个文件 `Code/Deep/R2.cs`（同样先做造现场 1），但 `SvnCommit` 之后、跟进之前，先在操作窗口执行 `Wc 'Code/Deep/R2.cs' "mine`n"`，再跟进。

**应该看到：** 横幅「没有自动跟进：……重放出来的结果和磁盘对不上（Code/Deep/R2.cs）。可能是文件里还有没提交的改动……」；点「跟进」后报告里 R2.cs 列在「提交与 SVN 都改过、和磁盘不一致的文件」，不在 Local-Only 那两节里；`R2.cs` 的内容仍是 `mine`；顶部不出现「缺 Local-Only 补丁」横幅。

**看到别的说明：**

| 现象 | 含义 |
|---|---|
| R.cs 在「没放回的 Local-Only 补丁」里，原因「SVN 上最后改它的不是你」 | 「我的 SVN 用户名」没认出来：在报告底部填上再试 |
| R.cs 在「分支与磁盘对不上」里 | `restorable` 没算出来：看日志里「判断能否放回 Local-Only 补丁时出错」 |
| `G status` 里有 `R.cs` | 写回的内容与 HEAD 不同（换行或过滤规则），或者索引不是 HEAD |
| 反例里 `mine` 被覆盖 | 磁盘核对失效，**阻断问题** |

---

## 场景 9C：提交 SVN 前去掉 Local-Only 补丁（使用报告 2026-11-12）

真实工作流：分支上有 Local-Only 提交，提交 SVN 前在磁盘上去掉补丁，用 TortoiseSVN 提交，再 update。以前自动跟进被拦（「重放出来的结果和磁盘对不上」），补丁要手动点按钮才放回，报告还建议把磁盘版本提交进分支。

**造现场 1（操作窗口）：** 同 9B 的造现场 1，文件换成 `Code/Deep/S.cs`；回应用跟进。然后：

```powershell
# Local-Only commit：加一行，磁盘带着补丁
Wc 'Code/Deep/S.cs' "---@class S`nclass R {`n  int a;`n}`n"
G add Code/Deep/S.cs; G commit -q -m "add @klass`n`nLocal-Only: true"
```

**先点一下应用窗口，再点回操作窗口**（理由同 9B：失焦快照要包含这个 commit），然后：

```powershell
# 提交 SVN 前：去掉补丁，顺手改一处，提交
Wc 'Code/Deep/S.cs' "class R {`n  int a;`n  int b;`n}`n"
SvnCommit 'Code/Deep/S.cs'
```

**操作（应用）：** 点回应用，等自动跟进（钩子注册了的话 TortoiseSVN 提交完就会触发）。

**应该看到：**

- 横幅上**没有**「没有自动跟进」的原因行；出现「已自动跟进 SVN 侧的新内容」，提示是安静的灰色；
- 点「查看详情」：「已放回的 Local-Only 补丁」列出 `Code/Deep/S.cs ← <短 hash> add @klass`；
- `Get-Content` 第一行是 `---@class S`；`G status --short` 里没有 S.cs；`svn status` 是 `M`。

**同事改过的（操作窗口 + 应用）：** 有意去掉补丁、还没提交时，update 带来同事的改动，这时不替你放回。

```powershell
# 上一步已经放回了补丁，分支上的 Local-Only commit 还在，这里只在磁盘上再去掉一次（模拟准备提交）
Wc 'Code/Deep/S.cs' "class R {`n  int a;`n  int b;`n}`n"
# 同事改最后一行并提交（Colleague 自带 --username colleague，作者就是别人），然后 update
Colleague 'Code/Deep/S.cs' "class R {`n  int a;`n  int b;`n} // colleague`n"
svn update -q --non-interactive (Join-Path $WC 'Code/Deep/S.cs')
```

点回应用。

**应该看到：**

- 横幅「SVN 侧有新内容」的原因行写着「分支只比磁盘多 Local-Only 补丁，但 SVN 上最后改它的不是你……可能是你有意去掉的补丁，不自动放回」；
- 点「跟进」：报告「没放回的 Local-Only 补丁」列出 S.cs，附注是提交和原因；下面有「放回 Local-Only 补丁（1 个文件）」按钮，按钮上方列出 `S.cs ← …`；
- **不点按钮**，关掉报告：顶部多一条横幅「1 个文件缺 Local-Only 补丁」，列出 `Code/Deep/S.cs ← …`，按钮「放回」「不放回」；
- 点「不放回」：横幅消失，磁盘不变。重做一遍，这次点「放回」：横幅消失，磁盘第一行回到 `---@class S`，`G status` 干净。

**看到别的说明：**

| 现象 | 含义 |
|---|---|
| 同事那一步磁盘被自动写了 | 「我的」判断失效（`auto_restorable`），**阻断问题** |
| 关掉报告后没有横幅 | 待放回清单没写进去：看日志「更新待放回清单失败」；或者 `.git/mygitclient/restore-pending.json` 不存在 |
| 横幅在 TortoiseSVN 提交前、自己去掉补丁时冒出来 | 横幅在按「当前状态」推断，违背计划的 C，**阻断问题** |
| 状态栏一直在刷新 | 横幅查询拿了同步锁，watcher 回路 |

---

## 场景 10：只提交删除

**造现场（操作窗口）：**

```powershell
svn delete -q --non-interactive (Join-Path $WC 'Code/ModB/M2.cs')
SvnCommit 'Code/ModB/M2.cs'
```

**操作（应用）：** 点回应用。

**应该看到：** 横幅出现，列出 `Code/ModB/M2.cs`（说明它在工作副本里已经没有了）。点「跟进」→
「跟进的文件」里有 **「已在 SVN 上删除」：`Code/ModB/M2.cs`**。

```powershell
Base | Select-String 'Svn-Base-Gone'
G status --short
```

应当有一行 `Svn-Base-Gone: <rev> Code/ModB/M2.cs`；`status` 里没有 `D Code/ModB/M2.cs`。

**看到别的说明：** 点回应用后没有横幅——只提交删除没被发现（改造前就有的盲区，本期补上了）。

---

## 场景 11：SVN 操作进行中切回 jkk

每周根目录更新要半小时，期间你可能切回 jkk。这里用一个「等编辑器」的提交把工作副本锁住 25 秒来模拟。

**造现场（操作窗口）：**

```powershell
$bat = Join-Path $fix.FullName 'slow-editor.cmd'
Set-Content $bat "@ping -n 26 127.0.0.1 >nul`r`n@echo e2e11> %1" -Encoding ascii
Wc 'Code/A.cs' 'class A { int fix11; }'
Start-Process svn -NoNewWindow -ArgumentList @('commit', '--editor-cmd', $bat, (Join-Path $WC 'Code/A.cs'))
```

**操作（应用）：** **25 秒内**点回应用窗口。

**应该看到：** 顶部是**灰色**横幅 **「SVN 正在更新…」**，没有任何按钮。

**接着：** 等 30 秒（提交完成），点一下操作窗口，再点回应用。

**应该看到：** 横幅变成黄色「SVN 侧有 1 个文件有新内容」→ 点「跟进」→ 完成。

**看到别的说明：**

| 现象 | 含义 |
|---|---|
| 25 秒内点回应用，出现黄色横幅或报错 | 没认出工作副本被锁（`wc-locked`），在提交一半的时候去跟进了 |
| 提交完成后切回，横幅还是「SVN 正在更新…」 | 锁解除后的那次校验没跑 |

---

## 场景 12：周一根目录整体更新

**造现场（操作窗口）：** 同事这周提交了几次，你对整个工作副本 update。

```powershell
Colleague 'Code/ModA/B1.cs' 'class B1 { int colleague12; }'
Colleague 'Code/New12.cs' 'class New12 {}'
svn update -q --non-interactive $WC
```

**操作（应用）：** 点回应用 → 横幅列出 `Code/ModA/B1.cs` 和 `Code/New12.cs`（作者 `colleague`）→ 点「跟进」。

**核对（操作窗口）：**

```powershell
Base
G status --short
```

- 基线说明最后一行回到 **`git-svn-id: file:///.../repo@<最新 rev> <uuid>`**：单值的旧格式，
  没有 `Svn-Base-Rev`，也没有场景 10 留下的 `Svn-Base-Gone`（整体更新后墓碑自动清掉）；
- `status` 里没有 `Code/ModA/B1.cs`、`Code/New12.cs`：同事的改动没算到你头上。

**看到别的说明：** 基线说明还是 `Svn-Base-Floor:` 格式——整体更新后映射没回到单值（映射取值规则有误）。

---

## 场景 14：没暂存的改动和新增文件

接在场景 12 之后做（场景 13 是可选的，放在最后）。前面的场景开始时工作区基本是干净的，这里专门验三种还没进 git 提交的改动：

| 形态 | 下文的文件 |
|---|---|
| 已暂存 | `Code/ModA/B1.cs` |
| 改了、没暂存 | `Code/ModB/M1.cs` |
| 新增、git 没跟踪（`??`） | `Code/New14.cs`、`Code/New14b.cs` |

### 14A：普通跟进不碰它们，自己 svn add 的新文件被认领

**造现场（操作窗口）：** 三种改动各来一份，再新建一个文件 `svn add` 后直接提交到 SVN。

```powershell
Wc 'Code/ModA/B1.cs' 'class B1 { int staged14; }'
G add Code/ModA/B1.cs
Wc 'Code/ModB/M1.cs' 'class M1 { int unstaged14; }'
Wc 'Code/New14.cs' 'class New14 { }'
Wc 'Code/Mine14.cs' 'class Mine14 { }'
svn add -q --non-interactive (Join-Path $WC 'Code/Mine14.cs')
SvnCommit 'Code/Mine14.cs'
G status --short --untracked-files=all
```

`status` 应当是四行：`M  Code/ModA/B1.cs`、` M Code/ModB/M1.cs`、`?? Code/Mine14.cs`、`?? Code/New14.cs`。

**操作（应用）：** 点回应用 → 横幅只列 `Code/Mine14.cs` → 点「跟进」→「跟进完成」。

**核对（操作窗口）：**

```powershell
G status --short --untracked-files=all
G show :Code/ModA/B1.cs
Get-Content (Join-Path $WC 'Code/ModB/M1.cs')
G show svn/base:Code/Mine14.cs
```

- `status` 剩三行：`M  Code/ModA/B1.cs`、` M Code/ModB/M1.cs`、`?? Code/New14.cs`。`Mine14.cs` 不见了，因为它已经进了基线，磁盘上的内容和基线一样；
- 暂存区里的 B1 还是 `staged14`，磁盘上的 M1 还是 `unstaged14`；
- 基线里有 `class Mine14 { }`。

**收尾（操作窗口）：** 把这些改动提交到 git，14B 从干净的工作区开始。

```powershell
G add -A Code
G commit -qm 'e2e 14a wip'
```

### 14B：手动跟进先收走、最后原样放回

**造现场（操作窗口）：** 和场景 8 一样，做一条与 SVN 提交冲突的分支。

```powershell
G switch -q -c side14
Wc 'Code/A.cs' 'class A { int side14; }'
G commit -qam 'side14 A'
G switch -q work
Wc 'Code/A.cs' 'class A { int fix14; }'
SvnCommit 'Code/A.cs'
```

**应用：** 点回应用 → 横幅 → 点「跟进」，`side14` 应标为落后。在分支列表里切到 `side14` → 点 **「仅切换」**。
先只切换，是为了在手动跟进**之前**往工作区里放改动。

**接着（操作窗口）：** 在 side14 上放三种改动。

```powershell
Wc 'Code/ModA/B1.cs' 'class B1 { int staged14b; }'
G add Code/ModA/B1.cs
Wc 'Code/ModB/M1.cs' 'class M1 { int unstaged14b; }'
Wc 'Code/New14b.cs' 'class New14b { }'
G status --short --untracked-files=all
```

应当是：`M  Code/ModA/B1.cs`、` M Code/ModB/M1.cs`、`?? Code/New14b.cs`。

**操作（应用）：** 点回应用 → 黄色横幅「当前分支落后基线」上点「跟进」→ 转「手动跟进」→ 确认。
弹出冲突、列出 `Code/A.cs` 时，**操作窗口**：

```powershell
Wc 'Code/A.cs' 'class A { int fix14; int side14; }'
```

**应用：** 在「本地改动」里暂存 `Code/A.cs` → 点横幅上的「继续」→ 确认。

**核对（操作窗口）：**

```powershell
git -C $WC merge-base --is-ancestor svn/base HEAD; $LASTEXITCODE
G status --short --untracked-files=all
G show :Code/ModA/B1.cs
Get-Content (Join-Path $WC 'Code/ModB/M1.cs')
Get-Content (Join-Path $WC 'Code/New14b.cs')
```

- 先是 `0`；
- `status` 是和手动跟进之前完全一样的三行：`M  Code/ModA/B1.cs`（**仍然是已暂存**）、` M Code/ModB/M1.cs`、`?? Code/New14b.cs`；
- 内容依次是 `staged14b`、`unstaged14b`、`class New14b { }`。

### 14C：工具栏 Stash 与「Stash tracked」

第 99 号 issue 之后，普通 **Stash** 连新增（未跟踪）文件一起收（`git stash push -u`）；按住 Ctrl 变成
**Stash tracked**，只收已跟踪文件。两者都不收被 `.gitignore` / `.git/info/exclude` 忽略的文件，
所以 `.svn/` 不会被收走。接着 14B 的现场，仍在 side14 上：

1. **应用：** 鼠标停在工具栏的 **Stash** 上，悬停说明是「收起所有改动，包括新增文件；被 .gitignore 忽略的不收。按住 Ctrl：只收已跟踪文件」。点它。**操作窗口：** `G status --short --untracked-files=all`

   应当**什么都不输出**：三行（包括 `?? Code/New14b.cs`）都被收走了。

2. **操作窗口：** 放回来。

   ```powershell
   G stash pop -q --index
   G status --short --untracked-files=all
   ```

   回到 14B 核对时的三行，B1 仍是已暂存（`--index` 才会恢复暂存状态）。

3. **应用：** 按住 **Ctrl**，按钮名变成 **Stash tracked**，点它。**操作窗口：** `G status --short --untracked-files=all` 应当**只剩** `?? Code/New14b.cs`。
4. **操作窗口：** `G stash pop -q --index`，然后 `G status --short --untracked-files=all`，还是那三行。

5. **撞名时一个字节都不动。** **应用：** 再点一次 **Stash**（不按 Ctrl）。**操作窗口：** 在原处放一个同名的新文件，看一眼现场：

   ```powershell
   Wc 'Code/New14b.cs' 'mine14c'
   G status --short --untracked-files=all
   ```

   只有一行 `?? Code/New14b.cs`。

6. **应用：** 左侧 **STASHES** 里，在最上面那条（`{0}`）上右键 → **Pop**。顶部错误条应当出现：

   `[stash_untracked_exists] 这条 stash 里的新增文件，工作区里已经有同名的了：Code/New14b.cs。git 碰到这种情况会只恢复一半，所以这次什么都没动，stash 也还在。把这些文件改名、移走或删掉之后再试一次。`

   **操作窗口：** 核对确实什么都没动。

   ```powershell
   G status --short --untracked-files=all
   Get-Content (Join-Path $WC 'Code/New14b.cs')
   G stash list
   ```

   仍然只有 `?? Code/New14b.cs`（B1、M1 的改动**没有**被放回来）；文件内容是 `mine14c`；`stash list` 里那条还在。

7. **操作窗口：** 拿掉挡路的文件，再把 stash 放回来：

   ```powershell
   Remove-Item (Join-Path $WC 'Code/New14b.cs')
   G stash pop -q --index
   G status --short --untracked-files=all
   ```

   还是 14B 核对时的那三行，`Code/New14b.cs` 的内容是 `class New14b { }`。

   挡路的文件和 stash 里的**字节相同、而且已经进了 HEAD** 时不拦，直接放回（计划 A17：同事新增的文件被
   Stash 收走，跟进后又作为已跟踪文件回到磁盘）。这个形状由 Rust 测试
   `pop_goes_through_when_the_new_file_came_back_identical_and_tracked` 覆盖，这里不单独造现场。

**收尾：** **操作窗口**把改动提交到 side14，然后在**应用**里切回 `work`。

```powershell
G add -A Code
G commit -qm 'e2e 14b wip'
```

**看到别的说明：**

| 现象 | 含义 |
|---|---|
| 14A 跟进后 B1 变成没暂存，或 M1 / New14 内容变了 | 普通跟进写了工作区或丢了暂存（`follow_never_writes_working_tree` 该挡住的） |
| 14A 跟进后 `?? Code/Mine14.cs` 还在 | 自己 `svn add` 提交的新文件没进基线，或进了基线但索引没跟上 |
| 14B 继续之后 B1 变成 ` M`（没暂存了），且弹了「暂存没保住」 | `stash apply --index` 失败退回了不带 `--index` 的 apply；记下弹框内容反馈回来 |
| 14B 继续之后 `New14b.cs` 不见了 | 手动跟进的 stash 收了新增文件却没放回——严重，**先别做别的操作**，把 `G stash list` 的输出发回来 |
| 14C 第 1 步之后还剩 `?? Code/New14b.cs` | 普通 Stash 没带 `-u`：跑的是旧版本，或第 99 号 issue 的改动没生效 |
| 14C 第 1 步之后 `.svn` 出了问题（SVN 命令报工作副本损坏） | `.svn/` 被 `-u` 收走了，说明 `.git/info/exclude` 里缺了 `.svn/`——严重，**先别做别的操作**，把 `G stash list` 和 `Get-Content (Join-Path $WC '.git/info/exclude')` 的输出发回来 |
| 14C 第 6 步 B1 / M1 的改动被放回来了，或文件内容不是 `mine14c` | pop 前的撞名检查没拦住，git 半套 apply 了——把 `G status --short` 和 `G stash list` 的输出发回来 |

---

## 场景 15：切分支时的新增文件

接在场景 14 之后做，从 `work` 开始。jkk 切分支执行的就是 `git checkout <分支>`，对新增文件的处理全按 git 的规矩来。
2026-11-01 实测 git 2.51：

| 情形 | git 的做法 |
|---|---|
| 未跟踪的新文件，目标分支没有这个路径 | 跟着带过去，还是 `??` |
| 未跟踪的新文件，目标分支跟踪着同名文件 | **拒绝切换**，什么都不动——**内容一模一样也拒绝** |
| 当前分支跟踪着某文件，目标分支没有 | 切过去时从磁盘上删掉 |

第三条在混合仓库里会出现这种情况：同事新加的文件跟进后进了基线，切到落后的分支时会从磁盘上消失，TortoiseSVN 显示成 `!`（丢失）。

**造现场（操作窗口）：** 一条和 work 一样新、多跟踪一个文件的分支 `up15`。

```powershell
G switch -q -c up15
Wc 'Code/Only15.cs' 'class Only15 { int v1; }'
G add Code/Only15.cs
G commit -qm 'up15 adds Only15'
G switch -q work
```

### 15A：自己的新文件跟着走

1. **操作窗口：** `Wc 'Code/New15.cs' 'class New15 { }'`
2. **应用：** 在分支列表里切到 `up15`，不应弹确认框。**操作窗口：** `G status --short --untracked-files=all` 里有 `?? Code/New15.cs`。
3. **应用：** 切回 `work`。`New15.cs` 还在，仍是 `??`。

### 15B：新文件和目标分支撞名

1. **操作窗口：** `Wc 'Code/Only15.cs' 'class Only15 { int mine; }'`（work 上它是未跟踪的）
2. **应用：** 切到 `up15`。

   **应该看到：** 报错，内容是 git 的原话 `untracked working tree files would be overwritten by checkout` 并列出 `Code/Only15.cs`；
   仍停在 `work`，`Get-Content (Join-Path $WC 'Code/Only15.cs')` 还是 `mine`。
3. **操作窗口：** 改成和 up15 里**一模一样**的内容再试一次：`Wc 'Code/Only15.cs' 'class Only15 { int v1; }'` →
   **应用**切到 `up15` → **还是同样的报错**（git 不比内容）。
4. **操作窗口：** 清掉这两个文件。

   ```powershell
   Remove-Item (Join-Path $WC 'Code/Only15.cs'), (Join-Path $WC 'Code/New15.cs')
   ```

### 15C：同事的新文件 + 切到落后分支

**造现场（操作窗口）：** 先做一条会落后的分支，再让同事加一个新文件、你只更新这一个文件，最后你提交一版和分支冲突的 A。

```powershell
G switch -q -c lag15
Wc 'Code/A.cs' 'class A { int lag15; }'
G commit -qam 'lag15 A'
G switch -q work
Colleague 'Code/Col15.cs' 'class Col15 { }'
svn update -q --non-interactive (Join-Path $WC 'Code/Col15.cs')
Wc 'Code/A.cs' 'class A { int fix15; }'
SvnCommit 'Code/A.cs'
G status --short --untracked-files=all
```

`status` 里有 `?? Code/Col15.cs`：同事的新文件在 git 看来还是未跟踪的。

**操作（应用）：** 点回应用 → 横幅列出 `Code/A.cs` 和 `Code/Col15.cs` → 点「跟进」→「跟进完成」里 `lag15` 落后。

**核对：** `G status --short --untracked-files=all` 里**没有** `Col15.cs` 了（进了基线，成了已跟踪文件）。

**接着（应用）：** 切到 `lag15` → 点 **「仅切换」**。

```powershell
svn status (Join-Path $WC 'Code/Col15.cs') (Join-Path $WC 'Code/A.cs')
```

**应该看到：** `!  ...Code\Col15.cs`（lag15 里没有这个文件，切过去时 git 把它从磁盘删了）和 `M  ...Code\A.cs`。
顶部是黄色横幅「当前分支落后基线」。

**操作（应用）：** 点横幅上的「跟进」→ 应当转「手动跟进」（lag15 的 A 和你提交的 A 冲突）→ 确认 → 冲突列出 `Code/A.cs` 时：

```powershell
Wc 'Code/A.cs' 'class A { int fix15; int lag15; }'
```

**应用：** 暂存 `Code/A.cs` → 点「继续」→ 确认。

**核对（操作窗口）：**

```powershell
git -C $WC merge-base --is-ancestor svn/base HEAD; $LASTEXITCODE
svn status (Join-Path $WC 'Code/Col15.cs') (Join-Path $WC 'Code/A.cs')
Get-Content (Join-Path $WC 'Code/Col15.cs')
```

应当是 `0`；`svn status` 只剩 `M ...Code\A.cs`（你在 lag15 上的改动），**没有** `!`；`Col15.cs` 回来了，内容 `class Col15 { }`。

**收尾（应用）：** 切回 `work`。

**看到别的说明：**

| 现象 | 含义 |
|---|---|
| 15B 报错之后 Only15 的内容变了，或者分支切过去了 | git 的拒绝没生效——不应该发生，把报错原文发回来 |
| 15B 的报错是一串看不懂的东西，或者什么提示都没有 | 切分支失败的提示没接好（这一期没改这里，记下来另开 issue） |
| 15C 跟进后 `?? Code/Col15.cs` 还在 | 局部更新拉下来的新文件没进基线 |
| 15C 手动跟进点了「继续」之后 `svn status` 里 `!` 还在 | rebase 到新基线时没把 Col15 写回磁盘——把 `G status --short` 和 `G ls-files Code/Col15.cs` 的输出发回来 |
| 15C 点「跟进」时报「白名单内…」之类的拒绝，提到 Col15 | 手动跟进前的检查把 SVN 的 `!`（丢失）当成了不能继续的状态 |

不冲突、只是磁盘上少了文件的那种落后，由自动化测试 `a_file_the_lagging_branch_does_not_have_counts_as_stale_when_it_is_gone_from_disk` 覆盖，这里不手工重复。

---

## 场景 13（可选）：用真的 TortoiseSVN 重走场景 2

> **已并入 C1h E2E**（`2026-11-02-svn-c1h-tsvn-hooks-e2e.md` 场景 2），2026-11-02 在真实 TortoiseSVN 下通过。下面的步骤保留，用于验没有注册钩子时的表现。

前面的 `SvnCommit` 是命令行，效果与 TortoiseSVN 提交相同，但 TortoiseSVN 会弹出自己的对话框，
焦点的切换时机不一样。

1. **操作窗口：** `Wc 'Code/A.cs' 'class A { int t1; }'`
2. **应用：** 暂存 `Code/A.cs`。
3. **操作窗口：** `Wc 'Code/A.cs' 'class A { int t2; }'`
4. 在资源管理器里打开 `wc1` 目录（`explorer $WC`），右键 → **SVN Commit...**，只勾 `Code\A.cs`，提交。
   TortoiseSVN 的进度框显示完成后，关掉它。
5. **应用：** 点回应用 → 横幅 → 跟进。

**应该看到：** 与场景 2 相同：「丢弃的暂存：`Code/A.cs`」，A 是 `t2`。

**看到别的说明：** A 出现在「拿不准的暂存」里——TortoiseSVN 弹框期间的焦点时序与预期不同，
请记下你点了哪些窗口、按什么顺序，反馈回来。

---

## 收尾

整个 fixture 是一次性的。先在应用里关掉 `wc1` 标签页，再在**操作窗口**删掉整个目录：

```powershell
Remove-Item -Recurse -Force $fix.FullName
```

---

## 自动化测试覆盖了什么（不用手工重复）

| 场景 | 覆盖它的测试 |
|---|---|
| 跟进过程中崩溃，重开后从每一个断点续上 | `src-tauri/tests/svn_follow.rs::resume_after_crash_between_each_step` |
| 发布中途外部 `git checkout -b`（CAS 前 / CAS 后 / 崩溃中 / 锁被手工删） | `svn_follow.rs` 的 `checkout_b_*` 一组 |
| 跟进全程不写工作区 | `follow_never_writes_working_tree` |
| 局部更新只推高 revision、内容没变时判为已同步 | `svn_sync.rs::partial_update_without_content_change_stays_in_sync` |
| 工作副本被锁时判为「正在更新」 | `svn_sync.rs::locked_working_copy_reports_wc_locked` |
| 已提交的删除成为墓碑；漏收（depth-exclude）拒绝录制；确认失败拒绝 | `svn_health.rs::committed_deletion_becomes_tombstone_when_just_recorded` 及同文件的 exclude / unconfirmed 测试 |
| Local-Only 泄漏按 hunk 判定（含相邻行、行号偏移） | `svn_leak.rs::leak_by_hunk_matches_w21_scenarios` 等 |
| 放回 Local-Only 补丁：跟进后自动放回（我最后提交的）、同事最后改的不自动写而进待放回清单、跟进时文件被占用留在清单里、横幅放回 / 不放回、跟进后有编辑就不再列；真实现场形状、磁盘有编辑 / 有暂存 / 有普通 commit / skip-worktree / 分支落后基线时跳过、重复点、空列表、仓库外路径、文件被锁、写到一半失败、同步中途 / 索引被占 / 没做换行迁移时拒绝、空格与 `%` 路径；普通 commit 合错的 drift 不算可放回。自动跟进：提交 SVN 前去掉补丁不再被拦、去掉后又编辑照旧拦、同事改过的照旧拦并说明原因（`svn_follow_auto.rs` 末尾三条） | `src-tauri/tests/svn_restore_local_only.rs`、`svn_follow_snapshot.rs::a_clean_but_wrong_replay_is_reported_as_drift` |
| 落后分支磁盘还是旧内容时转手动跟进 | `branch_entry_sends_a_stale_disk_to_manual_follow`、`a_stale_disk_on_a_lagging_branch_also_stops_a_recording_follow` |
| 手动跟进带着暂存 / 未暂存 / 未跟踪的改动：继续、放弃、崩溃后续上都原样放回 | `manual_follow_restores_staging_with_index_when_possible`、`manual_follow_abort_after_a_crash_restores_everything` 等用 `wip()` 造现场的一组 |
| 手动跟进暂存没保住时 stash 保留、能取回 | `manual_follow_stage_lost_keeps_a_stage_that_differs_from_disk` |
| 多条分支共享的 commit 只重放一次；外部 `--no-ff` merge 后内容已全部进 SVN 时直接跟上 | `svn_replay.rs::shared_commit_replayed_once_across_branches`、`all_committed_true_through_no_ff_merge_with_delete_add_mode_rename` |
| 拼索引：暂存的删除 / mode / i-t-a / skip-worktree / assume-unchanged、冲突索引拒绝、钉住的旧索引 gc 后能还原 | `src-tauri/tests/svn_follow_index.rs` |
| 失焦快照、`svn auth` 用户名解析、wc.db 戳 | `src-tauri/tests/svn_follow_mark.rs` |
| IPC 字段名（camelCase） | `src-tauri/tests/svn_backend.rs` |
| 横幅、跟进报告、焦点 / 失焦判定的前端逻辑 | `tests/vitest/svnSync.test.ts`、`svnFollow.test.ts`、`repoStoreFollowFocus.test.ts`、`FollowReportDialog.test.tsx`、`BranchView.test.tsx` |
