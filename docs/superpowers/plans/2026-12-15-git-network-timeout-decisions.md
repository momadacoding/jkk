# git 网络命令：无输出超时 + 停止 — 实现日志

来源：对话里对比 GitComet（AGPL-3.0，只借思路、不看不抄源码）后选的第 1 条。没有单独的计划文件，
范围在本文件「范围」一节写定。

## 范围

- fetch / pull / push / push tag / 删远程分支 / ls-remote 这几条**连远程**的 git 命令，
  连续 300 秒没有任何输出就结束整棵进程树，报 `git_timeout`。
- 工具栏的 Fetch / Pull / Push 执行中显示「停止」，点了结束该仓库正在跑的远程命令，报 `git_cancelled`。
- 本地命令（status、commit、checkout……）不动。

## 进度总账

| Task | 内容 | 状态 | 产出 | 验证 |
|---|---|---|---|---|
| 1 | 进程层：带看门狗的 `output`，超时 / 取消时结束整棵进程树 | 完成 | `engine/proc.rs` `output_watched` | `cargo test --lib git_remote` 10 通过；去掉 Job 后树测试失败（红灯确认） |
| 2 | `run_git_remote` + 远程命令接上，按仓库登记取消 | 完成 | `engine/git_remote.rs`；`commands/remote.rs`、`engine/branch.rs` 改调用 | fmt / clippy 干净；`--lib` 287、`remote` 18、`remote_branch` 50、`svn_git_only_commands` 3、`vcs_backend` 21 通过 |
| 3 | `cancel_remote_ops` 命令 + 工具栏「停止」 | 完成 | `commands/remote.rs`、`lib.rs`、`Toolbar.tsx`、`RepoTab.tsx`、`gitOpRunner.ts`、`errors.ts`、`styles.css`、README | 新增 8 条 vitest 先红后绿；`pnpm build` 通过；`pnpm test` 130 文件 2497 条通过 |
| 4 | 全量验证、tauri dev 实测、独立 review | 验证完成，review 进行中 | `engine/proc.rs` 去掉 BREAKAWAY_OK；树测试加强 | 134 个集成测试二进制逐个跑过（3 个守卫测试修后重跑通过）；tauri dev 实窗 E2E 19/19 |

## 决策

### Task 1

- **怎么判「没动静」**：stdout 或 stderr 读到任何字节都算活动。fetch / pull / push 加 `--progress`，
  stderr 不是终端时 git 默认不报进度，大仓库首次 fetch 会长时间沉默，不加会被误杀。
- **进度刷屏的报错**：加了 `--progress` 后失败时 stderr 里有大量 `\r` 刷新的进度行。报错前按 `\r`
  取每行最后一段，丢掉带 `NN% (a/b)` 形状的行（这个形状不随语言包变）。
- **结束整棵树**（Windows）：每条受看门狗管的进程单独放进一个 Job，超时 / 取消时 `TerminateJobObject`。
  只杀 git.exe 的话，它起的 ssh / git-remote-https / 凭据助手会留成孤儿，而且还占着 stderr 管道，
  读线程永远等不到 EOF。
- **非 Windows**：只 `kill` git 本身（与 `proc::end_with_app` 一样留作已知缺口）；读线程用带超时的
  channel 收，孙进程占着管道也不会把调用方卡住。
- **超时值**：固定 300 秒，与 GitComet 相同量级。不做环境变量覆盖：本项目没有这类先例，等真有
  静默超过 5 分钟的 hook 再说。
- **正常退出的路上不杀任何东西**：git 自己退出后若还有孙进程占着管道，只等 2 秒、交回已读到的
  部分，不 terminate。原先写的是「等不到就结束整棵树」，改掉：成功路径上结束进程没有收益，只有误杀的风险。
- **计划没写的坑：git 会先静默跑一遍 sshCommand**。认不出名字的 `core.sshCommand`，git 先跑
  `<cmd> -G <host>` 探测是不是 OpenSSH（输出丢弃），再正式跑。测试脚本不看参数，探测那遍把整段脚本
  悄悄跑完，正式那遍的第一行输出晚了整段脚本的时长（16 轮 × 0.4 秒的脚本，第一行 6.85 秒才到）。
  中途一度误判成「`$(seq)` 在这种 sh 里会卡住」，加时间戳逐个比较脚本变体后才定位。fixture 里设
  `ssh.variant=ssh` 跳过探测。真实的 `ssh.exe` 按名字认得，不受影响。
- **为什么树测试可信**：脚本先写 `started`、睡 3 秒再写 `mark`。断言 `started` 在（孙进程确实起来了）
  且 4 秒后 `mark` 不在。临时把 Job 去掉重跑，测试在 `mark` 那条断言上失败。

### Task 2

- **加 `--progress` 的命令**：fetch、pull、push、push tag。`ls-remote` 没有这个选项；`push --delete`
  不传对象，也不加。
