# mygitclient

一个面向个人使用的 Git GUI 客户端，目标是把 Fork 的好用 worktree 支持、Sublime Merge 级别的 commit graph，以及编辑器/终端整合放到一起。当前 MVP 聚焦在「Graph 专家版」：高质量提交图 + staging/diff/commit + 分支/worktree 管理。

## 技术栈

- **Tauri 2** + **Rust**：跨平台桌面外壳与后端命令
- **React 18** + **TypeScript**：前端 UI
- **libgit2（git2-rs）**：高性能读取（revwalk、diff、refs）
- **git CLI**：写入操作（commit、branch、checkout、stage、worktree 等），保证与原生 git 行为一致
- **SVG**：commit graph 渲染（可替换为 Canvas）
- **notify**：文件系统监听，自动刷新

## 环境要求

- [Rust](https://rustup.rs/)：通过 rustup 安装即可，具体版本由仓库根的 `rust-toolchain.toml` 钉死，首次 `cargo` 时自动安装
  （rustup 恰好是 1.28.0 时不会自动装，先 `rustup update` 或在仓库里跑一次 `rustup toolchain install`）
- [PowerShell](https://github.com/PowerShell/PowerShell) 7.4+：仅发版脚本需要
- [Node.js](https://nodejs.org/) + [pnpm](https://pnpm.io/)
- Windows / macOS / Linux 均可（当前主要在 Windows 11 开发）
- 本地已安装 `git`：
  - 2.36 及以上：客户端第一次调用 git 时检查版本，低于这个版本的任何 git 操作都会被拒绝，并提示升级
  - SVN 混合模式的「跟进」需要 2.43 及以上，「交付」的慢路径需要 2.40 及以上。这两项按功能单独检查，git 不够新时只是这个功能不能用
  - 每个参数要求的版本列在 `src-tauri/core/src/engine/git_cli.rs` 的 `MIN_GIT_VERSION` 注释里

## 目录结构

```
.
├── .github/workflows/
│   └── release.yml   # 打 v* tag 触发构建并发 Release（不是 PR 门禁）
├── docs/superpowers/
│   ├── specs/    # 设计规格文档
│   ├── plans/    # 实现计划
│   └── e2e/      # E2E 验证清单
├── gpui/             # GPUI 前端（迁移中，独立 cargo workspace，Rust 1.100）
│   ├── app/          # jkk-gpui：GPUI 窗口（`cargo run -p jkk-gpui -- <仓库路径>`）
│   └── view/         # jkk-view：提交图布局、提交详情等纯视图逻辑，不依赖 gpui
├── scripts/          # 维护脚本（发版、图标生成、CI 签名等）
├── src/              # React 前端
│   ├── components/   # UI 组件
│   ├── engine/       # 提交图布局/路径/SVG 渲染
│   ├── store/        # 全局状态与副作用
│   └── App.tsx
├── src-tauri/        # Rust 后端（cargo workspace 根）
│   ├── core/         # jkk-core：git / SVN 引擎（engine、vcs、error），不依赖 Tauri
│   ├── src/
│   │   ├── commands/ # invoke 命令
│   │   └── main.rs
│   └── tests/        # Rust fixtures 测试
└── tests/
    ├── vitest/       # 前端单元测试
    └── layout/       # 弹框布局测试（Playwright）
```

## 安装依赖

```bash
pnpm install
```

Rust 依赖在首次 `cargo build`/`pnpm tauri dev` 时自动拉取。

## 开发启动

```bash
pnpm tauri dev
```

这会同时启动：
- Vite 开发服务器（默认 `http://localhost:5174`）
- Tauri 桌面窗口
- Rust 后端热重载

> 如果端口 5174 被占用，先杀掉占用进程再启动。

`pnpm tauri dev` 的 identifier 在运行期加上 `.dev` 后缀，配置和 WebView2 数据都与安装版分开
（按 `tauri dev` / `tauri build` 区分，与 debug / release 无关）：

| | 安装版 | dev |
|---|---|---|
| 配置（settings / session / 外部工具 / 自定义命令） | `%APPDATA%\com.momadacoding.jkk\` | `%APPDATA%\com.momadacoding.jkk.dev\` |
| WebView2 数据（界面布局等） | `%LOCALAPPDATA%\com.momadacoding.jkk\` | `%LOCALAPPDATA%\com.momadacoding.jkk.dev\` |

- 第一次跑 dev（`.dev` 配置目录还不存在）时，从安装版复制**外部工具**和**自定义命令**两份配置，之后两边各写各的。
  想重新同步，删掉 `%APPDATA%\com.momadacoding.jkk.dev\` 再启动 dev。
- 会话和设置**不**复制：带过去的话 dev 一启动就打开你的真实仓库，设置里的全局快捷键也会和安装版抢。
  dev 从空白的标签栏、默认设置起步。
- 用 `pnpm tauri dev --config '{"identifier":"…"}'` 换了 identifier 时照原样使用，不加 `.dev`、也不复制，
  事先写进那个目录的 `session.json` 照读。
- 全局单例只对 `tauri build` 的产物生效，dev 可以和安装版、和别的 worktree 的 dev 同时开。

## 构建

发布的是 GPUI 版。在仓库根目录：

```powershell
pwsh -NoProfile -File scripts/pack-portable.ps1
```

产物在 `gpui/target/portable/`：`jkk/jkk.exe` 可以直接运行，旁边的 zip 就是发布的绿色版。
它是 release 构建，读写的是**正式的**配置目录，会打开你平时开着的仓库。

## 发布

打 `v*` tag 会触发 `.github/workflows/release.yml`：在 `windows-latest` 上跑一遍
测试与 lint 门槛、`scripts/pack-portable.ps1`，然后把绿色版 zip 传上去建一个 **draft** Release，
由人过目后再点发布。

同一提交在 master 上已经有**成功的**预检（workflow_dispatch）时，tag 构建跳过测试与 lint、
只打包；查不到就照常全跑。门槛只是挪到了预检，同一提交、同一份 workflow
再跑一遍结论不会变，而私有仓库的 Windows runner 按 2 倍计费。

产物只有 GPUI 版的绿色版 zip。Tauri 版（`src/`、`src-tauri/src/`）不再打包，0.12.0 是它的最后一版，
也是最后一个带 MSI 的版本。引擎 `src-tauri/core` 仍是两边共用，所以 `src-tauri` 的测试照跑。

发版走脚本，在 master 的主工作区里执行（需要 `gh` 已登录）。不要手工打 tag 或手动触发 workflow：
那样测试会跑在 tag 构建里，CI 分钟数翻倍。Claude Code 里这类命令会被 `scripts/ci-guard.mjs`
这个 hook 直接拒绝（AGENTS.md §4.6）。

```powershell
pwsh -NoProfile -File scripts/release.ps1 -Version 0.7.3            # 停在 draft，人去页面过目后点发布
pwsh -NoProfile -File scripts/release.ps1 -Version 0.7.3 -Publish   # 构建成功后直接转正式发布
pwsh -NoProfile -File scripts/release.ps1 -Version 0.7.3 -DryRun    # 只检查、打印要做的事，不改任何东西
```

脚本依次：检查在 master、工作区干净、与 origin 同步、tag 不存在 → 改四处版本号
（三个清单 + `Cargo.lock` 里 app 那一条）并重新生成许可清单 → 本地 `cargo fmt --check` /
`clippy`（`src-tauri` 和 `gpui` 两边）→ 提交并推 master → **对这个提交手动触发一次 release workflow 预检** → 预检绿了
才把 tag 打在**这个提交**上 → 等正式构建。只发 Tauri 版的最后一次（0.12.0）预检 62 分钟、正式构建 6 分钟；
加上 GPUI 的检查和编译后还没有实测值，第一次发版后更新这里。

发版提交按 numstat 校验：四个版本文件必须恰好各改一行，许可清单可以随依赖变化，
其它任何改动都会让脚本停下（范围见 AGENTS.md「发版提交例外」）。

先预检再打 tag，是因为 runner 与本机的差异（8.3 短路径的 `%TEMP%`、全新的 git 配置、
SlikSvn 版本等）本地复现不了，以前只能打了 tag 才发现，挂一次就废一个版本号。

中途失败后用同一个版本号重跑，脚本按远端实际状态续上：

| 上次停在 | 重跑时 |
|---|---|
| 版本号提交了但没推上去 | 推送后继续 |
| 预检进行中 / 已成功 | 接着等 / 直接复用 |
| 预检失败 | 修复照常走 PR；合进 master 后重跑，对新 master 重新预检 |
| 本地 tag 打好了但没推上去 | 推送后继续 |
| tag 已推送（构建没等完、断线、转正式发布失败） | 只等那次 tag 构建，按需转正式发布 |
| 版本号提交没推上去，而 origin/master 已前进 | 停下说明，需要先手工把本地 master 对齐 origin |

脚本从不删 tag、不 reset。tag 构建真的失败时，按 AGENTS.md「发版提交例外」的规则改发下一个补丁版本。
偶发的网络或 API 错误（例如 `Check preflight` 查预检、下载依赖时返回 5xx）不算真的失败：
在 Actions 页面对那次 run 点 re-run，再用同一个版本号重跑脚本即可，不用废版本号。

Rust 版本由仓库根和 `gpui/` 下的 `rust-toolchain.toml` 分别钉死，本地 rustup 与 CI 用的是同一个，
新版 clippy 的 lint 不会再在发版那天才冒出来。升级 Rust 就是改对应的那一行，走 PR。

Release 说明开头的「新功能 / 修复」由 `scripts/release-notes.sh` 自动生成：取上一个正式版
tag 以来的提交标题，`feat` 进新功能、`fix` 进修复，其余类型不列。所以提交标题就是更新日志，
要写成用户看得懂的话。打 tag 之前可以先预览（需要 `gh` 已登录，比对的是 origin 上的 master）：

```bash
# 第一个参数填这次真正要发的版本号：脚本按它找「上一个正式版」当比对起点，
# 填小了起点就跟着错（填 v0.1.0 这种最早的号则什么也不输出）
bash scripts/release-notes.sh v0.7.0 master
```

workflow 会在构建前自行校验三件事，任何一项不过都在几秒内失败：

| 校验 | 拦住什么 |
|---|---|
| tag 名是严格 SemVer | 畸形 ref（含引号、分号的 tag 名是合法的 git ref） |
| tag 版本 == 三个清单文件 | 漏改版本号导致 `v0.2.0` 的 Release 里装着 `0.1.0` 的包 |
| tag 指向的提交已在 master 上 | 在功能分支上误打 tag，发出未经 review 的代码 |
| 第三方许可清单与锁文件一致 | 依赖变动后忘了重新生成 `THIRD_PARTY_NOTICES.md` |
| 目标 Release 不是「已发布」状态 | 重跑 workflow 覆盖掉已经公开的安装包 |
| `git describe` 恰好等于 tag | 浅克隆没取到 tag，正式版窗口标题带着 hash 发出去 |

同名 Release 若还是 draft（上次传到一半），重跑会复用它并覆盖资产；
**若已经发布则直接失败** —— 同一版本号对应两份不同的二进制会让审计和回滚失去依据。
要重发得先手动删掉那个 Release，或换新版本号。

产物含 `SHA256SUMS.txt`，可用来核对下载到的是不是这次构建的东西。

手动触发（`workflow_dispatch`）只构建、不发 Release，`scripts/release.ps1` 的预检就是它；
也可以在 Actions 页面对任意分支手动跑，提前确认改动在 CI 环境里编得出来、测得过。

> 这个 workflow **不是 PR 门禁**——`push` 和 `pull_request` 都不会触发它。
> 日常改动的验证仍然全靠本地手工执行，见 `AGENTS.md` §5。

### 从窗口标题认出是哪个构建

窗口标题由 `gpui/app/build.rs` 在编译期执行
`git describe --tags --always --match 'v[0-9]*'` 得出，同时开着几个 jkk 时靠它区分：

| 标题 | 含义 |
|---|---|
| `jkk 0.5.0` | release 构建，且正好在 `v0.5.0` 这个 tag 上（正式版） |
| `jkk 0.5.0 (v0.5.0-3-g610fdb0)` | release 构建，在 `v0.5.0` 之后第 3 个提交 `610fdb0` |
| `jkk 0.5.0 (610fdb0)` | 仓库里没有任何 `v*` tag（如 `workflow_dispatch` 的浅克隆） |
| `jkk 0.5.0 (v0.5.0-3-g610fdb0) [dev · <目录名>]` | debug 构建（`gpui/` 下的 `cargo run`、`pnpm tauri dev`），带上所在 checkout / worktree 的目录名 |
| `jkk 0.5.0 (未知提交)` | 编译时取不到 git 信息（没装 git / 不在仓库里） |

几点限制：

- 标题**不带** `-dirty`：build.rs 只在 HEAD、当前分支、tag 变化时重跑，盯不住工作区改动，
  标出来反而会过时。所以在 tag 上带着未提交改动本地打包，标题同样是
  `jkk 0.5.0`——正式版只认 Release 页面上的那一份。
- release.yml 设了 `JKK_REQUIRE_GIT_DESCRIBE=1`，CI 上取不到 describe 会直接构建失败。

### 绿色版（免安装）

每个 Release 另附 `jkk_<版本>_x64-portable.zip`：解压即用，不走安装流程。

- 未签名时首次运行会弹 SmartScreen（见下节）。
- VC++ 运行库静态编进了 exe（`gpui/.cargo/config.toml`），不用另外装；也不需要 WebView2。
- 设置、外部工具、自定义命令和 0.12.0 共用一个目录，第一次启动会接上原来开着的仓库；
  窗口布局不带过来。
- 用 MSI 装过旧版的不会自动升级：先运行新版确认设置都在，挂过 TortoiseSVN 钩子的在新版里
  重新注册一次，再到「设置 → 应用」卸载旧版。
- 从 0.12.0 换过来之前，没收尾的「交付」要先在 0.12.0 里收尾：新版没有这个流程。

### 代码签名：流水线已就位，证书未采购

流水线支持「有证书就签」：secrets 配好 `SIGNING_CERT_PFX_BASE64` 和
`SIGNING_CERT_PASSWORD` 后，构建会自动用 signtool 给 exe 签名
（脚本：`scripts/sign-windows.ps1`）；没配就发未签名包。

签名之前，Windows 会对 exe 弹 SmartScreen「未知发布者」警告，
点「更多信息」→「仍要运行」即可。

### 应用图标

`src-tauri/icons/` 下的整套图标由 `src-tauri/icons/source.png` 派生，**不要手工改**：

```bash
pwsh -File scripts/make-icon.ps1        # 重新生成 1024x1024 源图
pnpm tauri icon src-tauri/icons/source.png   # 派生全套平台图标
```

`tauri icon` 会顺带生成 iOS / Android 图标，本项目只做桌面端，那两个目录已在
`.gitignore` 里。

## 测试

前端单元测试：

```bash
pnpm test
```

弹框布局测试（需要本机装有 Microsoft Edge，会弹出浏览器窗口）：

```bash
pnpm test:layout
```

Rust 测试：

```bash
cd src-tauri
cargo test
```

`tests/` 下每个文件都单独编成一个测试二进制，每个都要 link 一次。为了不让并行 link 吃光内存，仓库做了两处限制：
`.cargo/config.toml` 把并行数限在 8（需要满速时用 `cargo test -j 16`）；`Cargo.toml` 的 dev profile 只保留行号表，依赖不带 debug 信息。
要用调试器看局部变量时，改用 `cargo build --profile debugging`，这会全量重编一遍。

类型检查：

```bash
pnpm exec tsc --noEmit
cd src-tauri && cargo check
```

## 清理 worktree 的编译产物

每个 worktree 各编一份 `src-tauri/target`，一份 2–18 GB，合并之后也不会自己消失
（2026-11-17 本机实测：16 份合计 90.3 GB；之前撞过磁盘写满导致的 `LNK1318` 链接失败）。
`scripts/worktree-targets.mjs` 列出每一份的大小，按需删掉用不着的。

| 名字 | 是什么 | 脚本会不会删 |
|---|---|---|
| `src-tauri/target` | Rust 编译产物，`cargo build` / `pnpm tauri dev` 能重新生成 | 只删这个 |
| worktree 本身（`.claude/worktrees/<名字>/` 下签出的文件） | 某个分支的工作目录 | 不删 |
| 本地分支、远端分支 | git 引用 | 不碰；清理分支和 worktree 用 `scripts/stale-branches.ps1` |
| 残留目录 | `.claude/worktrees/`、`.worktrees/` 下 git 已经不认的目录，或 `git worktree list` 标为 `prunable` 但目录还在的（`git worktree remove` 在 Windows 上常删不干净） | 只删它里面的 `src-tauri/target`，目录本身不删 |

### 步骤

前提：本机的仓库里已经有 `scripts/worktree-targets.mjs`（没有就先在主工作区 `git pull`）。

1. 打开 PowerShell，进入**主工作区**根目录（不要在要清理的那个 worktree 里运行）：

   ```powershell
   cd <主工作区路径>
   ```

   `<主工作区路径>` 换成本仓库主工作区的绝对路径，尖括号去掉，例如 `cd C:\code\mygitclient`。
   不在仓库根目录运行时，下一步会报 `Error: Cannot find module '...\scripts\worktree-targets.mjs'`，回到这一步。

2. 先只看不删：

   ```powershell
   node scripts/worktree-targets.mjs
   ```

   要量每个 target 的大小，需要等一会儿（实测 90 GB 用了 18 秒，当时文件缓存是热的；冷缓存会更慢，没单独测）。
   输出形如（节选，路径换成了示例）：

   ```text
   可清    17.6 GB  C:\code\mygitclient\.claude\worktrees\fix-stage-long-pathspec
                    PR 第 143 条已合并
   保留     7.2 GB  C:\code\mygitclient
                    主工作区
   可清     6.2 GB  C:\code\mygitclient\.claude\worktrees\vcs-phase0
                    没登记在 git 里的残留目录
   保留     4.8 GB  C:\code\mygitclient\.claude\worktrees\follow-report-wording
                    被 lock：claude session follow-report-wording (pid 36508)

   合计 90.3 GB，其中可清 14 个、78.3 GB
   加 --clean 删除标为「可清」的 target（会先确认）
   ```

   大小按实际占用算：同一份数据的硬链接（cargo 会把 `deps/` 里的产物硬链接到 `debug/`）只算一次。

3. 确认「可清」的那些确实不用了，再删：

   ```powershell
   node scripts/worktree-targets.mjs --clean
   ```

   它会重新盘点一遍、列出同样的表，然后问 `删除以上 N 个 target（X GB）？输入 yes 确认：`。
   输入 `yes` 回车才删，输入别的都不删。每个 target 删完打印 `已删除  <路径>`。

   删每一个之前还会再查一次 lock、占用进程和最近写入：盘点和等你确认的这段时间里，别的会话可能刚进了
   那个 worktree 或开始编译。这时打印 `跳过    <路径>：<原因>`，这个 target 保持原样。

### 哪些会标为「可清」

| 情形 | 默认 | 加 `--all` |
|---|---|---|
| 分支最新的 PR 已合并或已关闭 | 可清 | 可清 |
| 残留目录 | 可清 | 可清 |
| PR 还开着、没有 PR、读不到 PR（`gh` 没装 / 没登录 / 没网络） | 保留 | 可清 |
| 主工作区；运行脚本时所在的目录（当前目录、脚本文件所在的 worktree） | 保留 | 保留 |
| `src-tauri/target` 本身是链接（junction / 符号链接） | 保留 | 保留 |
| 被 lock 的 worktree（Claude Code 给正在进行的会话加的锁，`git worktree list` 里显示 `locked claude session …`，2026-11-17 实测） | 保留 | 保留 |
| 有进程从这个 target 里运行（比如那个 worktree 的 `pnpm tauri dev` 开着的 `app.exe`） | 保留 | 保留 |
| target 里最近 30 分钟有文件写入（可能正在编译） | 保留 | 保留 |

`--all` 只能和 `--clean` 一起用。在不能交互的环境（脚本、CI）里运行 `--clean` 会停下并提示，确定要删时再加 `--yes` 跳过确认。

### 删了之后

- 被清的 worktree 下次 `cargo test` / `pnpm tauri dev` 从零编译，比平时多等几分钟；没别的影响
- 某一行显示 `失败` 时退出码为 1：多半是有文件被别的程序占着。删掉的部分不影响编译，
  关掉占用的程序（比如那个 worktree 里开着的 `app.exe`）后重跑第 3 步即可

## MVP 功能范围

- [x] 打开本地仓库，读取 HEAD
- [x] 会话还原：重启后自动打开上次的标签，空态页列出最近打开过的仓库
- [x] Sublime Merge 风格的 commit graph（SVG 渲染、viewport 裁剪）
- [x] 点击提交查看 diff
- [x] 单击已合进 master / main 的分支头时，标出带它进主干的提交；squash 合并靠 GitHub PR 记录（需要 `gh`）
- [x] Staging / unstaging / commit / amend
- [x] 分支查看、checkout、创建、删除
- [x] Worktree 查看、切换、创建、删除
- [x] 文件系统监听自动刷新
- [x] merge / rebase / cherry-pick 状态横幅
- [x] 大仓库提交数上限保护（5000 commits）
- [x] 工具栏自定义命令（见下节）
- [x] 命令面板 Ctrl+P（见「命令面板」一节）

## 命令面板（Ctrl+P）

按 Ctrl+P（macOS 上 Cmd+P）打开，输入几个字母，回车执行。匹配不要求连续：`fl` 能搜到 `feat/login`。

| 组 | 能搜到什么 | 回车做什么 |
|---|---|---|
| 仓库 | 已打开的标签、最近打开过的仓库 | 切到那个标签 / 在新标签打开 |
| 分支 | 本地分支（当前分支除外）、远程分支 | 检出 / 建本地跟踪分支，和侧边栏双击、右键菜单一样 |
| worktree | 当前仓库的其他 worktree | 在新标签打开 |
| 命令 | Fetch / Pull / Push / Stash 及其 Ctrl 变体（如 Force push）、SVN 的更新 / 交付 / 菜单项、自定义命令、打开仓库…、设置、文件历史…、Blame… | 和点工具栏按钮一样，Force push 照样先确认 |

- 中文名的命令可以用英文搜，例如 `hist` 搜到「文件历史…」、`update` 搜到「更新」。
- 输入组名能缩到那一组，例如 `分支 log`。
- 「文件历史…」「Blame…」选中后进入第二步，只搜当前仓库 HEAD 里的文件，回车打开那个文件的历史或 Blame。文件超过 20 万个时只列出前 20 万个，底部会注明。
- 现在不能执行的条目照样列出，置灰并在行尾写明原因（例如工具栏正在执行、仓库还没有提交）。
- 关闭：按 Esc，或点底部的「关闭」。在第二步时 Esc 和按钮都是回到第一步。点面板外面不会关闭，和应用里其他弹框一样。
- 有别的弹框开着时按 Ctrl+P 不会打开面板。
- SVN 混合仓库里只列工具栏上能看到的操作：没有 Fetch / Pull / Push、远程分支和 worktree。

## 工具栏自定义命令

工具栏右侧可以配置任意本地命令，用来把当前 worktree 交给外部程序，
比如在编辑器里打开、在该目录起一个终端、或者在文件管理器里定位。

配置文件位置：

| 平台 | 路径 |
|---|---|
| Windows | `%APPDATA%\com.momadacoding.jkk\customCommands.json` |
| macOS | `~/Library/Application Support/com.momadacoding.jkk/customCommands.json` |
| Linux | `~/.config/com.momadacoding.jkk/customCommands.json` |

首次启动会写出一份当前平台的默认预设。点工具栏最右侧的 `⚙` →
**Edit commands…** 用系统默认程序打开它，改完点 **Reload** 生效（不会自动重载）。

```json
{
  "version": 1,
  "commands": [
    { "id": "vscode", "label": "VS Code", "program": "code", "args": ["$WORKTREE"] }
  ]
}
```

| 字段 | 必填 | 说明 |
|---|---|---|
| `id` | 是 | 稳定标识 |
| `label` | 是 | 按钮上的文字 |
| `program` | 是 | 可执行文件名或绝对路径 |
| `args` | 否 | 参数数组，默认 `[]`。逐项做占位符替换 |
| `cwd` | 否 | 子进程工作目录，默认 `"$WORKTREE"` |

可用占位符：`$WORKTREE`（当前 worktree 绝对路径）、`$BRANCH`、`$HEAD`（完整 oid）。
未知占位符原样保留。

### `args` 必须逐项拆开

参数以数组形式直接传给系统，**不经过 shell 解释**。因此 `args` 的**每个元素就是一个
命令行参数**，不能把一整条命令行塞进一个字符串——那会被目标程序当成**单个**参数。

这是最容易踩的坑，且失败时界面**不会有任何提示**（原因见下）。

❌ 错误——整串塞进一个元素：

```json
"args": ["-NoProfile -Command \"Write-Output hi\""]
```

PowerShell 收到的是一个参数，于是把整串当成脚本文件名去找：

```
The argument '-NoProfile -Command "Write-Output hi"' is not recognized as
the name of a script file.
```

✅ 正确——逐项拆开：

```json
"args": ["-NoProfile", "-Command", "Write-Output hi"]
```

带空格的**单个**参数仍然写成一个元素，不需要加引号——不经过 shell，也就不存在
被空格拆开的问题：

```json
"args": ["--folder-uri", "$WORKTREE", "--goto", "src/main.rs:42"]
```

### 已知限制

- **写不了复合命令。** `cd x && y`、管道、重定向都依赖 shell，这里没有 shell。
  需要的话把它包成一个 `.ps1` / `.cmd` / `.sh` 脚本文件再调用那个文件。
- **程序启动之后的失败是静默的。** 本功能只负责把进程拉起来就返回，不等它退出
  （否则点一下编辑器就会把界面卡到编辑器关闭为止），子进程的 stdout / stderr 也被丢弃。
  所以「可执行文件找不到」会报错，但「程序起来了、自己参数没解析对」**不会有任何提示**，
  表现就是点了按钮什么都没发生。遇到这种情况，先把同样的 `program` + `args`
  在终端里手动跑一遍，看真实报错。
- **JSON 写错时程序不会覆盖你的文件**，只会在 `⚙` 上显示 `⚠` 并把解析错误显示出来。

## SVN 按组提交

SVN 混合仓库里，本地的几个 git 提交可以分组，一次只把一组交上 SVN，效果和用 TortoiseSVN 只勾这几处改动提交一样：
别的组的改动留在磁盘和分支上，哪怕和这一组改的是同一个文件。设计见 `docs/superpowers/specs/2026-12-17-svn-group-commit-design.md`。

**分组约定**：提交说明首行以 `[组名]` 开头，例如 `[featureA] 加入口按钮`。没有前缀的归「未分组」（前缀拼错的也会落在这里）。
标了「仅本地」的提交和合并提交不能勾选，它们的改动永远留在本地。

让 agent 帮你写代码时，在项目的 agent 说明文件（`AGENTS.md`、`CLAUDE.md` 等）里加一句：

```markdown
- 每个 git 提交只做一件事，提交说明首行以 `[组名]` 开头，组名是这次改动所属的功能，例如 `[featureA] 加入口按钮`。同一功能的后续提交用同一个组名。
```

**用法**：工具栏「按组提交…」，或在提交图里右键一个带前缀的提交选「按组提交「组名」…」。弹框左边选组，右边依次是：

- **检查**：只读，不动磁盘。挡住提交的问题都列在这里，见下表。
- **提交**：默认勾上这一组的全部提交，可以去掉个别的。
- **文件**与**提交说明**：说明按勾上的提交自动生成，可以改；Ctrl+Enter 提交。

| 检查出的问题 | 怎么办 |
|---|---|
| 这一组的某个提交依赖别的组的改动（文本上重放不过去） | 把被依赖的提交也勾上，或者调整分组 |
| 删除、改名、类型变化 | 这一版不支持，用 TortoiseSVN 提交这些文件 |
| 文件有还没提交进 git 的改动 | 先提交或撤销 |
| 基线跟工作副本对不上（TortoiseSVN 刚更新或提交过） | 点「先跟进」，跟进完自动重新检查 |
| 服务器上有更新的版本 | 先「更新」 |
| 不归 jkk 管的文件、没装行尾规则 | 按提示处理 |
| 语法：拆开后有文件解析不了（只含这一组改动的 `.lua` / `.cs` 少了 `end`、括号不配对） | 多半是这一组用到了别的组补上的代码：把相关提交并进来，或先提交另一组 |

另外两类结果不拦，只提醒：

- **可能依赖别的组**（警告）：这一组新用到的名字（函数、方法、字段、类……）只在留在本地的提交里定义，
  比如 `Util.NewFromB` 是 featureB 加的、featureA 调了它。逐条列出用在哪一行、是哪个提交加的。
  确认确实没关系后勾「我确认没有依赖」才能提交；提交时 jkk 会在锁内重新算一遍，冒出没确认过的警告就停下让你重新确认。
- **另有 N 处同名，多半无关**（提示）：同一个名字项目里别处也有（比如很多类都有 `Show`），默认折叠，不用确认。
- **没有检查：…**：某一层没查成（LuaJIT 起不来、文件超过 4 MiB、语法有错所以没查名字……），写明原因，不拦。

**语法用什么查**：默认用编进 jkk 的 tree-sitter，它按 Lua 5.4 解析，LuaJIT 项目里 `7 // 2`、`<const>` 这类写法会漏报（只漏，不误拦）。
项目运行在 LuaJIT 上时，在「检查」区点「设置 LuaJIT…」填 luajit 可执行文件的完整路径（按仓库保存在 `.git/mygitclient.json` 的 `luajit` 键），
之后 Lua 文件以它为准。jkk 只让 LuaJIT 编译、不执行：内容从 stdin 进，只 `loadstring` 不调用。
**不会自动用 PATH 上的 luajit**：项目不是 LuaJIT 时，它会把 Lua 5.3 起的写法判成错误，把能提交的组拦下。

提交时 jkk 把这些文件临时写成「只含这一组改动」的内容，只 `svn commit` 这几个文件，再把完整内容写回。
**提交那几秒别让 agent、IDE 或热重载碰这些文件**：写回前 jkk 会核对，被改过的文件不覆盖，列在结果里，「对比」按钮打开分支上的版本对磁盘。
提交成功后自动跟进：这一组的提交换成 SVN 的 revision，别的组的提交留在分支上。

中途出错或程序被关掉时，横幅显示「上次按组提交没有正常结束」，点「恢复」：jkk 去服务器上查这次提交到底有没有到，
把磁盘写回完整内容，提交过的话接着跟进。恢复之前，更新、交付、跟进都会先让你恢复；有文件还停在「只含这一组改动」的
内容上时，jkk 里的暂存、提交、切换分支、stash 也会先让你恢复。工作副本还锁着（上一次的 `svn commit` 可能还在后台跑）时，
「恢复」什么都不动，等一会儿再点；确认没有 svn 在跑时先用 TortoiseSVN 做 Clean up。

已知限制：

- 删除、改名不支持（见上表）。
- 名字依赖只按名字比：同名不同义的会多报（所以别处有同名时只给提示），经字符串拼出来的调用、反射、配置表引用查不到。
  类型检查（lua-language-server）与结构匹配（ast-grep）在下一个版本。
- 语法只查 `.lua` 与 `.cs`。

## 在文件管理器中打开

「本地改动」的文件与文件夹、提交详情（Changes 与 File Tree 标签页）的文件，右键「在文件管理器中打开」，
会打开所在文件夹并选中它（Linux 上只打开文件夹，不选中）。选中多个时只定位右键点中的那一个。

打开的是**工作区里现在的位置**。文件已经不在工作区时（删除的改动、旧提交里的文件），
改为打开离它最近的、还在的上级文件夹，最远到仓库根目录。

Windows 上打开的是系统默认的文件管理器：装了 Directory Opus 并在它的设置里开启「Explorer Replacement」，
就会在 Opus 里打开，不需要在本应用里配置。

## 外部 diff / merge 工具

右键文件可以交给外部工具对比或解决冲突，默认 Beyond Compare。设计见
`docs/superpowers/specs/2026-10-17-external-diff-merge-tools-design.md`。

- **对比**：「本地改动」的 Unstaged / Staged 文件、提交详情（Changes 标签页，含 stash 与 SVN 节点）
  的文件，右键「在 X 中对比」。Unstaged 是暂存区对比工作区，Staged 是 HEAD 对比暂存区
  （同 `git difftool` / `git difftool --cached`）；应用内右侧显示的是 HEAD 对比工作区，两者有意不同。
- **解决冲突**：冲突文件右键「在 X 中解决」，或选中后点右侧提示里的按钮。工具拿到的是三个原始版本
  （`$LOCAL` / `$REMOTE` / `$BASE` 为临时文件），结果写进工作区的真实文件（`$MERGED`）。
  **应用不会在工具关闭后自动暂存**，回到应用里看过结果再手动 Stage。例外是 VS Code：它的合并编辑器点
  「Complete Merge」时会自己 `git add` 结果文件并关闭编辑器（VS Code 的行为，不经过应用），回到应用时文件已在 Staged。
- **一边删一边改（DU / UD）**：在右侧选「保留修改后的文件」或「删除文件」，立即暂存；删除前会确认。
- 临时文件放在 `%TEMP%\jkk-external\` 下每次一个子目录，工具退出后删除。同一个文件已经在工具里
  打开时，再点会提示「已在 X 中打开」。

配置文件位置（首次使用时写出默认预设，右键菜单最后一项「编辑外部工具配置…」打开它，
切回窗口时自动重读）：

| 平台 | 路径 |
|---|---|
| Windows | `%APPDATA%\com.momadacoding.jkk\externalTools.json` |
| macOS | `~/Library/Application Support/com.momadacoding.jkk/externalTools.json` |
| Linux | `~/.config/com.momadacoding.jkk/externalTools.json` |

默认预设（Beyond Compare 5 与 VS Code）：

```json
{
  "version": 1,
  "defaultDiff": "bc",
  "defaultMerge": "bc",
  "rules": [],
  "tools": [
    {
      "id": "bc",
      "label": "Beyond Compare",
      "program": "C:\\Program Files\\Beyond Compare 5\\BComp.exe",
      "diffArgs": ["$LOCAL", "$REMOTE", "/lefttitle=$LOCAL_TITLE", "/righttitle=$REMOTE_TITLE"],
      "mergeArgs": ["$LOCAL", "$REMOTE", "$BASE", "$MERGED",
                    "/lefttitle=$LOCAL_TITLE", "/righttitle=$REMOTE_TITLE",
                    "/centertitle=$BASE_TITLE", "/outputtitle=$MERGED_TITLE"],
      "successExitCodes": [0, 1, 2, 11, 12, 13, 14]
    },
    {
      "id": "vscode",
      "label": "VS Code",
      "program": "code",
      "diffArgs": ["--wait", "--diff", "$LOCAL", "$REMOTE"],
      "mergeArgs": ["--wait", "--merge", "$REMOTE", "$LOCAL", "$BASE", "$MERGED"]
    }
  ]
}
```

（实际预设里 BC 还带 `exitCodeMessages`：BComp.exe 用退出码报比较结果，1–14 都是正常结束，
100 起才是故障。）

| 字段 | 说明 |
|---|---|
| `program` | 可执行文件绝对路径或 PATH 上的名字。BC 不在 PATH 上，预设写死安装路径，不探测 |
| `diffArgs` / `mergeArgs` | 参数数组，逐项做占位符替换，不经过 shell。没写的那一项，这个工具就不出现在对应菜单里 |
| `successExitCodes` | 哪些退出码算正常结束，缺省只认 0。其他退出码会在顶部报错，但**从不用来判断冲突是否已解决** |
| `exitCodeMessages` | 已知故障码的说明，键是十进制退出码 |

占位符：`$LOCAL` `$REMOTE` `$BASE` `$MERGED`，以及对应的 `$LOCAL_TITLE` 等标题
（merge 时写真实名字：当前分支 / 被合并的分支；rebase 时写「当前重放结果」和 `REBASE_HEAD`）。

### 按文件类型选工具

`rules` 从上往下匹配，第一条命中的生效；模式只看文件名、不区分大小写，只支持 `*` 和 `?`。
没写的那一项用 `defaultDiff` / `defaultMerge`。规则引用了不存在的工具时报配置错误，不回退。

Unity 场景用 UnityYAMLMerge 解冲突、看 diff 仍用 BC 的写法（路径按本机 Unity 版本改）：

```json
"rules": [
  { "patterns": ["*.unity", "*.prefab", "*.asset"], "merge": "unityyamlmerge" }
],
"tools": [
  { "id": "unityyamlmerge", "label": "UnityYAMLMerge",
    "program": "C:\\Program Files\\Unity\\Hub\\Editor\\6000.6.6f1\\Editor\\Data\\Tools\\UnityYAMLMerge.exe",
    "mergeArgs": ["merge", "-p", "$BASE", "$REMOTE", "$LOCAL", "$MERGED"] }
]
```

手动解决时**不带** `--fallback none`：合不了的部分会按 Unity 自带的 `mergespecfile.txt` 交给后备工具
（默认列了 Beyond Compare 5）。

### 冲突文件右侧显示什么

| 显示 | 含义 | 操作 |
|---|---|---|
| 这个文件有冲突 | 工作区里有冲突标记 | 在 X 中解决 |
| 未检测到冲突标记，检查后可以暂存 | 下面是 HEAD 对比工作区的 diff | Stage |
| git 没有逐行合并这个文件… | `merge=binary`、`-merge`、`merge.default`、LFS | 在 X 中解决、Stage |
| 这个文件配置了自动合并工具 `X`，但仍处于冲突状态… | 自定义 merge driver 没能合完 | 在 X 中解决、Stage |
| 二进制文件冲突 | 任意一个版本是二进制 | Stage |
| 一边删一边改 | DU / UD | 保留 / 删除（立即暂存） |
| 结构冲突 | 改名冲突、符号链接、子模块等 | 无，请在命令行里处理 |

任何情况下都不显示「已解决」：index 里仍是冲突，只有手动 Stage 才算解决。

### merge driver 配置检查

`.gitattributes` 跟着仓库走，`merge=<名字>` 对应的 driver 却要在每台机器自己的 git 配置里定义。
打开仓库时会检查，有问题就在顶部挂横幅：

| 本机状态 | 横幅 | 合并时会怎样 |
|---|---|---|
| 完全没配这个名字 | 红色，附配置示例 | git 退回逐行文本合并，往场景文件里写冲突标记 |
| 只配了 `name` 等、没有 `driver` | 红色 | 整个合并直接 fatal，什么都不改 |
| `driver` 指向的程序（绝对路径）不存在 | 琥珀色 | driver 失败，冲突需要手动解决 |

「完全没配」时，在应用里点 Pull、Cherry-pick、Revert、Stash Apply / Pop、SVN 更新 / 交付（含继续）
之前会弹确认框，默认按钮是取消。在命令行或其他客户端里发起的合并拦不住。应用不会改你的 git 配置。
`merge=lfs`（`git lfs track` 写的标准属性）不检查。

作为**自动 driver** 的配置示例（必须带 `--fallback none`，否则 git 在后台调用时会弹出后备工具窗口卡住合并）：

```text
# .gitattributes（提交进仓库）
*.unity  merge=unityyamlmerge
*.prefab merge=unityyamlmerge
*.asset  merge=unityyamlmerge

# 全局 ~/.gitconfig（每台机器各配一次）
[merge "unityyamlmerge"]
    name = Unity SmartMerge
    driver = 'C:/Program Files/Unity/Hub/Editor/6000.6.6f1/Editor/Data/Tools/UnityYAMLMerge.exe' merge -h -p --force --fallback none %O %B %A %A
```

## 设计文档

- 设计规格：`docs/superpowers/specs/`，总体设计见 `2026-08-04-mygitclient-design.md`
- 决策日志：`docs/superpowers/plans/*-decisions.md`，记录实现时偏离计划的地方、git / SVN 的真实行为和踩过的坑。
  已经实现完的计划文档已删除，需要时可以从 git 历史里取回。
- 手测清单：`docs/superpowers/e2e/`，保留的是 SVN 混合模式和外部工具的清单，配合 `scripts/e2e-*-fixture.ps1` 使用

## 会话还原

关闭应用时会记下当前打开的标签和活动标签，下次启动原样还原。一个标签都没有时
（首次启动、或把标签全关掉了）显示空态页，上面有 **Open Repository…** 和最近打开列表。

会话存在 `session.json`，和 `customCommands.json` 同一个目录（见上表）。这份文件由程序
自己维护，**不需要手动编辑**；删掉它等于清空「上次会话 + 最近列表」，不影响任何仓库。

| 行为 | 说明 |
|---|---|
| 标签还原 | 已经不是 git 仓库的路径会被跳过，不会还原出一个必然报错的标签 |
| 最近列表 | 最多 10 条，最新在前。目录暂时不在（移动硬盘、网络盘没连上）只置灰，不删除 |
| 路径去重 | 反斜杠/正斜杠、大小写、尾部斜杠视为同一个仓库 |

## 托盘与全局快捷键

标签栏最右边的 **⚙** 打开设置框，有两项：

| 设置 | 默认 | 说明 |
|---|---|---|
| 点关闭按钮时隐藏到托盘 | 开 | 开着时点 × 只隐藏窗口，应用留在托盘里继续运行（仓库监听不停）。单击托盘图标回到主界面，右键托盘图标选「退出」才真正退出。关掉后点 × 直接退出 |
| 全局快捷键呼出主界面 | 开，`Ctrl+Alt+J` | 在任何程序里按下都会把主界面叫到前面。在设置框里点快捷键按钮再按新组合即可改，必须带 Ctrl、Alt 或 Win |

设置存在 `settings.json`，和 `session.json` 同一个目录。

SVN 仓库的自动跟进被挡下（横幅上出现「没有自动跟进：……」那一行）时，任务栏上 jkk 按钮会闪烁并带一个橙色圆点，托盘图标右下角也会有橙点，鼠标停在托盘图标上能看到原因。被挡下时 jkk 正在前台就先不闪，等你切走时闪一次。原因行消失（跟进了、SVN 侧或分支又有了变化）或关掉那个标签时一起撤掉。在设置里关掉自动跟进不会立刻撤：原因行要等下一次变化才消失，提醒跟着它。

| 限制 | 说明 |
|---|---|
| 快捷键被占用 | 别的程序先注册了同一组合时注册会失败：改快捷键时直接报错、保留原来的；启动时失败会在设置框里提示 |
| 多开 | 安装版 / 绿色版是单实例：再次启动只唤起已有窗口（包括藏在托盘里的），自己直接退出。`pnpm tauri dev` 不做单实例，几个 worktree 可以同时跑 |

## 排查：性能记录模式

带 `--perf` 启动时，jkk 把子进程（git / svn / gh）、前端每个命令的往返、提交等业务阶段的耗时写进一个 JSONL 文件，排查「慢在哪」不需要 ETW。默认关闭。设计见 `docs/superpowers/specs/2026-11-12-performance-monitor-design.md`。

1. 完全退出 jkk，**包括托盘图标**。jkk 已在运行时再带参数启动只会唤起已有窗口，这次的 `--perf` 不生效，会弹框提示。
2. 带参数启动：
   - 安装版 / 绿色版：PowerShell 里 `& '<jkk.exe 的路径>' --perf`，或建一个目标末尾带 ` --perf` 的快捷方式。
   - 开发：`pnpm tauri dev -- -- --perf`（第一个 `--` 之后交给 cargo，第二个之后才是应用的参数）。
3. 标题末尾出现 `[perf]` 说明开着。照常操作：提交、切分支、等待空闲核对。
4. 退出 jkk。记录在 `%LOCALAPPDATA%\com.momadacoding.jkk\logs\perf\`（开发版是 `com.momadacoding.jkk.dev`），每次启动一个文件，文件名里的时间是 UTC。
5. 汇总：

```powershell
node scripts/perf-summary.mjs <文件>                  # 按名称的 count / p50 / p95 / max / total
node scripts/perf-summary.mjs <文件> --around commit  # 每次提交前 0.5 s 到结束后 3 s 的时间线
node scripts/perf-summary.mjs <文件> --json           # 同上，JSON 输出
```

记录里没有文件路径、提交说明和仓库内容：子进程只留子命令和选项名，其余参数只计个数；仓库只记目录名最后一段；命令参数和返回值只记数组长度。发给别人之前仍建议自己扫一眼。

## 注意事项

- 写入操作均通过 git CLI 执行，因此要求工作目录在有效的 git 仓库内。
- 自动刷新监听整个工作区，但只响应 `.git/` 下的变更事件。
- 连远程的 git 命令（Fetch、Pull、Push、推 tag、删远程分支、删分支前对远程的查询）**连续 5 分钟没有任何输出**
  会被结束，报 `git_timeout`。只看有没有输出、不看总时长：大仓库传输只要还在报进度就不会被打断。
  Fetch / Pull / Push 执行中，工具栏右侧有「■ 停止」，点了立即结束，报 `git_cancelled`；
  推 tag、删远程分支和删分支前的查询只有超时、停不掉（停止不能打断删分支的安全检查）。
  两种情况都连同 git 起的 ssh、凭据助手的命令行部分一起结束（Windows），浏览器等图形程序不动，
  但**已经完成的部分不会撤销**：push 可能已经到了远程，pull 可能已经取回或合并了一半，界面会照常刷新，
  继续之前先看一眼仓库状态；留下了 `index.lock` 或停在合并中途时，报错里会写明。
  凭据窗口弹出后 5 分钟没人处理也算卡住。实现与取舍见
  [`docs/superpowers/plans/2026-12-15-git-network-timeout-decisions.md`](docs/superpowers/plans/2026-12-15-git-network-timeout-decisions.md)。
- 打开着的 git 仓库会在后台**自动 Fetch**（默认开，每 30 分钟一次；「设置 → 远程」里可关，间隔 5 到 1440 分钟），
  没显示的标签也算。只 fetch 当前分支跟踪的远程，只更新远程分支（含清掉远程已删的）和带下来新 tag，不合并、不改工作区、
  不删本地 tag。远程的 fetch 配置会直接改本地分支或 tag 的仓库（mirror 之类）不自动 Fetch，悬停里会说明。
  标签上的 `↓N` 是当前分支落后上游的提交数，悬停标签能看到精确数字和上次自动 Fetch 的结果。
  要输入密码的远程不弹窗，直接算失败，原因也在悬停里。
  打开客户端约一分钟后才有第一次；同一时刻只跑一个仓库；Fetch / Pull / Push、删远程分支、删 worktree 优先，
  会先等后台那次最多 10 秒，等不到就停掉它。
  SVN 混合仓库不参与。
- **Force push** 用 `--force-with-lease --force-if-includes`：远程分支上有你本地没有合进来过的提交就拒绝，哪怕它们已经被
  （自动）Fetch 下来了。先 Pull 合进来再推。改写自己推过的提交（amend、rebase）不受影响。自动 Fetch 的实现与取舍见
  [`docs/superpowers/plans/2026-12-16-background-fetch-decisions.md`](docs/superpowers/plans/2026-12-16-background-fetch-decisions.md)。

## 许可

专有软件，保留所有权利。详见 [LICENSE](LICENSE)。

第三方组件的完整清单与许可正文见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)，
由 `gpui/Cargo.lock` 生成，随绿色版一起分发（MIT / Apache-2.0 都要求分发物保留这些声明）：

```bash
node scripts/gen-notices.mjs          # 依赖变动后重新生成
node scripts/gen-notices.mjs --check  # CI 用：检查有没有漂移
```

其中 libgit2 是 GPL-2.0 **带链接例外**，该例外正是本项目得以按专有条款分发二进制的依据。
注意 `git2` / `libgit2-sys` 这两个 crate 自己声明的是 `MIT OR Apache-2.0`，
那只覆盖 Rust binding，不覆盖它 vendor 进来的 C 代码。