- **pull 被结束后不自动重拉**：pull 原来有一段「失败后发现分支被别的进程挪了、工作区也跟上了，就再拉一次」
  的补救。被结束的 pull 可能已经取回、正在合并，分支挪动正是它自己做了一半，再拉一次会掩盖这个状态。
  `git_remote::was_ended` 判断，命中直接返回错误。
- **ls-remote 也接上**：删远程分支前的护栏会问 ls-remote。`remote_head_cache` 原有的 `MAX_WAIT` 仍在，
  这里只是给它兜一个底：卡住的查询 300 秒后一定结束，不再永远占着线程。
- **取消按仓库路径登记**：同一路径上所有远程命令一起停，包括删除流程里后台的 ls-remote 预取。
  预取失败时护栏本来就会自己再问一次，问不到按原有的断网逻辑处理，不放松。

### Task 3

- **「停止」放在哪**：工具栏弹性空白之后、自定义命令之前，只在 Fetch / Pull / Push 执行中出现。
  - 不把执行中的按钮本身变成「停止」：双击 Push 会变成「推送 + 立刻停止」。
  - 不插在 Push 和 Stash 之间：出现、消失时 Stash 会左右挪（工具栏一直避免按钮挪位，见 Ctrl 变体的注释）。
  - 点过一次就置灰成「停止中…」，这次执行结束就复位。
- **停下 / 超时后照样刷新**：`runGitOp` 原来失败就不刷新。被结束的 pull、push 可能做了一半，图、上游计数、
  状态都可能变了，所以 `wasEndedByUs` 命中时报错之后照样刷新，且不清错误横幅。git 自己失败的行为不变。
- **组件里直接 `invoke`**：`cancelRemote` 写在 `RepoTab`，与同文件 `runToolbar`、`writeIndex` 的写法一致。
  §7.5 说不要让组件直接 invoke，但工具栏这条链路现有代码就在 RepoTab 里调，这次不顺手搬到 store。
- **`cancel_remote_ops` 也写成 `(async)`**：本来想写成同步命令（只在 Mutex 里置几个标志），被仓库的守卫测试
  `tests/commands_are_async.rs` 拦下：所有命令一律 async，不为单个命令开例外。同一轮全量测试里
  `tests/no_console_window.rs` 也拦下了 `proc.rs` 多出来的一处 `spawn()`；它和原有那处一样用 `ProcTimer` 计时，
  放行次数从 1 调到 2，并在那里写明理由。`tests/svn_write_guard.rs` 要求每个命令要么走 trait Vcs、要么有能力守卫、
  要么进放行表：`cancel_remote_ops` 不碰仓库，进放行表并写明理由。
- **命令面板里执行的 Fetch / Pull / Push**：与工具栏共用同一个执行器，执行中工具栏同样出现「停止」。
- **没有「停止」的远程命令**：推 tag（Tag 面板）、删远程分支（删除弹框）只有超时，没有停止按钮。留作后续。

### Task 4

- **实窗发现的缺陷：MSYS 子进程逃出 Job**。tauri dev 里点「停止」用了 2.1 秒，`sleep` 进程留了下来：
  外层 `sh` 被结束了，它起的 `sleep` 不在 Job 里，还占着 stderr 管道，读线程等满 2 秒宽限才返回。
  原因是 Task 1 照抄了 `app_job` 的 `JOB_OBJECT_LIMIT_BREAKAWAY_OK`：MSYS 程序（`sh`、Git for Windows 的
  `ssh`）起子进程时会带 `CREATE_BREAKAWAY_FROM_JOB`，Job 一放行就脱离。去掉之后同样的场景 107 毫秒结束、
  没有残留；`sh` 起 `sleep` 照常成功，没有因为不许脱离而失败（`steady_output_keeps_a_slow_command_alive`）。
  MSYS「看到 Job 不许脱离就不带这个标志」是按实测行为下的结论，没有对照它的源码核实。
- **Task 1 树测试的缺口（更正上文）**：原测试的标记由外层 `sh` 自己写，外层一死标记就写不出，孙进程逃没逃掉都会过。
  上文「去掉 Job 后测试失败」只证明了外层 `sh` 被结束，证明不了更深一层。现在标记由 `sh` 再起的一个 `sh` 写，
  修复前这条测试在 `mark` 断言上失败（红灯确认），修复后通过。
- **实窗 E2E 覆盖**（scratch 里的 fixture，隔离的 identifier，脚本经 CDP 驱动）：Fetch 卡住时出现「■ 停止」、
  点了 107 毫秒结束、横幅是 `git_cancelled`、`sleep` 不残留；`cancel_remote_ops` 参数名对得上（带一条写错参数名的反例）；
  正常仓库上 fetch / pull / push 加了 `--progress` 照常成功、push 后远程与本地一致；一个仓库卡着时另一个仓库的
  fetch 不受影响，停止只停那一个。第一轮 pull / push 失败是 fixture 继承了全局 `pull.ff=only`，与代码无关。
- **没在实窗验的**：5 分钟超时本身（等不起，由 Rust 测试用短上限覆盖）；https + 凭据助手的真实远程（没有可用的测试远程）。
